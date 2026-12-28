#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreImage/CoreImage.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <IOSurface/IOSurface.h>
#import <Metal/Metal.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <os/lock.h>
#import <math.h>
#import <stdbool.h>
#import <stdint.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

static char *hd_metal_dup_json(id obj) {
    NSError *err = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:obj options:0 error:&err];
    if (!data || err) {
        return strdup("{\"ok\":false,\"error\":\"json_serialize_failed\"}");
    }
    char *buf = (char *)malloc(data.length + 1);
    if (!buf) return NULL;
    memcpy(buf, data.bytes, data.length);
    buf[data.length] = '\0';
    return buf;
}

void hd_metal_free_string(char *ptr) {
    if (ptr) free(ptr);
}

// ============================================================================
// Metal 32x32 GPU Tile Diff & Sub-Pixel Block Match Kernels
// ============================================================================
static NSString *const kHyperDiveMetalSrc = @
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "kernel void tile_diff_kernel(\n"
    "    texture2d<float, access::read> currTex [[texture(0)]],\n"
    "    texture2d<float, access::read> prevTex [[texture(1)]],\n"
    "    device uint* tileFlags                 [[buffer(0)]],\n"
    "    constant uint& width                   [[buffer(1)]],\n"
    "    constant uint& height                  [[buffer(2)]],\n"
    "    constant float& threshold              [[buffer(3)]],\n"
    "    uint2 tgid                             [[threadgroup_position_in_grid]],\n"
    "    uint2 ltid                             [[thread_position_in_threadgroup]],\n"
    "    uint lidx                              [[thread_index_in_threadgroup]]) {\n"
    "    threadgroup uint sharedDirty[256];\n"
    "    uint dirty = 0;\n"
    "    uint baseX = tgid.x * 32u + ltid.x * 2u;\n"
    "    uint baseY = tgid.y * 32u + ltid.y * 2u;\n"
    "    for (uint dy = 0; dy < 2u; dy++) {\n"
    "        uint py = baseY + dy;\n"
    "        if (py >= height) continue;\n"
    "        for (uint dx = 0; dx < 2u; dx++) {\n"
    "            uint px = baseX + dx;\n"
    "            if (px >= width) continue;\n"
    "            float4 c = currTex.read(uint2(px, py));\n"
    "            float4 p = prevTex.read(uint2(px, py));\n"
    "            float3 d = abs(c.rgb - p.rgb);\n"
    "            if (max(d.r, max(d.g, d.b)) > threshold) {\n"
    "                dirty = 1;\n"
    "            }\n"
    "        }\n"
    "    }\n"
    "    sharedDirty[lidx] = dirty;\n"
    "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    for (uint stride = 128u; stride > 0u; stride >>= 1u) {\n"
    "        if (lidx < stride) {\n"
    "            sharedDirty[lidx] |= sharedDirty[lidx + stride];\n"
    "        }\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    }\n"
    "    if (lidx == 0u) {\n"
    "        uint tilesX = (width + 31u) / 32u;\n"
    "        tileFlags[tgid.y * tilesX + tgid.x] = sharedDirty[0];\n"
    "    }\n"
    "}\n"
    "kernel void block_match_kernel(\n"
    "    texture2d<float, access::read> currTex [[texture(0)]],\n"
    "    texture2d<float, access::read> prevTex [[texture(1)]],\n"
    "    device float* sadOut                   [[buffer(0)]],\n"
    "    constant uint& width                   [[buffer(1)]],\n"
    "    constant uint& height                  [[buffer(2)]],\n"
    "    constant int& refX                     [[buffer(3)]],\n"
    "    constant int& refY                     [[buffer(4)]],\n"
    "    constant int& searchRadius             [[buffer(5)]],\n"
    "    uint2 tgid                             [[threadgroup_position_in_grid]],\n"
    "    uint2 ltid                             [[thread_position_in_threadgroup]],\n"
    "    uint lidx                              [[thread_index_in_threadgroup]]) {\n"
    "    threadgroup float sharedSad[256];\n"
    "    int dx = int(tgid.x) - searchRadius;\n"
    "    int dy = int(tgid.y) - searchRadius;\n"
    "    int px = refX - 16 + int(ltid.x) * 2;\n"
    "    int py = refY - 16 + int(ltid.y) * 2;\n"
    "    int cx = px + dx;\n"
    "    int cy = py + dy;\n"
    "    float diff = 0.0f;\n"
    "    if (px >= 0 && px < int(width) && py >= 0 && py < int(height) &&\n"
    "        cx >= 0 && cx < int(width) && cy >= 0 && cy < int(height)) {\n"
    "        float4 p = prevTex.read(uint2(px, py));\n"
    "        float4 c = currTex.read(uint2(cx, cy));\n"
    "        float3 ad = abs(c.rgb - p.rgb);\n"
    "        diff = ad.r + ad.g + ad.b;\n"
    "    } else {\n"
    "        diff = 0.75f;\n"
    "    }\n"
    "    sharedSad[lidx] = diff;\n"
    "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    for (uint stride = 128u; stride > 0u; stride >>= 1u) {\n"
    "        if (lidx < stride) {\n"
    "            sharedSad[lidx] += sharedSad[lidx + stride];\n"
    "        }\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    }\n"
    "    if (lidx == 0u) {\n"
    "        uint side = uint(searchRadius * 2 + 1);\n"
    "        sadOut[tgid.y * side + tgid.x] = sharedSad[0];\n"
    "    }\n"
    "}\n";

