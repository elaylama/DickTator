#pragma once
#include <CoreAudio/CoreAudioTypes.h>
#include <stdbool.h>
#include <stdint.h>

// Single audio tap producer, single recognition consumer. Never wait for space.
// Up to 262144 frames per channel and 4096 packets, at most 8192 frames each.
// Each read returns a whole packet, including when the PCM spans the ring end.
typedef struct AudioFIFO AudioFIFO;
AudioFIFO *fifo_create(unsigned channels);
void fifo_destroy(AudioFIFO *q);
// Optional startup gate. Set before starting a producer. Disabled queues
// discard whole packets without copying audio into the ring.
void fifo_enable(AudioFIFO *q, bool enabled);
void fifo_push(AudioFIFO *q, const AudioBufferList *source, unsigned frames);
void fifo_push_at(AudioFIFO *q, const AudioBufferList *source, unsigned frames, uint64_t host_time, bool estimated);
// Derive the frame count from an aggregate device's actual float buffers.
void fifo_push_tap(AudioFIFO *q, const AudioBufferList *source, uint64_t host_time, bool estimated);
// Snapshot before draining. An empty tap callback can advance only its own stream.
uint64_t fifo_idle_time(AudioFIFO *q);
unsigned fifo_read(AudioFIFO *q, AudioBufferList *destination);
// Destination must hold capacityFrames * min(channels, 2) floats.
unsigned fifo_read_pcm(AudioFIFO *q, float *out, unsigned capacityFrames, uint64_t *host_time, bool *estimated);
bool fifo_failed(AudioFIFO *q);
void fifo_cancel(AudioFIFO *q);
bool fifo_cancelled(AudioFIFO *q);
// Total accepted packets modulo 2^32, independent of reads.
unsigned fifo_count(AudioFIFO *q);
