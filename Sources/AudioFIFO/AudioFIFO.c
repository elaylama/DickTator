#include "AudioFIFO.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

// The PCM budget is per channel, independent of the hardware block size.
// A separate descriptor ring preserves each callback's length and timestamp.
enum { limit = 8192, capacity = 32 * limit, packets = capacity / 64 };

// Publish both positions in a single lock-free operation. Unsigned distances
// and power-of-two ring sizes keep indexing valid when either counter wraps.
typedef struct { uint32_t packet, frame; } Cursor;
typedef _Atomic(Cursor) Position;
_Static_assert(__atomic_always_lock_free(sizeof(Position), 0), "Lock-free audio cursor required");

struct AudioFIFO {
    Position write, read;
    atomic_bool failed, cancelled, enabled;
    unsigned channels;
    _Atomic(uint64_t) idle;
    bool estimated[packets];
    uint16_t length[packets];
    uint64_t host_time[packets];
    float samples[];
};

static void advance(Position *position, Cursor cursor, unsigned frames) {
    ++cursor.packet;
    cursor.frame += frames;
    atomic_store_explicit(position, cursor, memory_order_release);
}

static unsigned first_span(unsigned start, unsigned frames) {
    return frames < capacity - start ? frames : capacity - start;
}

AudioFIFO *fifo_create(unsigned channels) {
    if (!channels || channels > 16) return NULL;
    AudioFIFO *q = calloc(1, sizeof(AudioFIFO) + channels * capacity * sizeof(float));
    if (q) {
        q->channels = channels;
        atomic_init(&q->write, ((Cursor){0}));
        atomic_init(&q->read, ((Cursor){0}));
        atomic_init(&q->idle, 0);
        atomic_init(&q->failed, false);
        atomic_init(&q->cancelled, false);
        atomic_init(&q->enabled, true);
    }
    return q;
}
void fifo_destroy(AudioFIFO *q) { free(q); }
void fifo_enable(AudioFIFO *q, bool enabled) { atomic_store(&q->enabled, enabled); }
bool fifo_failed(AudioFIFO *q) { return atomic_load(&q->failed); }
void fifo_cancel(AudioFIFO *q) { atomic_store(&q->cancelled, true); }
bool fifo_cancelled(AudioFIFO *q) { return atomic_load(&q->cancelled); }
unsigned fifo_count(AudioFIFO *q) { return atomic_load(&q->write).packet; }

uint64_t fifo_idle_time(AudioFIFO *q) {
    return atomic_load_explicit(&q->idle, memory_order_acquire);
}

void fifo_push_tap(AudioFIFO *q, const AudioBufferList *source, uint64_t host_time, bool estimated) {
    if (!atomic_load(&q->enabled) || !source || fifo_failed(q) || fifo_cancelled(q)) return;
    const AudioBuffer *first = &source->mBuffers[0];
    if (!source->mNumberBuffers || !first->mData || !first->mDataByteSize) {
        // The producer serializes these timestamps with all earlier writes.
        if (host_time && !estimated)
            atomic_store_explicit(&q->idle, host_time, memory_order_release);
        return;
    }
    // An aggregate device may pack the tap's stereo signal differently.
    // Count channels per *buffer*, not per stream, in planar layouts.
    unsigned channels = first->mNumberChannels;
    if (!channels || channels > q->channels ||
        first->mDataByteSize % (channels * sizeof(float))) {
        atomic_store(&q->failed, true);
        return;
    }
    fifo_push_at(q, source, first->mDataByteSize / (channels * sizeof(float)), host_time, estimated);
}

void fifo_push(AudioFIFO *q, const AudioBufferList *source, unsigned frames) {
    fifo_push_at(q, source, frames, 0, false);
}

static void copy_channel(float *out, const float *in, unsigned frames, unsigned stride) {
    if (stride == 1) {
        memcpy(out, in, frames * sizeof(float));
    } else {
        for (unsigned i = 0; i < frames; ++i) out[i] = in[stride * i];
    }
}