@interface HDMetalEngine : NSObject
@property(nonatomic, strong) id<MTLDevice> device;
@property(nonatomic, strong) id<MTLCommandQueue> queue;
@property(nonatomic, strong) id<MTLComputePipelineState> tileDiffPSO;
@property(nonatomic, strong) id<MTLComputePipelineState> blockMatchPSO;
@property(nonatomic, strong) dispatch_queue_t serialQueue;
@property(nonatomic, strong) id<MTLBuffer> tileFlagBuf;
@property(nonatomic, assign) NSUInteger tileFlagCap;
@property(nonatomic, strong) id<MTLBuffer> sadBuf;
@property(nonatomic, assign) NSUInteger sadCap;
@property(nonatomic, assign) CVMetalTextureCacheRef texCache;
@end

@implementation HDMetalEngine
+ (instancetype)shared {
    static HDMetalEngine *inst = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        inst = [[HDMetalEngine alloc] init];
    });
    return inst;
}

- (instancetype)init {
    self = [super init];
    if (!self) return nil;
    _serialQueue = dispatch_queue_create("dev.studio-next.hyperdive.metal", DISPATCH_QUEUE_SERIAL);
    _device = MTLCreateSystemDefaultDevice();
    if (!_device) return self;
    _queue = [_device newCommandQueue];
    NSError *err = nil;
    id<MTLLibrary> lib = [_device newLibraryWithSource:kHyperDiveMetalSrc options:nil error:&err];
    if (lib) {
        id<MTLFunction> fn = [lib newFunctionWithName:@"tile_diff_kernel"];
        if (fn) {
            _tileDiffPSO = [_device newComputePipelineStateWithFunction:fn error:&err];
        }
        id<MTLFunction> bmFn = [lib newFunctionWithName:@"block_match_kernel"];
        if (bmFn) {
            _blockMatchPSO = [_device newComputePipelineStateWithFunction:bmFn error:&err];
        }
    }
    CVMetalTextureCacheCreate(kCFAllocatorDefault, NULL, _device, NULL, &_texCache);
    return self;
}

- (void)flushTextureCache {
    if (_texCache) {
        CVMetalTextureCacheFlush(_texCache, 0);
    }
}

