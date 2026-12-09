// ScreenCaptureKit capture shim for CurioRec.
//
// One SCStream per capture: the screen/window video stream, or a tiny stream used only to read the
// system-audio track. Frames are converted from BGRA CVPixelBuffers to tightly packed RGBA, and
// audio is converted from the stream's linear PCM to interleaved 16-bit stereo, so the Rust side
// never has to touch CoreVideo/CoreMedia.
//
// Requires macOS 12.3 (ScreenCaptureKit); system audio requires macOS 13.

#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

#include <math.h>
#include <string.h>

#include "sck_shim.h"

static void cr_copy_error(char *out, size_t len, NSString *message) {
    if (!out || len == 0) return;
    const char *text = message.UTF8String ?: "ScreenCaptureKit failed";
    strncpy(out, text, len - 1);
    out[len - 1] = '\0';
}

/// True for a fully drawn frame. Idle/blank frames are skipped: the encoder duplicates the previous
/// picture, and skipping them keeps CPU use low while nothing changes.
static BOOL cr_frame_is_complete(CMSampleBufferRef sample) {
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, false);
    if (!attachments || CFArrayGetCount(attachments) == 0) return YES;
    CFDictionaryRef info = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
    if (!info) return YES;
    CFTypeRef statusRef = CFDictionaryGetValue(info, (__bridge const void *)SCStreamFrameInfoStatus);
    if (!statusRef) return YES;
    NSNumber *status = (__bridge NSNumber *)statusRef;
    return status.intValue == SCFrameStatusComplete;
}

@interface CRStreamHandler : NSObject <SCStreamOutput, SCStreamDelegate>
@property(nonatomic, assign) cr_frame_cb frameCallback;
@property(nonatomic, assign) cr_audio_cb audioCallback;
@property(nonatomic, assign) cr_error_cb errorCallback;
@property(nonatomic, assign) void *context;
@end

@implementation CRStreamHandler

- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
                   ofType:(SCStreamOutputType)type {
    if (!sampleBuffer) return;

    if (type == SCStreamOutputTypeScreen) {
        if (!self.frameCallback) return;
        if (!cr_frame_is_complete(sampleBuffer)) return;
        CVPixelBufferRef pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
        if (!pixelBuffer) return;
        if (CVPixelBufferLockBaseAddress(pixelBuffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            return;
        }
        const uint8_t *base = CVPixelBufferGetBaseAddress(pixelBuffer);
        size_t width = CVPixelBufferGetWidth(pixelBuffer);
        size_t height = CVPixelBufferGetHeight(pixelBuffer);
        size_t sourceStride = CVPixelBufferGetBytesPerRow(pixelBuffer);
        if (base && width > 0 && height > 0 && width * 4 <= sourceStride) {
            size_t stride = width * 4;
            uint8_t *rgba = malloc(stride * height);
            if (rgba) {
                for (size_t y = 0; y < height; y++) {
                    const uint8_t *src = base + y * sourceStride;
                    uint8_t *dst = rgba + y * stride;
                    for (size_t x = 0; x < width; x++) {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = 255;
                        src += 4;
                        dst += 4;
                    }
                }
                self.frameCallback(rgba, (uint32_t)width, (uint32_t)height,
                                   (uint32_t)stride, self.context);
                free(rgba);
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, kCVPixelBufferLock_ReadOnly);
        return;
    }

    if (type == SCStreamOutputTypeAudio) {
        if (!self.audioCallback) return;
        [self forwardAudio:sampleBuffer];
    }
}

- (void)forwardAudio:(CMSampleBufferRef)sampleBuffer {
    CMFormatDescriptionRef description = CMSampleBufferGetFormatDescription(sampleBuffer);
    if (!description) return;
    const AudioStreamBasicDescription *asbd =
        CMAudioFormatDescriptionGetStreamBasicDescription(description);
    if (!asbd || asbd->mFormatID != kAudioFormatLinearPCM) return;
    if (asbd->mChannelsPerFrame == 0 || asbd->mBitsPerChannel == 0) return;

    uint32_t frames = (uint32_t)CMSampleBufferGetNumSamples(sampleBuffer);
    if (frames == 0) return;

    size_t listSize = 0;
    CMBlockBufferRef block = NULL;
    OSStatus status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer, &listSize, NULL, 0, NULL, NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &block);
    if (status != noErr || listSize == 0) return;

    AudioBufferList *list = (AudioBufferList *)malloc(listSize);
    if (!list) {
        if (block) CFRelease(block);
        return;
    }
    status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer, NULL, list, listSize, NULL, NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &block);
    if (status != noErr) {
        free(list);
        if (block) CFRelease(block);
        return;
    }

    uint32_t sourceChannels = asbd->mChannelsPerFrame;
    uint32_t outputChannels = sourceChannels == 1 ? 2 : MIN(sourceChannels, 2u);
    BOOL isFloat = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
    BOOL nonInterleaved = (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
    uint32_t bytesPerSample = asbd->mBitsPerChannel / 8;
    int16_t *out = malloc(sizeof(int16_t) * frames * outputChannels);
    if (!out) {
        free(list);
        if (block) CFRelease(block);
        return;
    }

    for (uint32_t frame = 0; frame < frames; frame++) {
        for (uint32_t channel = 0; channel < outputChannels; channel++) {
            uint32_t source = MIN(channel, sourceChannels - 1);
            uint32_t bufferIndex = nonInterleaved ? source : 0;
            if (bufferIndex >= list->mNumberBuffers) continue;
            const AudioBuffer *buffer = &list->mBuffers[bufferIndex];
            if (!buffer->mData) continue;
            uint32_t index = nonInterleaved ? frame : frame * sourceChannels + source;
            const uint8_t *sample = (const uint8_t *)buffer->mData + (size_t)index * bytesPerSample;
            int16_t value = 0;
            if (isFloat && bytesPerSample == 4) {
                float value32 = 0;
                memcpy(&value32, sample, sizeof(value32));
                float limited = fmaxf(-1.0f, fminf(1.0f, value32));
                value = (int16_t)lrintf(limited * 32767.0f);
            } else if (!isFloat && bytesPerSample == 2) {
                memcpy(&value, sample, sizeof(value));
            } else if (!isFloat && bytesPerSample == 4) {
                int32_t value32 = 0;
                memcpy(&value32, sample, sizeof(value32));
                value = (int16_t)(value32 >> 16);
            }
            out[(size_t)frame * outputChannels + channel] = value;
        }
    }

    self.audioCallback(out, frames, outputChannels, self.context);
    free(out);
    free(list);
    if (block) CFRelease(block);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    if (self.errorCallback) {
        NSString *message = error.localizedDescription ?: @"ScreenCaptureKit stopped";
        self.errorCallback(message.UTF8String, self.context);
    }
}

@end

@interface CRSckSession : NSObject
@property(nonatomic, strong) SCStream *stream;
@property(nonatomic, strong) CRStreamHandler *handler;
@property(nonatomic, strong) dispatch_queue_t queue;
@end

@implementation CRSckSession

- (BOOL)startWithDisplay:(uint32_t)displayID
                  window:(uint64_t)windowID
                     fps:(uint32_t)fps
                   audio:(BOOL)withAudio
                   frame:(cr_frame_cb)frameCallback
            audioHandler:(cr_audio_cb)audioCallback
                   error:(cr_error_cb)errorCallback
                 context:(void *)context
               errorText:(NSString **)errorText {
    if (@available(macOS 12.3, *)) {
        // ScreenCaptureKit only reports content once the process has the Screen Recording
        // permission; without it the completion still fires, with no displays.
        __block SCShareableContent *content = nil;
        __block NSError *contentError = nil;
        dispatch_semaphore_t ready = dispatch_semaphore_create(0);
        [SCShareableContent
            getShareableContentExcludingDesktopWindows:NO
                                  onScreenWindowsOnly:YES
                                    completionHandler:^(SCShareableContent *shareable, NSError *error) {
                                        content = shareable;
                                        contentError = error;
                                        dispatch_semaphore_signal(ready);
                                    }];
        if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) != 0) {
            *errorText = @"ScreenCaptureKit did not answer; grant Screen Recording permission in System Settings ▸ Privacy & Security";
            return NO;
        }
        if (contentError) {
            *errorText = contentError.localizedDescription;
            return NO;
        }
        if (!content) {
            *errorText = @"ScreenCaptureKit returned no shareable content";
            return NO;
        }

        SCContentFilter *filter = nil;
        CGSize size = CGSizeMake(2, 2);
        if (windowID != 0) {
            SCWindow *target = nil;
            for (SCWindow *candidate in content.windows) {
                if (candidate.windowID == windowID) {
                    target = candidate;
                    break;
                }
            }
            if (!target) {
                *errorText = @"the window is no longer available (it may have closed)";
                return NO;
            }
            filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
            CGFloat scale = 2.0;
            if (@available(macOS 14.0, *)) {
                scale = filter.pointPixelScale;
            } else {
                scale = NSScreen.mainScreen.backingScaleFactor ?: 2.0;
            }
            size = CGSizeMake(target.frame.size.width * scale, target.frame.size.height * scale);
        } else {
            CGDirectDisplayID wanted = displayID != 0 ? displayID : CGMainDisplayID();
            SCDisplay *target = nil;
            for (SCDisplay *candidate in content.displays) {
                if (candidate.displayID == wanted) {
                    target = candidate;
                    break;
                }
            }
            if (!target) {
                *errorText = @"the selected display is no longer available";
                return NO;
            }
            filter = [[SCContentFilter alloc] initWithDisplay:target excludingWindows:@[]];
            size = CGSizeMake(target.width, target.height);
        }

        SCStreamConfiguration *configuration = [[SCStreamConfiguration alloc] init];
        CGSize outputSize = size;
        if (frameCallback == NULL) {
            // Audio-only stream: the video output exists because ScreenCaptureKit requires one, but
            // a tiny picture keeps the per-frame work negligible.
            outputSize = CGSizeMake(16, 16);
        }
        configuration.width = (size_t)MAX(2.0, round(outputSize.width));
        configuration.height = (size_t)MAX(2.0, round(outputSize.height));
        configuration.minimumFrameInterval = CMTimeMake(1, (int32_t)MAX(1u, fps));
        configuration.queueDepth = 6;
        configuration.pixelFormat = kCVPixelFormatType_32BGRA;
        configuration.showsCursor = NO;
        configuration.scalesToFit = YES;
        if (@available(macOS 13.0, *)) {
            configuration.capturesAudio = withAudio;
            configuration.sampleRate = 48000;
            configuration.channelCount = 2;
            configuration.excludesCurrentProcessAudio = YES;
        } else if (withAudio) {
            *errorText = @"system audio capture needs macOS 13 or newer";
            return NO;
        }

        self.handler = [[CRStreamHandler alloc] init];
        self.handler.frameCallback = frameCallback;
        self.handler.audioCallback = audioCallback;
        self.handler.errorCallback = errorCallback;
        self.handler.context = context;
        self.queue = dispatch_queue_create("ai.curiorec.screencapturekit", DISPATCH_QUEUE_SERIAL);

        NSError *addError = nil;
        self.stream = [[SCStream alloc] initWithFilter:filter configuration:configuration delegate:self.handler];
        if (![self.stream addStreamOutput:self.handler
                                    type:SCStreamOutputTypeScreen
                      sampleHandlerQueue:self.queue
                                   error:&addError]) {
            *errorText = addError.localizedDescription ?: @"cannot attach the screen output";
            self.stream = nil;
            return NO;
        }
        if (withAudio) {
            if (@available(macOS 13.0, *)) {
                addError = nil;
                if (![self.stream addStreamOutput:self.handler
                                            type:SCStreamOutputTypeAudio
                              sampleHandlerQueue:self.queue
                                           error:&addError]) {
                    *errorText = addError.localizedDescription ?: @"cannot attach the audio output";
                    self.stream = nil;
                    return NO;
                }
            }
        }

        __block NSError *startError = nil;
        dispatch_semaphore_t started = dispatch_semaphore_create(0);
        [self.stream startCaptureWithCompletionHandler:^(NSError *error) {
            startError = error;
            dispatch_semaphore_signal(started);
        }];
        if (dispatch_semaphore_wait(started, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) != 0) {
            *errorText = @"ScreenCaptureKit did not start capturing in time";
            self.stream = nil;
            return NO;
        }
        if (startError) {
            *errorText = startError.localizedDescription;
            self.stream = nil;
            return NO;
        }
        return YES;
    }

    *errorText = @"ScreenCaptureKit needs macOS 12.3 or newer";
    return NO;
}

