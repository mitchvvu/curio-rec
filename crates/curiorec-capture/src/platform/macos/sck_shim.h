#ifndef CURIOREC_SCK_SHIM_H
#define CURIOREC_SCK_SHIM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// One captured video frame, tightly packed RGBA (top-down).
typedef void (*cr_frame_cb)(const uint8_t *rgba, uint32_t width, uint32_t height,
                            uint32_t stride, void *ctx);

/// Interleaved 16-bit stereo PCM from the ScreenCaptureKit audio stream.
typedef void (*cr_audio_cb)(const int16_t *samples, uint32_t frames, uint32_t channels,
                            void *ctx);

/// Fatal error after the stream started. The stream is already stopped when this runs.
typedef void (*cr_error_cb)(const char *message, void *ctx);

/// Start capturing `display_id` (non-zero) or `window_id` (non-zero). Exactly one must be set.
///
/// Returns an opaque handle, or NULL with `error_out` filled in. The callbacks may run on any
/// thread from the moment this returns until `cr_sck_stop` returns; `cr_sck_stop` synchronously
/// drains the sample queue, so it is safe to free `ctx` after it.
void *cr_sck_start(uint32_t display_id, uint64_t window_id, uint32_t fps, int with_audio,
                   cr_frame_cb frame_cb, cr_audio_cb audio_cb, cr_error_cb error_cb,
                   void *ctx, char *error_out, size_t error_len);

/// Stop and release a handle from `cr_sck_start`.
void cr_sck_stop(void *handle);

/// 1 when this build/OS can capture system audio (macOS 13+).
int cr_sck_audio_available(void);

#ifdef __cplusplus
}
#endif

#endif