- (id<MTLBuffer>)ensureTileFlagBuffer:(NSUInteger)bytes {
    if (!_tileFlagBuf || _tileFlagCap < bytes) {
        _tileFlagBuf = [_device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        _tileFlagCap = _tileFlagBuf ? bytes : 0;
    }
    return _tileFlagBuf;
}

- (id<MTLBuffer>)ensureSadBuffer:(NSUInteger)bytes {
    if (!_sadBuf || _sadCap < bytes) {
        _sadBuf = [_device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        _sadCap = _sadBuf ? bytes : 0;
    }
    return _sadBuf;
}

- (NSDictionary *)runTileDiffCurrTex:(id<MTLTexture>)currTex
                             prevTex:(id<MTLTexture>)prevTex
                           threshold:(float)threshold {
    __block NSDictionary *result = nil;
    dispatch_sync(_serialQueue, ^{
        if (!self.device || !self.queue || !self.tileDiffPSO || !currTex || !prevTex) {
            result = @{@"ok": @NO, @"error": @"metal_engine_or_texture_unavailable"};
            return;
        }
        uint32_t width = (uint32_t)currTex.width;
        uint32_t height = (uint32_t)currTex.height;
        if (width == 0 || height == 0) {
            result = @{@"ok": @NO, @"error": @"zero_texture_dimensions"};
            return;
        }
        uint32_t tilesX = (width + 31u) / 32u;
        uint32_t tilesY = (height + 31u) / 32u;
        uint32_t totalTiles = tilesX * tilesY;
        NSUInteger bufBytes = (NSUInteger)totalTiles * sizeof(uint32_t);
        id<MTLBuffer> flagBuf = [self ensureTileFlagBuffer:bufBytes];
        if (!flagBuf) {
            result = @{@"ok": @NO, @"error": @"failed_to_allocate_tile_flag_buffer"};
            return;
        }
        memset(flagBuf.contents, 0, (size_t)bufBytes);

        CFAbsoluteTime t0 = CFAbsoluteTimeGetCurrent();
        id<MTLCommandBuffer> cmd = [self.queue commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
        [enc setComputePipelineState:self.tileDiffPSO];
        [enc setTexture:currTex atIndex:0];
        [enc setTexture:prevTex atIndex:1];
        [enc setBuffer:flagBuf offset:0 atIndex:0];
        [enc setBytes:&width length:sizeof(uint32_t) atIndex:1];
        [enc setBytes:&height length:sizeof(uint32_t) atIndex:2];
        [enc setBytes:&threshold length:sizeof(float) atIndex:3];
        [enc dispatchThreadgroups:MTLSizeMake(tilesX, tilesY, 1)
            threadsPerThreadgroup:MTLSizeMake(16, 16, 1)];
        [enc endEncoding];
        [cmd commit];
        [cmd waitUntilCompleted];
        double gpuMs = (CFAbsoluteTimeGetCurrent() - t0) * 1000.0;

        const uint32_t *flags = (const uint32_t *)flagBuf.contents;
        uint32_t dirtyCount = 0;
        uint32_t minTX = tilesX, minTY = tilesY, maxTX = 0, maxTY = 0;
        for (uint32_t ty = 0; ty < tilesY; ty++) {
            for (uint32_t tx = 0; tx < tilesX; tx++) {
                if (flags[ty * tilesX + tx] != 0) {
                    dirtyCount++;
                    if (tx < minTX) minTX = tx;
                    if (ty < minTY) minTY = ty;
                    if (tx > maxTX) maxTX = tx;
                    if (ty > maxTY) maxTY = ty;
                }
            }
        }

        id dirtyRectObj = [NSNull null];
        if (dirtyCount > 0) {
            double rx = (double)(minTX * 32u);
            double ry = (double)(minTY * 32u);
            double rw = (double)MIN(width - (minTX * 32u), (maxTX - minTX + 1u) * 32u);
            double rh = (double)MIN(height - (minTY * 32u), (maxTY - minTY + 1u) * 32u);
            dirtyRectObj = @{@"x": @(rx), @"y": @(ry), @"w": @(rw), @"h": @(rh)};
        }

        result = @{
            @"ok": @YES,
            @"width": @(width),
            @"height": @(height),
            @"tiles_x": @(tilesX),
            @"tiles_y": @(tilesY),
            @"total_tiles": @(totalTiles),
            @"dirty_tile_count": @(dirtyCount),
            @"dirty_ratio": @((double)dirtyCount / (double)(totalTiles > 0 ? totalTiles : 1)),
            @"dirty_rect": dirtyRectObj,
            @"gpu_ms": @(gpuMs),
        };
    });
    return result;
}

- (NSDictionary *)runBlockMatchCurrTex:(id<MTLTexture>)currTex
                               prevTex:(id<MTLTexture>)prevTex
                                  refX:(int32_t)refX
                                  refY:(int32_t)refY
                          searchRadius:(int32_t)radius {
    __block NSDictionary *result = nil;
    dispatch_sync(_serialQueue, ^{
        if (!self.device || !self.queue || !self.blockMatchPSO || !currTex || !prevTex) {
            result = @{@"ok": @NO, @"error": @"metal_block_match_unavailable"};
            return;
        }
        uint32_t width = (uint32_t)currTex.width;
        uint32_t height = (uint32_t)currTex.height;
        int32_t rad = MAX(1, MIN(32, radius));
        uint32_t side = (uint32_t)(rad * 2 + 1);
        uint32_t totalCands = side * side;
        NSUInteger bufBytes = (NSUInteger)totalCands * sizeof(float);
        id<MTLBuffer> sadBuf = [self ensureSadBuffer:bufBytes];
        if (!sadBuf) {
            result = @{@"ok": @NO, @"error": @"failed_to_allocate_sad_buffer"};
            return;
        }

        CFAbsoluteTime t0 = CFAbsoluteTimeGetCurrent();
        id<MTLCommandBuffer> cmd = [self.queue commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
        [enc setComputePipelineState:self.blockMatchPSO];
        [enc setTexture:currTex atIndex:0];
        [enc setTexture:prevTex atIndex:1];
        [enc setBuffer:sadBuf offset:0 atIndex:0];
        [enc setBytes:&width length:sizeof(uint32_t) atIndex:1];
        [enc setBytes:&height length:sizeof(uint32_t) atIndex:2];
        [enc setBytes:&refX length:sizeof(int32_t) atIndex:3];
        [enc setBytes:&refY length:sizeof(int32_t) atIndex:4];
        [enc setBytes:&rad length:sizeof(int32_t) atIndex:5];
        [enc dispatchThreadgroups:MTLSizeMake(side, side, 1)
            threadsPerThreadgroup:MTLSizeMake(16, 16, 1)];
        [enc endEncoding];
        [cmd commit];
        [cmd waitUntilCompleted];
        double gpuMs = (CFAbsoluteTimeGetCurrent() - t0) * 1000.0;

        const float *sads = (const float *)sadBuf.contents;
        uint32_t bestIx = (uint32_t)rad, bestIy = (uint32_t)rad;
        float minSad = 1e30f;
        double sumSad = 0.0;
        for (uint32_t cy = 0; cy < side; cy++) {
            for (uint32_t cx = 0; cx < side; cx++) {
                float v = sads[cy * side + cx];
                sumSad += (double)v;
                if (v < minSad) {
                    minSad = v;
                    bestIx = cx;
                    bestIy = cy;
                }
            }
        }
        int32_t bestDx = (int32_t)bestIx - rad;
        int32_t bestDy = (int32_t)bestIy - rad;

        double subDx = (double)bestDx;
        double subDy = (double)bestDy;
        if (bestIx > 0 && bestIx + 1 < side) {
            double l = (double)sads[bestIy * side + bestIx - 1];
            double c = (double)minSad;
            double r = (double)sads[bestIy * side + bestIx + 1];
            double denom = 2.0 * (l - 2.0 * c + r);
            if (fabs(denom) > 1e-5) {
                subDx += fmax(-0.5, fmin(0.5, (l - r) / denom));
            }
        }
        if (bestIy > 0 && bestIy + 1 < side) {
            double t = (double)sads[(bestIy - 1) * side + bestIx];
            double c = (double)minSad;
            double b = (double)sads[(bestIy + 1) * side + bestIx];
            double denom = 2.0 * (t - 2.0 * c + b);
            if (fabs(denom) > 1e-5) {
                subDy += fmax(-0.5, fmin(0.5, (t - b) / denom));
            }
        }

        double meanSad = sumSad / (double)totalCands;
        double conf = (meanSad < 1e-3) ? 0.0 : fmax(0.0, fmin(1.0, 1.0 - ((double)minSad / (meanSad + 1e-4))));

        result = @{
            @"ok": @YES,
            @"dx": @(bestDx),
            @"dy": @(bestDy),
            @"subpixel_dx": @(subDx),
            @"subpixel_dy": @(subDy),
            @"confidence": @(conf),
            @"gpu_ms": @(gpuMs),
        };
    });
    return result;
}
@end

// ============================================================================
// On-Demand ScreenCaptureKit Ring Holder (active ONLY during servo/combo bursts)
// ============================================================================
@interface HDMetalSckDelegate : NSObject <SCStreamOutput, SCStreamDelegate>
@end

static struct os_unfair_lock_s g_msck_lifecycle_lock = OS_UNFAIR_LOCK_INIT;
static struct os_unfair_lock_s g_msck_lock = OS_UNFAIR_LOCK_INIT;
static SCStream *g_msck_stream = nil;
static SCStream *g_msck_stopping = nil;
static SCStream *g_msck_starting = nil;
static HDMetalSckDelegate *g_msck_delegate = nil;
static dispatch_queue_t g_msck_queue = nil;
static CVPixelBufferRef g_msck_curr = NULL;
static CVPixelBufferRef g_msck_prev = NULL;
static uint64_t g_msck_seq = 0;
static bool g_msck_running = false;
static uint32_t g_msck_window = 0;
static CGRect g_msck_bounds;
static double g_msck_received = 0;
static double hd_monotonic(void) { return NSProcessInfo.processInfo.systemUptime; }

// Only the masked capture entry point may turn a local pixel buffer into an image.
// Reject frames from earlier windows, stopped streams and old geometry.
CGImageRef hd_copy_bound_image(uint32_t window, CGRect rect, int *state) {
    os_unfair_lock_lock(&g_msck_lock);
    BOOL bound = g_msck_window != 0;
    BOOL valid = g_msck_running && g_msck_window == window &&
                 CGSizeEqualToSize(rect.size, g_msck_bounds.size);
    *state = !bound ? 0 : (valid ? 1 : -1);
    CVPixelBufferRef buf = valid && g_msck_curr && hd_monotonic() - g_msck_received < 0.25
        ? (CVPixelBufferRef)CFRetain(g_msck_curr) : NULL;
    os_unfair_lock_unlock(&g_msck_lock);
    if (!buf) return NULL;
    static CIContext *ctx;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ ctx = [CIContext contextWithOptions:@{kCIContextCacheIntermediates:@NO}]; });
    CIImage *image = [CIImage imageWithCVPixelBuffer:buf];
    CGImageRef out = [ctx createCGImage:image fromRect:image.extent];
    CFRelease(buf);
    return out;
}

uint64_t hd_bound_stream_sequence(void) {
    os_unfair_lock_lock(&g_msck_lock);
    uint64_t seq = g_msck_running ? g_msck_seq : 0;
    os_unfair_lock_unlock(&g_msck_lock);
    return seq;
}
static NSString *g_msck_error = nil;

@implementation HDMetalSckDelegate
- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
                   ofType:(SCStreamOutputType)type {
    (void)stream;
    if (type != SCStreamOutputTypeScreen || !sampleBuffer) return;
    if (!CMSampleBufferIsValid(sampleBuffer)) return;
    CFArrayRef entries = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (!entries || !CFArrayGetCount(entries)) return;
    NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(entries, 0);
    NSNumber *status = info[SCStreamFrameInfoStatus];
    if (!status || status.integerValue != SCFrameStatusComplete) return;
    CVImageBufferRef img = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!img) return;
    CVPixelBufferRef pb = (CVPixelBufferRef)img;
    CFRetain(pb);

    os_unfair_lock_lock(&g_msck_lock);
    if ((g_msck_running && stream == g_msck_stream) || stream == g_msck_starting) {
        g_msck_received = hd_monotonic();
        if (g_msck_prev) CFRelease(g_msck_prev);
        g_msck_prev = g_msck_curr;
        g_msck_curr = pb;
        g_msck_seq += 1;
    } else {
        CFRelease(pb);
    }
    os_unfair_lock_unlock(&g_msck_lock);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    os_unfair_lock_lock(&g_msck_lock);
    if (stream != g_msck_stream) { os_unfair_lock_unlock(&g_msck_lock); return; }
    g_msck_running = false;
    if (error) {
        g_msck_error = error.localizedDescription;
    }
    os_unfair_lock_unlock(&g_msck_lock);
}
@end

static void hd_msck_stop_tracked(SCStream *stream) {
    if (!stream) return;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [stream stopCaptureWithCompletionHandler:^(NSError *err) {
        os_unfair_lock_lock(&g_msck_lock);
        if (err) g_msck_error = err.localizedDescription;
        if (g_msck_stopping == stream) {
            g_msck_stopping = nil;
        }
        os_unfair_lock_unlock(&g_msck_lock);
        dispatch_semaphore_signal(sem);
    }];
    if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) != 0) {
        os_unfair_lock_lock(&g_msck_lock);
        if (g_msck_stopping == stream) {
            g_msck_stopping = nil;
            g_msck_error = @"scstream_stop_timeout";
        }
        os_unfair_lock_unlock(&g_msck_lock);
    }
}