- (void)stop {
    SCStream *stream = self.stream;
    if (!stream) return;
    dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
    [stream stopCaptureWithCompletionHandler:^(NSError *error) {
        (void)error;
        dispatch_semaphore_signal(stopped);
    }];
    dispatch_semaphore_wait(stopped, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC));
    if (self.queue) {
        // Drain callbacks that were already queued before the session is released.
        dispatch_sync(self.queue, ^{
        });
    }
    [stream removeStreamOutput:self.handler type:SCStreamOutputTypeScreen error:nil];
    if (@available(macOS 13.0, *)) {
        [stream removeStreamOutput:self.handler type:SCStreamOutputTypeAudio error:nil];
    }
    self.stream = nil;
    self.handler = nil;
}

@end

void *cr_sck_start(uint32_t display_id, uint64_t window_id, uint32_t fps, int with_audio,
                   cr_frame_cb frame_cb, cr_audio_cb audio_cb, cr_error_cb error_cb,
                   void *ctx, char *error_out, size_t error_len) {
    @autoreleasepool {
        CRSckSession *session = [[CRSckSession alloc] init];
        NSString *errorText = nil;
        BOOL started = [session startWithDisplay:display_id
                                          window:window_id
                                             fps:fps
                                           audio:with_audio != 0
                                           frame:frame_cb
                                    audioHandler:audio_cb
                                           error:error_cb
                                         context:ctx
                                       errorText:&errorText];
        if (!started) {
            cr_copy_error(error_out, error_len, errorText ?: @"ScreenCaptureKit could not start");
            return NULL;
        }
        return (void *)CFBridgingRetain(session);
    }
}

void cr_sck_stop(void *handle) {
    if (!handle) return;
    CRSckSession *session = (__bridge CRSckSession *)handle;
    [session stop];
    CFRelease(handle);
}

int cr_sck_audio_available(void) {
    if (@available(macOS 13.0, *)) {
        return 1;
    }
    return 0;
}