void fifo_push_at(AudioFIFO *q, const AudioBufferList *source, unsigned frames, uint64_t host_time, bool estimated) {
    if (!atomic_load(&q->enabled) || !frames || fifo_cancelled(q) || fifo_failed(q)) return;
    Cursor w = atomic_load_explicit(&q->write, memory_order_relaxed);
    Cursor r = atomic_load_explicit(&q->read, memory_order_acquire);
    if (!source || frames > limit || w.frame - r.frame > capacity - frames ||
        w.packet - r.packet >= packets) {
        atomic_store(&q->failed, true);
        return;
    }
    const bool packed = source->mNumberBuffers == 1;
    if (!packed && source->mNumberBuffers != q->channels) {
        atomic_store(&q->failed, true);
        return;
    }
    unsigned start = w.frame % capacity, first = first_span(start, frames);
    unsigned stride = packed ? q->channels : 1;
    for (unsigned c = 0; c < q->channels; ++c) {
        const AudioBuffer *b = &source->mBuffers[packed ? 0 : c];
        if (!b->mData || b->mNumberChannels != stride || b->mDataByteSize < frames * sizeof(float) * stride) {
            atomic_store(&q->failed, true);
            return;
        }
        float *out = q->samples + c * capacity;
        const float *in = (const float *)b->mData + (packed ? c : 0);
        copy_channel(out + start, in, first, stride);
        if (first < frames) copy_channel(out, in + first * stride, frames - first, stride);
    }
    unsigned slot = w.packet % packets;
    q->length[slot] = (uint16_t)frames;
    q->host_time[slot] = host_time;
    q->estimated[slot] = estimated;
    advance(&q->write, w, frames);
}

static unsigned next_packet(AudioFIFO *q, Cursor *r) {
    *r = atomic_load_explicit(&q->read, memory_order_relaxed);
    Cursor w = atomic_load_explicit(&q->write, memory_order_acquire);
    return w.packet == r->packet ? 0 : q->length[r->packet % packets];
}

// The studio accepts interleaved mono or stereo. Use the first pair of a
// multi-input interface. This function only runs on the consumer queue.
static void copy_pcm(AudioFIFO *q, float *out, unsigned start, unsigned frames) {
    const float *left = q->samples + start;
    if (q->channels == 1) {
        memcpy(out, left, frames * sizeof(float));
    } else {
        for (unsigned i = 0; i < frames; ++i) {
            out[i * 2] = left[i];
            out[i * 2 + 1] = left[capacity + i];
        }
    }
}

unsigned fifo_read_pcm(AudioFIFO *q, float *out, unsigned capacityFrames, uint64_t *host_time, bool *estimated) {
    Cursor r;
    unsigned frames = next_packet(q, &r);
    if (!frames) return 0;
    if (!out || capacityFrames < frames) {
        atomic_store(&q->failed, true);
        return 0;
    }
    if (host_time) *host_time = q->host_time[r.packet % packets];
    if (estimated) *estimated = q->estimated[r.packet % packets];
    unsigned start = r.frame % capacity, first = first_span(start, frames);
    copy_pcm(q, out, start, first);
    if (first < frames) copy_pcm(q, out + first * (q->channels == 1 ? 1 : 2), 0, frames - first);
    advance(&q->read, r, frames);
    return frames;
}

unsigned fifo_read(AudioFIFO *q, AudioBufferList *destination) {
    Cursor r;
    unsigned frames = next_packet(q, &r);
    if (!frames) return 0;
    if (!destination || destination->mNumberBuffers != q->channels) {
        atomic_store(&q->failed, true);
        return 0;
    }
    unsigned start = r.frame % capacity, first = first_span(start, frames);
    for (unsigned c = 0; c < q->channels; ++c) {
        AudioBuffer *b = &destination->mBuffers[c];
        if (!b->mData || b->mDataByteSize < frames * sizeof(float)) {
            atomic_store(&q->failed, true);
            return 0;
        }
        const float *in = q->samples + c * capacity;
        float *out = b->mData;
        memcpy(out, in + start, first * sizeof(float));
        if (first < frames) memcpy(out + first, in, (frames - first) * sizeof(float));
    }
    advance(&q->read, r, frames);
    return frames;
}