static id<MTLTexture> hd_texture_from_pixel_buffer(CVPixelBufferRef buf, CVMetalTextureRef *outCvTex) {
    if (!buf) return nil;
    HDMetalEngine *metal = [HDMetalEngine shared];
    if (!metal.texCache) return nil;
    size_t w = CVPixelBufferGetWidth(buf);
    size_t h = CVPixelBufferGetHeight(buf);
    CVMetalTextureRef cvTex = NULL;
    CVReturn rc = CVMetalTextureCacheCreateTextureFromImage(
        kCFAllocatorDefault,
        metal.texCache,
        buf,
        NULL,
        MTLPixelFormatBGRA8Unorm,
        w,
        h,
        0,
        &cvTex);
    if (rc != kCVReturnSuccess || !cvTex) return nil;
    id<MTLTexture> tex = CVMetalTextureGetTexture(cvTex);
    if (outCvTex) {
        *outCvTex = cvTex;
    } else {
        CFRelease(cvTex);
    }
    return tex;
}

int hd_metal_sck_is_running(void) {
    os_unfair_lock_lock(&g_msck_lock);
    bool running = g_msck_running && g_msck_stream != nil;
    os_unfair_lock_unlock(&g_msck_lock);
    return running ? 1 : 0;
}

char *hd_metal_probe(void) {
    HDMetalEngine *metal = [HDMetalEngine shared];
    BOOL deviceOk = (metal.device != nil);
    BOOL tileOk = (metal.tileDiffPSO != nil);
    BOOL blockOk = (metal.blockMatchPSO != nil);
    BOOL sckOk = (hd_metal_sck_is_running() != 0);
    return hd_metal_dup_json(@{
        @"ok": @((BOOL)(deviceOk && tileOk && blockOk)),
        @"device_name": metal.device ? (metal.device.name ?: @"unknown") : @"",
        @"tile_diff_ready": @(tileOk),
        @"block_match_ready": @(blockOk),
        @"sck_running": @(sckOk),
    });
}

