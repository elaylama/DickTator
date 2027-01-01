#pragma once
#include <stdbool.h>
#include "../../Vendor/tinyasr/include/tinyasr.h"

// The model must outlive every session. Calls on a session must be serialized.
// Transcript pointers are owned by the session until its next push, finish or free.
typedef struct dictation_session dictation_session;
typedef struct dictation_model dictation_model;
const dictation_model *dictation_model_load(const char *directory, uint32_t threads);
void dictation_model_free(const dictation_model *model);
dictation_session *dictation_new(const dictation_model *model, const char *language, bool prime);
// Only Auto verifies and loads tinylid.bin. Pass "ru" or "en" as the fallback.
dictation_session *dictation_new_auto(const dictation_model *model, const char *directory,
                                      const char *fallback, bool prime);
// Static "ru" or "en", or NULL until known. May also be read after finish.
const char *dictation_language(const dictation_session *session);
// Returns false on error. On success, a null preview means no change.
bool dictation_push(dictation_session *session, const float *pcm, size_t count, const char **preview);
const char *dictation_finish(dictation_session *session);
void dictation_free(dictation_session *session);

// Two planar 16 kHz inputs of up to 4096 frames. Send count = 0 to flush.
// The returned mono samples are borrowed until the next push or free.
typedef struct dictation_stereo dictation_stereo;
dictation_stereo *dictation_stereo_new(void);
const float *dictation_stereo_push(dictation_stereo *, const float *left, const float *right,
                                   size_t count, size_t *written);
void dictation_stereo_free(dictation_stereo *);

// The Swift object owns the studio handle through its last capture callback.
// Every returned string (including an error) must be freed with studio_string_free.
// NULL means that the diagnostic is unknown. Never use this for transcripts.
char *studio_english_message(const char *message);
typedef struct studio_handle studio_handle;
studio_handle *studio_start(const char *config, const char *resources, char **error);
bool studio_feed(const studio_handle *, size_t track, uint32_t rate, size_t channels,
                 const float *pcm, size_t count, uint64_t first_age_ns, bool estimated);
void studio_confirm_idle(const studio_handle *, size_t track, uint64_t age_ns);
char *studio_snapshot(const studio_handle *);
// Returns NULL while scanning, then an array of peak rows in track order.
char *studio_waveform(const studio_handle *);
char *studio_cues(const studio_handle *, const char *query);
char *studio_cue_indices(const studio_handle *, const char *query);
// Return the closest visible row, or -1. Track -1 selects the whole mix.
// Pass NULL and 0 for no filter, otherwise borrow count original cue indices.
intptr_t studio_nearest_row(const studio_handle *, uint64_t at_ms, int32_t track,
                            const size_t *rows, size_t count);
char *studio_audio_tracks(const char *path, char **error);
// 1 = Russian, 2 = English, 0 = ambiguous or no letters.
uint8_t studio_text_language(const char *text);
char *studio_text(const studio_handle *, bool translated);
char *studio_export(const studio_handle *, const char *folder);
char *studio_revise(const studio_handle *, const char *json, const char *folder);
// Poll from one thread until done. Free to cancel or after the terminal poll.
typedef struct studio_suggestions studio_suggestions;
studio_suggestions *studio_suggest(const studio_handle *, const char *root, const char *json, char **error);
char *studio_suggestions_poll(studio_suggestions *);
void studio_suggestions_free(studio_suggestions *);
bool studio_set_gain(const studio_handle *, size_t track, uint16_t percent);
void studio_pause(const studio_handle *, bool paused);
// After sealing all inputs, freeze time once. Drain queued PCM before studio_stop.
void studio_freeze_input_clock(const studio_handle *);
void studio_stop(const studio_handle *, const char *error);
void studio_free(studio_handle *);
void studio_string_free(char *value);

// One blocking export on a worker, cancellable and observable by the UI.
// Track -1 exports the mix. On success run returns a new folder path.
typedef struct studio_wav studio_wav;
studio_wav *studio_wav_new(void);
char *studio_wav_run(const studio_wav *, const studio_handle *, const char *folder,
                     int32_t track, char **error);
uint8_t studio_wav_progress(const studio_wav *);
void studio_wav_cancel(const studio_wav *);
void studio_wav_free(studio_wav *);

// Independent, single-owner reader for completed recordings and files.
// Track -1 plays the mix. Read returns frames of stereo 48 kHz float PCM,
// zero at end, or -1 on error. The capacity is specified in samples.
typedef struct studio_player studio_player;
studio_player *studio_player_new(const studio_handle *, uint64_t start_ms, int32_t track, char **error);
int32_t studio_player_read(studio_player *, float *buffer, size_t samples);
void studio_player_free(studio_player *);