char *hd_metal_sck_start(uint32_t target_fps, uint32_t window_id, int owner_pid) {
    os_unfair_lock_lock(&g_msck_lifecycle_lock);
    os_unfair_lock_lock(&g_msck_lock);
    if (g_msck_stopping) {
        os_unfair_lock_unlock(&g_msck_lock);
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"prior_stream_stop_unconfirmed"});
    }
    bool already = g_msck_running && g_msck_stream != nil;
    os_unfair_lock_unlock(&g_msck_lock);
    if (already) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"stream_already_bound"});
    }

    if (!CGPreflightScreenCaptureAccess()) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"screen_capture_permission_missing"});
    }

    __block SCShareableContent *content = nil;
    __block NSError *contentErr = nil;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [SCShareableContent getShareableContentExcludingDesktopWindows:YES
                                               onScreenWindowsOnly:YES
                                                 completionHandler:^(SCShareableContent *sc, NSError *err) {
        content = sc;
        contentErr = err;
        dispatch_semaphore_signal(sem);
    }];
    if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)) != 0) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"timeout_querying_shareable_content"});
    }
    if (contentErr || !content || content.windows.count == 0) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{
            @"ok": @NO,
            @"error": contentErr ? contentErr.localizedDescription : @"no_visible_windows",
        });
    }

    SCWindow *target = nil;
    for (SCWindow *w in content.windows) {
        if (window_id && owner_pid > 0 && w.windowID == window_id && w.isOnScreen &&
            w.owningApplication.processID == owner_pid && owner_pid != getpid() && w.windowLayer == 0) {
            target = w; break;
        }
    }
    if (!target) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"window_owner_not_visible"});
    }
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
    SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
    CGFloat scale = 1;
    if (@available(macOS 14.0, *)) { scale = MAX(1, filter.pointPixelScale); cfg.ignoreShadowsSingleWindow = YES; }
    size_t pxW = (size_t)MAX(1, round(target.frame.size.width * scale));
    size_t pxH = (size_t)MAX(1, round(target.frame.size.height * scale));
    cfg.width = pxW;
    cfg.height = pxH;
    cfg.pixelFormat = kCVPixelFormatType_32BGRA;
    // Keep room for the previous and current retained frames plus delivery.
    cfg.queueDepth = 4;
    cfg.showsCursor = NO;
    cfg.capturesAudio = NO;
    uint32_t fps = target_fps == 0 ? 60 : MIN(120u, target_fps);
    cfg.minimumFrameInterval = CMTimeMake(1, (int32_t)fps);

    if (!g_msck_queue) {
        g_msck_queue = dispatch_queue_create("dev.studio-next.hyperdive.msck", DISPATCH_QUEUE_SERIAL);
    }
    HDMetalSckDelegate *del = [[HDMetalSckDelegate alloc] init];
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:del];

    NSError *addErr = nil;
    if (![stream addStreamOutput:del type:SCStreamOutputTypeScreen sampleHandlerQueue:g_msck_queue error:&addErr]) {
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{
            @"ok": @NO,
            @"error": addErr ? addErr.localizedDescription : @"failed_to_attach_stream_output",
        });
    }

    __block NSError *startErr = nil;
    __block bool abandoned = false;
    __block bool completed = false;
    dispatch_semaphore_t startSem = dispatch_semaphore_create(0);
    os_unfair_lock_lock(&g_msck_lock);
    g_msck_starting = stream;
    os_unfair_lock_unlock(&g_msck_lock);
    [stream startCaptureWithCompletionHandler:^(NSError *err) {
        os_unfair_lock_lock(&g_msck_lock);
        startErr = err;
        completed = true;
        bool late = abandoned;
        if (late && err && g_msck_stopping == stream) g_msck_stopping = nil;
        os_unfair_lock_unlock(&g_msck_lock);
        dispatch_semaphore_signal(startSem);
        if (late && !err) {
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
                hd_msck_stop_tracked(stream);
            });
        }
    }];
    if (dispatch_semaphore_wait(startSem, dispatch_time(DISPATCH_TIME_NOW, 4 * NSEC_PER_SEC)) != 0) {
        os_unfair_lock_lock(&g_msck_lock);
        abandoned = true;
        g_msck_starting = nil;
        if(g_msck_curr){CFRelease(g_msck_curr);g_msck_curr=NULL;}
        if(g_msck_prev){CFRelease(g_msck_prev);g_msck_prev=NULL;}
        g_msck_seq=0;
        bool mustStop = completed && !startErr;
        if (!completed || mustStop) g_msck_stopping = stream;
        os_unfair_lock_unlock(&g_msck_lock);
        if (mustStop) hd_msck_stop_tracked(stream);
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"timeout_starting_scstream"});
    }
    if (startErr) {
        os_unfair_lock_lock(&g_msck_lock);
        g_msck_starting = nil;
        if(g_msck_curr){CFRelease(g_msck_curr);g_msck_curr=NULL;}
        if(g_msck_prev){CFRelease(g_msck_prev);g_msck_prev=NULL;}
        g_msck_seq=0;
        os_unfair_lock_unlock(&g_msck_lock);
        os_unfair_lock_unlock(&g_msck_lifecycle_lock);
        return hd_metal_dup_json(@{@"ok": @NO, @"error": startErr.localizedDescription});
    }

    os_unfair_lock_lock(&g_msck_lock);
    g_msck_starting=nil;
    g_msck_stream = stream;
    g_msck_bounds = target.frame;
    g_msck_window = window_id;
    g_msck_delegate = del;
    g_msck_running = true;
    g_msck_error = nil;
    os_unfair_lock_unlock(&g_msck_lock);

    for (int i = 0; i < 100; i++) {
        os_unfair_lock_lock(&g_msck_lock);
        uint64_t seq = g_msck_seq;
        os_unfair_lock_unlock(&g_msck_lock);
        if (seq > 0) break;
        usleep(20000);
    }

    os_unfair_lock_unlock(&g_msck_lifecycle_lock);
    return hd_metal_dup_json(@{
        @"ok": @YES,
        @"width": @(pxW),
        @"height": @(pxH),
        @"target_fps": @(fps),
    });
}

void hd_metal_sck_stop(void) {
    os_unfair_lock_lock(&g_msck_lifecycle_lock);
    os_unfair_lock_lock(&g_msck_lock);
    SCStream *stream = g_msck_stream;
    if (stream && g_msck_running) g_msck_stopping = stream;
    else stream = nil;
    g_msck_stream = nil;
    g_msck_delegate = nil;
    g_msck_running = false;
    os_unfair_lock_unlock(&g_msck_lock);

    if (stream) hd_msck_stop_tracked(stream);

    os_unfair_lock_lock(&g_msck_lock);
    if (g_msck_curr) { CFRelease(g_msck_curr); g_msck_curr = NULL; }
    if (g_msck_prev) { CFRelease(g_msck_prev); g_msck_prev = NULL; }
    g_msck_seq = 0;
    g_msck_window = 0;
    g_msck_received = 0;
    os_unfair_lock_unlock(&g_msck_lock);

    [[HDMetalEngine shared] flushTextureCache];
    os_unfair_lock_unlock(&g_msck_lifecycle_lock);
}

char *hd_metal_sck_tile_diff(float threshold) {
    os_unfair_lock_lock(&g_msck_lock);
    CVPixelBufferRef curr = g_msck_curr ? (CVPixelBufferRef)CFRetain(g_msck_curr) : NULL;
    CVPixelBufferRef prev = g_msck_prev ? (CVPixelBufferRef)CFRetain(g_msck_prev) : NULL;
    uint64_t seq = g_msck_seq;
    bool running = g_msck_running;
    NSString *errStr = g_msck_error;
    os_unfair_lock_unlock(&g_msck_lock);

    if (!curr) {
        return hd_metal_dup_json(@{
            @"ok": @NO,
            @"running": @(running),
            @"frame_seq": @(seq),
            @"error": errStr ?: @"no_captured_frame_yet",
        });
    }

    CVMetalTextureRef currCv = NULL, prevCv = NULL;
    id<MTLTexture> currTex = hd_texture_from_pixel_buffer(curr, &currCv);
    id<MTLTexture> prevTex = prev ? hd_texture_from_pixel_buffer(prev, &prevCv) : currTex;
    NSDictionary *diffRes = [[HDMetalEngine shared] runTileDiffCurrTex:currTex
                                                               prevTex:prevTex
                                                             threshold:threshold];
    if (currCv) CFRelease(currCv);
    if (prevCv) CFRelease(prevCv);
    CFRelease(curr);
    if (prev) CFRelease(prev);
    [[HDMetalEngine shared] flushTextureCache];

    NSMutableDictionary *out = [diffRes mutableCopy];
    out[@"frame_seq"] = @(seq);
    out[@"running"] = @(running);
    out[@"had_prev_frame"] = @((BOOL)(prev != NULL));
    return hd_metal_dup_json(out);
}

char *hd_metal_sck_track_patch(int32_t ref_x, int32_t ref_y, int32_t search_radius) {
    os_unfair_lock_lock(&g_msck_lock);
    CVPixelBufferRef curr = g_msck_curr ? (CVPixelBufferRef)CFRetain(g_msck_curr) : NULL;
    CVPixelBufferRef prev = g_msck_prev ? (CVPixelBufferRef)CFRetain(g_msck_prev) : NULL;
    os_unfair_lock_unlock(&g_msck_lock);
    if (!curr) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"no_captured_sck_frame"});
    }
    CVMetalTextureRef currCv = NULL, prevCv = NULL;
    id<MTLTexture> currTex = hd_texture_from_pixel_buffer(curr, &currCv);
    id<MTLTexture> prevTex = prev ? hd_texture_from_pixel_buffer(prev, &prevCv) : currTex;
    NSDictionary *res = [[HDMetalEngine shared] runBlockMatchCurrTex:currTex
                                                             prevTex:prevTex
                                                                refX:ref_x
                                                                refY:ref_y
                                                        searchRadius:search_radius];
    if (currCv) CFRelease(currCv);
    if (prevCv) CFRelease(prevCv);
    CFRelease(curr);
    if (prev) CFRelease(prev);
    [[HDMetalEngine shared] flushTextureCache];
    return hd_metal_dup_json(res);
}

char *hd_metal_tile_diff_rgba(
    const uint8_t *prev_rgba,
    const uint8_t *curr_rgba,
    uint32_t width,
    uint32_t height,
    float threshold
) {
    if (!prev_rgba || !curr_rgba || width == 0 || height == 0) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"invalid_rgba_buffers"});
    }
    HDMetalEngine *metal = [HDMetalEngine shared];
    if (!metal.device || !metal.tileDiffPSO) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"metal_unavailable"});
    }
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                    width:width
                                                                                   height:height
                                                                                mipmapped:NO];
    desc.usage = MTLTextureUsageShaderRead;
    id<MTLTexture> prevTex = [metal.device newTextureWithDescriptor:desc];
    id<MTLTexture> currTex = [metal.device newTextureWithDescriptor:desc];
    if (!prevTex || !currTex) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"failed_to_create_metal_textures"});
    }
    MTLRegion reg = MTLRegionMake2D(0, 0, width, height);
    NSUInteger bpr = (NSUInteger)width * 4u;
    [prevTex replaceRegion:reg mipmapLevel:0 withBytes:prev_rgba bytesPerRow:bpr];
    [currTex replaceRegion:reg mipmapLevel:0 withBytes:curr_rgba bytesPerRow:bpr];
    NSDictionary *res = [metal runTileDiffCurrTex:currTex prevTex:prevTex threshold:threshold];
    return hd_metal_dup_json(res);
}

char *hd_metal_track_patch_rgba(
    const uint8_t *prev_rgba,
    const uint8_t *curr_rgba,
    uint32_t width,
    uint32_t height,
    int32_t ref_x,
    int32_t ref_y,
    int32_t search_radius
) {
    if (!prev_rgba || !curr_rgba || width < 16 || height < 16) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"invalid_rgba_buffers_or_dims"});
    }
    if (search_radius <= 0) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"invalid_search_radius"});
    }
    if (ref_x < 0 || ref_y < 0 || ref_x >= (int32_t)width || ref_y >= (int32_t)height) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"ref_out_of_bounds"});
    }
    HDMetalEngine *metal = [HDMetalEngine shared];
    if (!metal.device || !metal.blockMatchPSO) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"metal_block_matcher_unavailable"});
    }
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                    width:width
                                                                                   height:height
                                                                                mipmapped:NO];
    desc.usage = MTLTextureUsageShaderRead;
    id<MTLTexture> prevTex = [metal.device newTextureWithDescriptor:desc];
    id<MTLTexture> currTex = [metal.device newTextureWithDescriptor:desc];
    if (!prevTex || !currTex) {
        return hd_metal_dup_json(@{@"ok": @NO, @"error": @"failed_to_allocate_metal_textures"});
    }
    MTLRegion reg = MTLRegionMake2D(0, 0, width, height);
    NSUInteger bpr = (NSUInteger)width * 4u;
    [prevTex replaceRegion:reg mipmapLevel:0 withBytes:prev_rgba bytesPerRow:bpr];
    [currTex replaceRegion:reg mipmapLevel:0 withBytes:curr_rgba bytesPerRow:bpr];
    NSDictionary *res = [metal runBlockMatchCurrTex:currTex
                                            prevTex:prevTex
                                               refX:ref_x
                                               refY:ref_y
                                       searchRadius:search_radius];
    return hd_metal_dup_json(res);
}

// ============================================================================
// Relative 3D Mouse Delta Posting (tagged with HYPERDIVE_SOURCE_TAG)
// ============================================================================
int hd_mouse_delta(int64_t dx, int64_t dy, int32_t buttons_mask, uint64_t flags, int64_t source_tag) {
    if (!CGPreflightPostEventAccess()) {
        return -10;
    }
    CGEventRef locEv = CGEventCreate(NULL);
    CGPoint pt = locEv ? CGEventGetLocation(locEv) : CGPointMake(0, 0);
    if (locEv) CFRelease(locEv);

    CGEventType evType = kCGEventMouseMoved;
    CGMouseButton btn = kCGMouseButtonLeft;
    if ((buttons_mask & 1) != 0) {
        evType = kCGEventLeftMouseDragged;
        btn = kCGMouseButtonLeft;
    } else if ((buttons_mask & 2) != 0) {
        evType = kCGEventRightMouseDragged;
        btn = kCGMouseButtonRight;
    } else if ((buttons_mask & 4) != 0) {
        evType = kCGEventOtherMouseDragged;
        btn = kCGMouseButtonCenter;
    }

    CGEventRef ev = CGEventCreateMouseEvent(NULL, evType, pt, btn);
    if (!ev) return -1;
    CGEventSetIntegerValueField(ev, kCGMouseEventDeltaX, dx);
    CGEventSetIntegerValueField(ev, kCGMouseEventDeltaY, dy);
    if (flags != 0) {
        CGEventSetFlags(ev, (CGEventFlags)flags);
    }
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, source_tag);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}
