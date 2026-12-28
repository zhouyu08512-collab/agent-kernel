// SPDX-License-Identifier: LicenseRef-MITNC-1.0
// RATIONALE: Strictly public macOS visual/AX/HID frameworks; zero audio/speech/private APIs.

#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <Vision/Vision.h>
#include <os/lock.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#define HD_SOURCE_TAG 0x05C7D1FELL

static _Atomic bool g_hd_capture_active = false;
static _Atomic bool g_hd_tap_active = false;
static _Atomic uint64_t g_hd_modifier_mask = 0;

static char *hd_dup_json(id obj) {
    if (!obj) {
        return strdup("{\"ok\":false,\"error\":\"null_json_object\"}");
    }
    NSError *err = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:obj options:0 error:&err];
    if (!data || err) {
        return strdup("{\"ok\":false,\"error\":\"json_serialize_failed\"}");
    }
    NSString *str = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (!str) {
        return strdup("{\"ok\":false,\"error\":\"utf8_encode_failed\"}");
    }
    return strdup([str UTF8String]);
}

void hd_free_string(char *ptr) {
    if (ptr) {
        free(ptr);
    }
}

static uint64_t hd_now_ms(void) {
    return (uint64_t)(CFAbsoluteTimeGetCurrent() * 1000.0 + 978307200000.0);
}

static double hd_backing_scale_for_rect(CGRect rect) {
    CGPoint mid = CGPointMake(CGRectGetMidX(rect), CGRectGetMidY(rect));
    NSArray<NSScreen *> *screens = [NSScreen screens];
    CGFloat primaryH = screens.firstObject ? screens.firstObject.frame.size.height : 0.0;
    CGPoint appKitMid = CGPointMake(mid.x, primaryH - mid.y);
    for (NSScreen *scr in screens) {
        if (NSPointInRect(appKitMid, scr.frame)) {
            return scr.backingScaleFactor > 0.0 ? (double)scr.backingScaleFactor : 1.0;
        }
    }
    return (screens.firstObject && screens.firstObject.backingScaleFactor > 0.0)
               ? (double)screens.firstObject.backingScaleFactor
               : 1.0;
}

static NSString *hd_ax_copy_string(AXUIElementRef el, CFStringRef attr) {
    CFTypeRef val = NULL;
    if (AXUIElementCopyAttributeValue(el, attr, &val) != kAXErrorSuccess || !val) {
        if (val) CFRelease(val);
        return nil;
    }
    NSString *out = nil;
    if (CFGetTypeID(val) == CFStringGetTypeID()) {
        out = [(__bridge NSString *)val copy];
    } else if (CFGetTypeID(val) == CFNumberGetTypeID()) {
        out = [(__bridge NSNumber *)val stringValue];
    }
    CFRelease(val);
    return out;
}

static BOOL hd_ax_copy_rect(AXUIElementRef el, CGRect *outRect) {
    CFTypeRef posRef = NULL;
    CFTypeRef sizeRef = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXPositionAttribute, &posRef) != kAXErrorSuccess || !posRef) {
        if (posRef) CFRelease(posRef);
        return NO;
    }
    if (AXUIElementCopyAttributeValue(el, kAXSizeAttribute, &sizeRef) != kAXErrorSuccess || !sizeRef) {
        CFRelease(posRef);
        if (sizeRef) CFRelease(sizeRef);
        return NO;
    }
    CGPoint pt = CGPointZero;
    CGSize sz = CGSizeZero;
    BOOL ok = (CFGetTypeID(posRef) == AXValueGetTypeID() &&
               AXValueGetValue((AXValueRef)posRef, kAXValueCGPointType, &pt)) &&
              (CFGetTypeID(sizeRef) == AXValueGetTypeID() &&
               AXValueGetValue((AXValueRef)sizeRef, kAXValueCGSizeType, &sz));
    CFRelease(posRef);
    CFRelease(sizeRef);
    if (!ok || sz.width <= 0.0 || sz.height <= 0.0) {
        return NO;
    }
    *outRect = CGRectMake(pt.x, pt.y, sz.width, sz.height);
    return YES;
}

static NSDictionary *hd_find_window_for_pid(pid_t targetPid) {
    pid_t selfPid = getpid();
    NSArray *list = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID));
    for (NSDictionary *w in list) {
        NSNumber *layer = w[(id)kCGWindowLayer];
        NSNumber *alpha = w[(id)kCGWindowAlpha];
        if (!layer || layer.intValue != 0) continue;
        if (alpha && alpha.doubleValue <= 0.01) continue;
        pid_t owner = [w[(id)kCGWindowOwnerPID] intValue];
        if (targetPid <= 0 && owner == selfPid) continue;
        if (targetPid > 0 && owner != targetPid) continue;
        CGRect bounds = CGRectZero;
        if (!w[(id)kCGWindowBounds] ||
            !CGRectMakeWithDictionaryRepresentation(
                (__bridge CFDictionaryRef)w[(id)kCGWindowBounds], &bounds)) {
            continue;
        }
        if (bounds.size.width < 40.0 || bounds.size.height < 40.0) continue;
        return w;
    }
    return nil;
}

static pid_t hd_live_frontmost_pid(void) {
    NSDictionary *top = hd_find_window_for_pid(0);
    if (top) {
        pid_t p = [top[(id)kCGWindowOwnerPID] intValue];
        if (p > 0) return p;
    }
    return 0;
}

char *hd_probe_capabilities(void) {
    @autoreleasepool {
        BOOL screen = CGPreflightScreenCaptureAccess();
        BOOL ax = AXIsProcessTrusted();
        BOOL listen = CGPreflightListenEventAccess();
        BOOL post = CGPreflightPostEventAccess();
        return hd_dup_json(@{
            @"ok": @YES,
            @"screen_capture_access": @(screen),
            @"ax_trusted": @(ax),
            @"input_monitoring_access": @(listen),
            @"post_event_access": @(post),
            @"capture_active": @(atomic_load(&g_hd_capture_active)),
            @"event_tap_active": @(atomic_load(&g_hd_tap_active)),
            @"voice_code_included": @NO,
        });
    }
}

char *hd_pointer_location(void) {
    @autoreleasepool {
        CGEventRef ev = CGEventCreate(NULL);
        if (!ev) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"cgevent_create_failed"});
        }
        CGPoint pt = CGEventGetLocation(ev);
        CFRelease(ev);
        return hd_dup_json(@{@"ok": @YES, @"x": @(pt.x), @"y": @(pt.y)});
    }
}

// A dedicated, transient web task never needs an accessibility-tree read.
static _Atomic int g_private_web_pid = 0;
int hd_manual_controls_released(void) {
    // Query aggregate button and modifier state only, never key names or text.
    CGEventSourceStateID src=kCGEventSourceStateHIDSystemState;
    CGEventFlags flags=CGEventSourceFlagsState(src);
    return !CGEventSourceButtonState(src,kCGMouseButtonLeft) && !CGEventSourceButtonState(src,kCGMouseButtonRight)
        && !CGEventSourceButtonState(src,kCGMouseButtonCenter)
        && !(flags & (kCGEventFlagMaskShift | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate | kCGEventFlagMaskCommand));
}
int hd_private_input_clear(void) { return !IsSecureEventInputEnabled(); }
// Only aggregate idle time. Do not retain key codes, text or coordinates.
int hd_private_window_idle(int pid) {
    if (pid<=0 || pid!=atomic_load(&g_private_web_pid) || !hd_private_input_clear() || !hd_manual_controls_released()) return 0;
    double idle=CGEventSourceSecondsSinceLastEventType(kCGEventSourceStateHIDSystemState,kCGAnyInputEventType);
    return isfinite(idle) && idle>=1.2;
}
int hd_set_private_web_pid(int pid) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (pid <= 0 || ![app.executableURL.lastPathComponent isEqualToString:@"studio-desktop"]) return 0;
        NSURL *own = NSBundle.mainBundle.executableURL.URLByResolvingSymlinksInPath.URLByDeletingLastPathComponent;
        NSURL *other = app.executableURL.URLByResolvingSymlinksInPath.URLByDeletingLastPathComponent;
        if (!own || ![own.path isEqualToString:other.path]) return 0;
        atomic_store(&g_private_web_pid,pid);
        return 1;
    }
}
static int hd_private_focus_status(int pid) {
    if (pid<=0 || pid!=atomic_load(&g_private_web_pid)) return -2;
    if (!hd_private_input_clear()) return -3;
    if (pid!=hd_live_frontmost_pid()) return -4;
    // A CLI may have an old AppKit snapshot. Pump pending notifications and require both checks.
    if ([NSThread isMainThread]) CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.001,true);
    if (NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier!=pid) return -5;
    if (pid!=hd_live_frontmost_pid() || !hd_private_input_clear()) return -6;
    return 1;
}
static int hd_private_pid_is_front(int pid) {return hd_private_focus_status(pid)==1;}
char *hd_front_window(void) {
    @autoreleasepool {
        pid_t pid = hd_live_frontmost_pid();
        NSDictionary *win = (pid > 0) ? hd_find_window_for_pid(pid) : hd_find_window_for_pid(0);
        if (!win) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"no_onscreen_window"});
        }
        pid = [win[(id)kCGWindowOwnerPID] intValue];
        if (pid <= 0) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_window_pid"});
        }
        NSRunningApplication *app =
            [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        NSString *bundleId = (app && app.bundleIdentifier) ? app.bundleIdentifier : @"";
        uint32_t wid = [win[(id)kCGWindowNumber] unsignedIntValue];
        CGRect bounds = CGRectZero;
        CGRectMakeWithDictionaryRepresentation(
            (__bridge CFDictionaryRef)win[(id)kCGWindowBounds], &bounds);
        double scale = hd_backing_scale_for_rect(bounds);
        NSString *title = atomic_load(&g_private_web_pid) ? @"" : win[(id)kCGWindowName];
        if (!atomic_load(&g_private_web_pid) && AXIsProcessTrusted()) {
            AXUIElementRef appEl = AXUIElementCreateApplication(pid);
            if (appEl) {
                AXUIElementSetMessagingTimeout(appEl, 0.3);
                CFTypeRef focused = NULL;
                AXUIElementCopyAttributeValue(appEl, kAXFocusedWindowAttribute, &focused);
                if (focused) {
                    title = hd_ax_copy_string((AXUIElementRef)focused, kAXTitleAttribute) ?: title;
                    // RATIONALE: an autocomplete popup has its own WindowServer ID; resolve the
                    // keyboard-focused window by its exact AX frame when it differs from top window.
                    CGRect focusedRect = CGRectZero;
                    if (hd_ax_copy_rect((AXUIElementRef)focused, &focusedRect) &&
                        !CGRectEqualToRect(focusedRect, bounds)) {
                        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
                            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
                            kCGNullWindowID));
                        for (NSDictionary *w in windows) {
                            if ([w[(id)kCGWindowOwnerPID] intValue] != pid ||
                                [w[(id)kCGWindowLayer] intValue] != 0) {
                                continue;
                            }
                            CGRect candidate = CGRectZero;
                            if (CGRectMakeWithDictionaryRepresentation(
                                    (__bridge CFDictionaryRef)w[(id)kCGWindowBounds], &candidate) &&
                                CGRectEqualToRect(focusedRect, candidate)) {
                                wid = [w[(id)kCGWindowNumber] unsignedIntValue];
                                bounds = focusedRect;
                                scale = hd_backing_scale_for_rect(bounds);
                                break;
                            }
                        }
                    }
                    CFRelease(focused);
                }
                CFRelease(appEl);
            }
        }
        return hd_dup_json(@{
            @"ok": @YES,
            @"pid": @(pid),
            @"window_id": @(wid),
            @"bundle_id": bundleId,
            @"title": title ?: @"",
            @"bounds": @{
                @"x": @(bounds.origin.x),
                @"y": @(bounds.origin.y),
                @"width": @(bounds.size.width),
                @"height": @(bounds.size.height),
            },
            @"backing_scale": @(scale),
        });
    }
}

// Only return rectangles to the local input arbiter. The planner never sees other windows.
static NSDictionary *hd_avoidance_rect(CGRect r) {
    return @{@"x":@(r.origin.x),@"y":@(r.origin.y),@"width":@(r.size.width),@"height":@(r.size.height)};
}
char *hd_private_layout(int pid, uint32_t window) {
    @autoreleasepool {
        if (window==0 || !hd_private_pid_is_front(pid)) return NULL;
        NSArray *ordered=CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,kCGNullWindowID));
        NSMutableArray *blocking=[NSMutableArray array];
        for (NSDictionary *item in ordered) {
            CGRect b=CGRectZero;
            if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)item[(id)kCGWindowBounds],&b)) return NULL;
            if ([item[(id)kCGWindowNumber] unsignedIntValue]==window) {
                if ([item[(id)kCGWindowOwnerPID] intValue]!=pid || [item[(id)kCGWindowLayer] intValue]!=0 || CGRectIsEmpty(b)) return NULL;
                CGFloat h=NSScreen.screens.firstObject.frame.size.height;
                for (NSScreen *screen in NSScreen.screens) {
                    CGRect work=screen.visibleFrame;
                    work.origin.y=h-CGRectGetMaxY(work);
                    if (!CGRectContainsPoint(work,CGPointMake(CGRectGetMidX(b),CGRectGetMidY(b)))) continue;
                    return hd_dup_json(@{@"window":hd_avoidance_rect(b),@"work":hd_avoidance_rect(work),@"blockers":blocking});
                }
                return NULL;
            }
            if (CGRectIsEmpty(b) || [item[(id)kCGWindowAlpha] doubleValue]<0.01) continue;
            if (blocking.count>=96) return NULL;
            [blocking addObject:hd_avoidance_rect(b)];
        }
        return NULL;
    }
}

int hd_hit_owner(int pid, double x, double y) {
    @autoreleasepool {
        if (atomic_load(&g_private_web_pid)) {
            if (!hd_private_pid_is_front(pid)) return 0;
            NSArray *ordered = CFBridgingRelease(CGWindowListCopyWindowInfo(
                kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
            for (NSDictionary *item in ordered) {
                CGRect rect;
                if ([item[(id)kCGWindowAlpha] doubleValue] < 0.01) continue;
                if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)item[(id)kCGWindowBounds],&rect)) continue;
                if (!CGRectContainsPoint(rect,CGPointMake(x,y))) continue;
                return [item[(id)kCGWindowOwnerPID] intValue]==pid &&
                    [item[(id)kCGWindowNumber] isEqual:hd_find_window_for_pid(pid)[(id)kCGWindowNumber]];
            }
            return 0;
        }
        if (pid <= 0 || !AXIsProcessTrusted()) return 0;
        AXUIElementRef sys = AXUIElementCreateSystemWide();
        AXUIElementRef hit = NULL;
        AXUIElementCopyElementAtPosition(sys, (float)x, (float)y, &hit);
        CFRelease(sys);
        pid_t actual = 0;
        if (hit) {
            AXUIElementGetPid(hit, &actual);
            // RATIONALE: web content is drawn by a helper process and reports that helper's pid; the window it sits in still belongs to the target app.
            CFTypeRef host = NULL;
            if (actual != pid &&
                AXUIElementCopyAttributeValue(hit, kAXWindowAttribute, &host) == kAXErrorSuccess && host) {
                if (CFGetTypeID(host) == AXUIElementGetTypeID()) {
                    AXUIElementGetPid((AXUIElementRef)host, &actual);
                }
            }
            if (host) CFRelease(host);
            CFRelease(hit);
        }
        return actual == pid ? 1 : 0;
    }
}

int hd_has_keyboard_focus(int pid) {
    @autoreleasepool {
        if (atomic_load(&g_private_web_pid)) return hd_private_focus_status(pid);
        if (pid <= 0 || hd_live_frontmost_pid() != pid || !AXIsProcessTrusted()) return 0;
        AXUIElementRef sys = AXUIElementCreateSystemWide();
        AXUIElementSetMessagingTimeout(sys, 0.25);
        CFTypeRef focusedRef = NULL;
        AXError err = AXUIElementCopyAttributeValue(sys, kAXFocusedUIElementAttribute, &focusedRef);
        CFRelease(sys);
        if (err != kAXErrorSuccess || !focusedRef) {
            if (focusedRef) CFRelease(focusedRef);
            return 0;
        }
        AXUIElementRef el = (AXUIElementRef)focusedRef;
        pid_t actual = 0;
        AXUIElementGetPid(el, &actual);
        NSString *subrole = hd_ax_copy_string(el, kAXSubroleAttribute) ?: @"";
        CFRelease(focusedRef);
        return (actual == pid && ![subrole isEqualToString:@"AXSecureTextField"]) ? 1 : 0;
    }
}

static CGEventRef hd_probe_tap_cb(CGEventTapProxy proxy, CGEventType type, CGEventRef event, void *refcon) {
    (void)proxy;
    (void)type;
    (void)refcon;
    return event;
}

static BOOL hd_copy_target_window(int pid, AXUIElementRef *outWin) {
    if (pid <= 0) return NO;
    AXUIElementRef appEl = AXUIElementCreateApplication((pid_t)pid);
    if (!appEl) return NO;
    CFTypeRef winRef = NULL;
    AXError err = AXUIElementCopyAttributeValue(appEl, kAXFocusedWindowAttribute, &winRef);
    if (err != kAXErrorSuccess || !winRef) {
        if (winRef) CFRelease(winRef);
        winRef = NULL;
        err = AXUIElementCopyAttributeValue(appEl, kAXMainWindowAttribute, &winRef);
    }
    CFRelease(appEl);
    if (err != kAXErrorSuccess || !winRef) {
        if (winRef) CFRelease(winRef);
        return NO;
    }
    *outWin = (AXUIElementRef)winRef;
    return YES;
}

// Security invariant: read-only; never calls a CGRequest function or a prompting AX check, and never creates a tap without listen access because that can raise a system dialog.
char *hd_probe_permissions_functional(void) {
    @autoreleasepool {
        AXUIElementRef sys = AXUIElementCreateSystemWide();
        AXUIElementSetMessagingTimeout(sys, 0.5);
        CFTypeRef focused = NULL;
        AXError axErr = AXUIElementCopyAttributeValue(sys, kAXFocusedApplicationAttribute, &focused);
        if (focused) CFRelease(focused);
        CFRelease(sys);
        BOOL axOk = axErr == kAXErrorSuccess;
        BOOL axNothingToRead = AXIsProcessTrusted() && (axErr == kAXErrorNoValue || axErr == kAXErrorCannotComplete);
        id axResult = axNothingToRead ? [NSNull null] : @(axOk);

        BOOL listenOk = NO;
        NSString *listenDetail = @"not_authorized";
        if (CGPreflightListenEventAccess()) {
            CFMachPortRef port = CGEventTapCreate(
                kCGHIDEventTap,
                kCGTailAppendEventTap,
                kCGEventTapOptionListenOnly,
                CGEventMaskBit(kCGEventFlagsChanged),
                hd_probe_tap_cb,
                NULL);
            listenOk = port != NULL;
            listenDetail = port ? @"listen_tap_created" : @"listen_tap_refused";
            if (port) {
                CFMachPortInvalidate(port);
                CFRelease(port);
            }
        }

        NSArray *list = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        BOOL others = NO;
        BOOL titled = NO;
        for (NSDictionary *w in list) {
            if ([w[(id)kCGWindowLayer] intValue] != 0) continue;
            if ([w[(id)kCGWindowOwnerPID] intValue] == getpid()) continue;
            others = YES;
            if ([w[(id)kCGWindowName] length] > 0) titled = YES;
        }
        id screenOk = titled ? @YES : (others && !CGPreflightScreenCaptureAccess() ? @NO : [NSNull null]);

        return hd_dup_json(@{
            @"schema": @"studio-hyperdive-permissions-probe/v1",
            @"accessibility": @{
                @"ok": axResult,
                @"detail": axOk ? @"focused_app_read" : [NSString stringWithFormat:@"ax_error_%d", (int)axErr],
            },
            @"input_monitoring": @{@"ok": @(listenOk), @"detail": listenDetail},
            @"screen_capture": @{
                @"ok": screenOk,
                @"detail": titled ? @"window_titles_visible" : @"no_window_titles",
            },
        });
    }
}

char *hd_running_apps(void) {
    @autoreleasepool {
        NSMutableArray *apps = [NSMutableArray array];
        NSArray *list = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionAll | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        NSMutableOrderedSet *pids = [NSMutableOrderedSet orderedSet];
        for (NSDictionary *w in list) {
            if ([w[(id)kCGWindowLayer] intValue] == 0) [pids addObject:w[(id)kCGWindowOwnerPID]];
        }
        for (NSNumber *pid in pids) {
            NSRunningApplication *app =
                [NSRunningApplication runningApplicationWithProcessIdentifier:pid.intValue];
            if (!app || app.activationPolicy != NSApplicationActivationPolicyRegular || app.terminated) continue;
            if (!app.bundleIdentifier.length) continue;
            [apps addObject:@{
                @"bundle_id": app.bundleIdentifier,
                @"name": app.localizedName ?: app.bundleIdentifier,
                @"pid": @(app.processIdentifier),
            }];
        }
        return hd_dup_json(@{@"ok": @YES, @"apps": apps});
    }
}

// Security invariant: acts on a live pid only, so a target that quits after the check can never be launched again.
int hd_bring_to_front(int pid) {
    @autoreleasepool {
        if (pid <= 0 || !AXIsProcessTrusted()) return 0;
        AXUIElementRef app = AXUIElementCreateApplication(pid);
        AXUIElementSetMessagingTimeout(app, 1.0);
        AXError err = AXUIElementSetAttributeValue(app, kAXFrontmostAttribute, kCFBooleanTrue);
        CFRelease(app);
        return err == kAXErrorSuccess ? 1 : 0;
    }
}

static os_unfair_lock g_hd_app_cache_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableDictionary<NSString *, NSDictionary *> *g_hd_app_cache = nil;

static NSString *hd_normalize_app_query(NSString *rawQuery) {
    if (!rawQuery) return nil;
    NSMutableCharacterSet *trimSet =
        [[NSCharacterSet whitespaceAndNewlineCharacterSet] mutableCopy];
    [trimSet addCharactersInString:@"。！？，、：；.!?\"'《》「」『』“”‘’"];
    NSString *query = [rawQuery stringByTrimmingCharactersInSet:trimSet];
    if (query.length == 0 || query.length > 128) return nil;
    if ([query hasPrefix:@"-"] || [query containsString:@"/"] || [query containsString:@".."]) {
        return nil;
    }
    return query;
}

static double hd_app_bundle_mtime(NSFileManager *fm, NSString *fullPath) {
    double best = 0.0;
    NSDictionary *attrs = [fm attributesOfItemAtPath:fullPath error:nil];
    NSDate *mod = attrs[NSFileModificationDate];
    if (mod) best = mod.timeIntervalSince1970;
    NSString *infoPlist = [fullPath stringByAppendingPathComponent:@"Contents/Info.plist"];
    NSDictionary *pAttrs = [fm attributesOfItemAtPath:infoPlist error:nil];
    NSDate *pMod = pAttrs[NSFileModificationDate];
    if (pMod && pMod.timeIntervalSince1970 > best) {
        best = pMod.timeIntervalSince1970;
    }
    return best;
}

static NSDictionary *hd_cached_app_entry(NSFileManager *fm, NSString *fullPath) {
    double mtime = hd_app_bundle_mtime(fm, fullPath);
    os_unfair_lock_lock(&g_hd_app_cache_lock);
    if (!g_hd_app_cache) {
        g_hd_app_cache = [NSMutableDictionary dictionary];
    }
    NSDictionary *existing = g_hd_app_cache[fullPath];
    if (existing && [existing[@"mtime"] doubleValue] == mtime) {
        os_unfair_lock_unlock(&g_hd_app_cache_lock);
        return existing;
    }
    os_unfair_lock_unlock(&g_hd_app_cache_lock);

    NSString *item = [fullPath lastPathComponent];
    NSString *baseName = [item stringByDeletingPathExtension];
    NSString *dispName = [fm displayNameAtPath:fullPath];
    if ([dispName.lowercaseString hasSuffix:@".app"]) {
        dispName = [dispName stringByDeletingPathExtension];
    }
    NSBundle *bundle = [NSBundle bundleWithPath:fullPath];
    NSString *bundleId = bundle.bundleIdentifier ?: @"";
    NSString *cfDisplay = [bundle objectForInfoDictionaryKey:@"CFBundleDisplayName"];
    NSString *cfName = [bundle objectForInfoDictionaryKey:@"CFBundleName"];

    NSMutableOrderedSet<NSString *> *names = [NSMutableOrderedSet orderedSet];
    if (baseName.length > 0) [names addObject:baseName.lowercaseString];
    if (dispName.length > 0) [names addObject:dispName.lowercaseString];
    if ([cfDisplay isKindOfClass:[NSString class]] && cfDisplay.length > 0) {
        [names addObject:cfDisplay.lowercaseString];
    }
    if ([cfName isKindOfClass:[NSString class]] && cfName.length > 0) {
        [names addObject:cfName.lowercaseString];
    }
    if (bundleId.length > 0) {
        [names addObject:bundleId.lowercaseString];
    }

    // macOS 13+ stores localized system app names in InfoPlist.loctable,
    // and third-party apps also use *.lproj/InfoPlist.strings.
    NSString *resDir = [fullPath stringByAppendingPathComponent:@"Contents/Resources"];
    NSString *loctablePath = [resDir stringByAppendingPathComponent:@"InfoPlist.loctable"];
    if ([fm fileExistsAtPath:loctablePath]) {
        NSDictionary *lt = [NSDictionary dictionaryWithContentsOfFile:loctablePath];
        if ([lt isKindOfClass:[NSDictionary class]]) {
            for (NSString *lang in @[@"zh_CN", @"zh-Hans", @"zh_TW", @"zh-Hant", @"zh_HK", @"en"]) {
                NSDictionary *ld = lt[lang];
                if (![ld isKindOfClass:[NSDictionary class]]) continue;
                for (NSString *k in @[@"CFBundleDisplayName", @"CFBundleName"]) {
                    NSString *v = ld[k];
                    if ([v isKindOfClass:[NSString class]] && v.length > 0) {
                        [names addObject:v.lowercaseString];
                    }
                }
            }
        }
    }
    for (NSString *lproj in @[
             @"zh_CN.lproj", @"zh-Hans.lproj", @"zh_TW.lproj", @"zh-Hant.lproj", @"en.lproj"]) {
        NSString *sp = [[resDir stringByAppendingPathComponent:lproj]
            stringByAppendingPathComponent:@"InfoPlist.strings"];
        if ([fm fileExistsAtPath:sp]) {
            NSDictionary *sd = [NSDictionary dictionaryWithContentsOfFile:sp];
            if ([sd isKindOfClass:[NSDictionary class]]) {
                for (NSString *k in @[@"CFBundleDisplayName", @"CFBundleName"]) {
                    NSString *v = sd[k];
                    if ([v isKindOfClass:[NSString class]] && v.length > 0) {
                        [names addObject:v.lowercaseString];
                    }
                }
            }
        }
    }

    NSString *preferredName = dispName.length > 0 ? dispName : baseName;
    NSDictionary *entry = @{
        @"mtime": @(mtime),
        @"path": fullPath,
        @"bundle_id": bundleId,
        @"name": preferredName ?: @"",
        @"names": [names array],
    };
    os_unfair_lock_lock(&g_hd_app_cache_lock);
    g_hd_app_cache[fullPath] = entry;
    os_unfair_lock_unlock(&g_hd_app_cache_lock);
    return entry;
}

static pid_t hd_running_pid_for_app(NSString *bundleId, NSString *appPath) {
    NSWorkspace *ws = [NSWorkspace sharedWorkspace];
    if (bundleId.length > 0) {
        NSArray<NSRunningApplication *> *matches =
            [NSRunningApplication runningApplicationsWithBundleIdentifier:bundleId];
        for (NSRunningApplication *app in matches) {
            if (!app.terminated) return app.processIdentifier;
        }
    }
    if (appPath.length > 0) {
        for (NSRunningApplication *app in ws.runningApplications) {
            if (!app.terminated && app.bundleURL &&
                [app.bundleURL.path isEqualToString:appPath]) {
                return app.processIdentifier;
            }
        }
    }
    return 0;
}

static NSDictionary *hd_resolve_app_info(NSString *rawQuery) {
    NSString *query = hd_normalize_app_query(rawQuery);
    if (!query) return nil;
    NSString *qLow = query.lowercaseString;
    NSWorkspace *ws = [NSWorkspace sharedWorkspace];
    NSFileManager *fm = [NSFileManager defaultManager];

    // 1. Check already-running applications by exact bundle ID or localized name first.
    for (NSRunningApplication *app in ws.runningApplications) {
        if (app.terminated) continue;
        NSString *bid = app.bundleIdentifier ?: @"";
        NSString *loc = app.localizedName ?: @"";
        if ((bid.length > 0 && [bid.lowercaseString isEqualToString:qLow]) ||
            (loc.length > 0 && [loc.lowercaseString isEqualToString:qLow])) {
            NSString *path = app.bundleURL ? app.bundleURL.path : @"";
            return @{
                @"path": path ?: @"",
                @"bundle_id": bid,
                @"name": loc.length > 0 ? loc : bid,
                @"running_pid": @(app.processIdentifier),
            };
        }
    }

    // 2. Direct bundle identifier lookup via LaunchServices if query looks like a bundle ID.
    if ([query containsString:@"."]) {
        NSURL *url = [ws URLForApplicationWithBundleIdentifier:query];
        if (url && url.path.length > 0) {
            NSDictionary *entry = hd_cached_app_entry(fm, url.path);
            NSString *bid = [entry[@"bundle_id"] length] > 0 ? entry[@"bundle_id"] : query;
            pid_t rpid = hd_running_pid_for_app(bid, url.path);
            return @{
                @"path": url.path,
                @"bundle_id": bid,
                @"name": entry[@"name"] ?: query,
                @"running_pid": @(rpid),
            };
        }
    }

    // 3. Scan standard macOS application directories using the (path, mtime) localization cache.
    NSArray<NSString *> *dirs = @[
        @"/Applications",
        @"/System/Applications",
        @"/System/Applications/Utilities",
        [NSHomeDirectory() stringByAppendingPathComponent:@"Applications"],
    ];
    NSDictionary *partialMatch = nil;
    for (NSString *dir in dirs) {
        NSArray<NSString *> *items = [fm contentsOfDirectoryAtPath:dir error:nil];
        if (!items) continue;
        for (NSString *item in items) {
            if (![item.lowercaseString hasSuffix:@".app"]) continue;
            NSString *fullPath = [dir stringByAppendingPathComponent:item];
            NSDictionary *entry = hd_cached_app_entry(fm, fullPath);
            NSArray<NSString *> *names = entry[@"names"];
            for (NSString *cand in names) {
                if ([cand isEqualToString:qLow]) {
                    pid_t rpid = hd_running_pid_for_app(entry[@"bundle_id"], fullPath);
                    return @{
                        @"path": fullPath,
                        @"bundle_id": entry[@"bundle_id"] ?: @"",
                        @"name": entry[@"name"] ?: item,
                        @"running_pid": @(rpid),
                    };
                }
                if (!partialMatch && query.length >= 2 && [cand containsString:qLow]) {
                    partialMatch = entry;
                }
            }
        }
    }
    if (partialMatch) {
        pid_t rpid = hd_running_pid_for_app(partialMatch[@"bundle_id"], partialMatch[@"path"]);
        return @{
            @"path": partialMatch[@"path"] ?: @"",
            @"bundle_id": partialMatch[@"bundle_id"] ?: @"",
            @"name": partialMatch[@"name"] ?: @"",
            @"running_pid": @(rpid),
        };
    }
    return nil;
}

// The only information read from Dock is the location of a matching application tile.
// Never perform an AX action, search window contents or expand a private browser task.
static id hd_launcher_attr(AXUIElementRef e, CFStringRef name) {
    CFTypeRef obj = NULL;
    if (AXUIElementCopyAttributeValue(e, name, &obj) != kAXErrorSuccess) return nil;
    return CFBridgingRelease(obj);
}
static BOOL hd_tile_matches(AXUIElementRef el, NSString *path) {
    id url = hd_launcher_attr(el, kAXURLAttribute);
    if (![url isKindOfClass:[NSURL class]] || ![(NSURL *)url isFileURL]) return NO;
    return [[[(NSURL *)url path] stringByResolvingSymlinksInPath] isEqualToString:path];
}
// A hidden tile is only a hint about where to move the pointer. Do not use
// it as a click target. Ignore ambiguous display edges and hot corners.
static BOOL hd_hidden_dock_edge(CGRect tile, double *x, double *y) {
    CGDirectDisplayID displays[32];
    uint32_t count = 0;
    if (CGGetActiveDisplayList(32, displays, &count) != kCGErrorSuccess) return NO;
    const CGPoint mid = CGPointMake(CGRectGetMidX(tile), CGRectGetMidY(tile));
    if (!isfinite(mid.x) || !isfinite(mid.y)) return NO;
    CGPoint edge = CGPointZero;
    BOOL found = NO;
    for (uint32_t i = 0; i < count; ++i) {
        CGRect screen = CGDisplayBounds(displays[i]);
        if (CGRectContainsPoint(screen, mid)) return NO;
        CGFloat left = CGRectGetMinX(screen), right = CGRectGetMaxX(screen);
        CGFloat top = CGRectGetMinY(screen), bottom = CGRectGetMaxY(screen);
        CGPoint point;
        if (mid.x > left + 32 && mid.x < right - 32 &&
            CGRectGetMinY(tile) >= bottom && CGRectGetMinY(tile) <= bottom + 16) {
            point = CGPointMake(mid.x, bottom - 1);
        } else if (mid.y > top + 32 && mid.y < bottom - 32 &&
                   CGRectGetMaxX(tile) <= left && CGRectGetMaxX(tile) >= left - 16) {
            point = CGPointMake(left, mid.y);
        } else if (mid.y > top + 32 && mid.y < bottom - 32 &&
                   CGRectGetMinX(tile) >= right && CGRectGetMinX(tile) <= right + 16) {
            point = CGPointMake(right - 1, mid.y);
        } else {
            continue;
        }
        if (found) return NO;
        edge = point;
        found = YES;
    }
    if (found) { *x = edge.x; *y = edge.y; }
    return found;
}
int hd_dock_point(const char *wanted, double *x, double *y) {
    @autoreleasepool {
        if (!wanted || !x || !y || atomic_load(&g_private_web_pid) || !AXIsProcessTrusted() || IsSecureEventInputEnabled()) return 0;
        NSString *path = [[NSString stringWithUTF8String:wanted] stringByResolvingSymlinksInPath];
        if (![[path pathExtension].lowercaseString isEqualToString:@"app"]) return 0;
        NSRunningApplication *dock = [NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.dock"].firstObject;
        if (!dock || ![dock.bundleURL.path hasPrefix:@"/System/Library/"]) return 0;
        AXUIElementRef root = AXUIElementCreateApplication(dock.processIdentifier);
        AXUIElementSetMessagingTimeout(root, 0.25);
        NSArray *lists = hd_launcher_attr(root, kAXChildrenAttribute);
        CFRelease(root);
        if (![lists isKindOfClass:NSArray.class]) return 0;
        for (id list in lists) {
            NSArray *children = hd_launcher_attr((__bridge AXUIElementRef)list, kAXChildrenAttribute);
            if (![children isKindOfClass:NSArray.class]) continue;
            for (id obj in children) {
                AXUIElementRef el = (__bridge AXUIElementRef)obj;
                CGRect r = CGRectZero;
                if (!hd_tile_matches(el,path) || !hd_ax_copy_rect(el,&r) || CGRectIsEmpty(r)) continue;
                if (hd_hidden_dock_edge(r, x, y)) return 2; // hover only
                *x=CGRectGetMidX(r); *y=CGRectGetMidY(r);
                AXUIElementRef sys=AXUIElementCreateSystemWide(), hit=NULL;
                AXUIElementSetMessagingTimeout(sys,0.2);
                AXUIElementCopyElementAtPosition(sys,(float)*x,(float)*y,&hit);
                CFRelease(sys);
                pid_t pid=0;
                if (hit) AXUIElementGetPid(hit,&pid);
                BOOL ok = hit && pid == dock.processIdentifier && hd_tile_matches(hit,path);
                if (hit) CFRelease(hit);
                if (ok) return 1;
            }
        }
        return 0;
    }
}

// Resolve only an existing task window. The Dock is a system mouse target,
// not permission to open a replacement process or to select another document.
int hd_resume_dock_point(int pid, uint32_t wid, const char *bundle, double *x, double *y) {
    @autoreleasepool {
        if (pid<=0 || !wid || !bundle || !*bundle || atomic_load(&g_private_web_pid) ||
            !hd_private_input_clear() || !hd_manual_controls_released()) return 0;
        NSRunningApplication *app=[NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        NSString *identity=[NSString stringWithUTF8String:bundle];
        if (!app || app.terminated || ![app.bundleIdentifier isEqual:identity]) return -1;
        if ([NSRunningApplication runningApplicationsWithBundleIdentifier:identity].count!=1) return 0;
        NSArray *list=CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow,wid));
        NSDictionary *window=list.firstObject;
        if (!window || [window[(id)kCGWindowOwnerPID] intValue]!=pid ||
            [window[(id)kCGWindowNumber] unsignedIntValue]!=wid) return -1;
        if (![window[(id)kCGWindowIsOnscreen] boolValue] || app.hidden ||
            [hd_find_window_for_pid(pid)[(id)kCGWindowNumber] unsignedIntValue]!=wid ||
            hd_live_frontmost_pid()==pid) return 0;
        NSString *path=app.bundleURL.path;
        return path.length ? hd_dock_point(path.fileSystemRepresentation,x,y) : 0;
    }
}

// Check only the system Spotlight field. Never return its contents to the planner.
int hd_spotlight_matches(const char *expected) {
    @autoreleasepool {
        if (!expected || !AXIsProcessTrusted() || atomic_load(&g_private_web_pid) || IsSecureEventInputEnabled()) return 0;
        AXUIElementRef sys=AXUIElementCreateSystemWide();
        AXUIElementSetMessagingTimeout(sys,0.2);
        id focused=hd_launcher_attr(sys,kAXFocusedUIElementAttribute);
        CFRelease(sys);
        if (!focused) return 0;
        AXUIElementRef field=(__bridge AXUIElementRef)focused;
        pid_t pid=0;
        AXUIElementGetPid(field,&pid);
        NSRunningApplication *app=[NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (![app.bundleIdentifier isEqualToString:@"com.apple.Spotlight"] ||
            ![app.bundleURL.path hasPrefix:@"/System/Library/"] ||
            ![hd_ax_copy_string(field,kAXRoleAttribute) isEqualToString:@"AXTextField"] ||
            [hd_ax_copy_string(field,kAXSubroleAttribute) isEqualToString:@"AXSecureTextField"]) return 0;
        return [hd_ax_copy_string(field,kAXValueAttribute) isEqualToString:[NSString stringWithUTF8String:expected]] ? 1 : 0;
    }
}

char *hd_find_app_by_name(const char *queryCStr) {
    @autoreleasepool {
        if (!queryCStr || queryCStr[0] == '\0') {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_app_query"});
        }
        NSString *raw = [NSString stringWithUTF8String:queryCStr];
        if (!hd_normalize_app_query(raw)) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_app_query"});
        }
        NSDictionary *info = hd_resolve_app_info(raw);
        if (!info) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"app_not_found"});
        }
        return hd_dup_json(@{
            @"ok": @YES,
            @"path": info[@"path"] ?: @"",
            @"bundle_id": info[@"bundle_id"] ?: @"",
            @"name": info[@"name"] ?: @"",
            @"running_pid": info[@"running_pid"] ?: @0,
        });
    }
}

char *hd_open_app_by_name(const char *queryCStr) {
    @autoreleasepool {
        if (!queryCStr || queryCStr[0] == '\0') {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_app_query"});
        }
        NSString *raw = [NSString stringWithUTF8String:queryCStr];
        if (!hd_normalize_app_query(raw)) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_app_query"});
        }
        NSDictionary *info = hd_resolve_app_info(raw);
        if (!info) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"app_not_found"});
        }
        NSString *appPath = info[@"path"] ?: @"";
        NSString *bundleId = info[@"bundle_id"] ?: @"";
        NSWorkspace *ws = [NSWorkspace sharedWorkspace];
        NSURL *appURL = appPath.length > 0 ? [NSURL fileURLWithPath:appPath] : nil;
        if (!appURL && bundleId.length > 0) {
            appURL = [ws URLForApplicationWithBundleIdentifier:bundleId];
        }
        NSRunningApplication *running = nil;
        pid_t runningPid = [info[@"running_pid"] intValue];
        if (runningPid > 0) {
            running = [NSRunningApplication runningApplicationWithProcessIdentifier:runningPid];
            if (running.terminated) running = nil;
        }
        if (appURL) {
            // Modern async launch/activate (macOS 10.15+); never deprecated launchApplication:, never blocks main thread.
            NSWorkspaceOpenConfiguration *cfg = [NSWorkspaceOpenConfiguration configuration];
            cfg.activates = YES;
            __block NSError *launchErr = nil;
            __block NSRunningApplication *launched = nil;
            __block _Atomic bool finished = false;
            dispatch_semaphore_t sem = [NSThread isMainThread] ? nil : dispatch_semaphore_create(0);
            [ws openApplicationAtURL:appURL
                       configuration:cfg
                   completionHandler:^(NSRunningApplication *app, NSError *error) {
                       launched = app;
                       launchErr = error;
                       atomic_store(&finished, true);
                       if (sem) dispatch_semaphore_signal(sem);
                   }];
            if ([NSThread isMainThread]) {
                NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:5.0];
                while (!atomic_load(&finished) && [deadline timeIntervalSinceNow] > 0) {
                    [[NSRunLoop currentRunLoop]
                        runMode:NSDefaultRunLoopMode
                     beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.02]];
                }
            } else {
                dispatch_semaphore_wait(
                    sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC)));
            }
            if (launchErr || !launched) {
                return hd_dup_json(@{
                    @"ok": @NO,
                    @"error": launchErr ? launchErr.localizedDescription : @"app_launch_timeout",
                });
            }
            running = launched;
        } else if (running) {
            hd_bring_to_front(running.processIdentifier);
        } else {
            return hd_dup_json(@{@"ok": @NO, @"error": @"app_not_found"});
        }

        pid_t targetPid = running.processIdentifier;
        for (int i = 0; i < 60; i++) {
            pid_t frontPid = hd_live_frontmost_pid();
            BOOL isFront = (frontPid == targetPid);
            if (!isFront && (i == 4 || i == 12 || i == 24)) {
                hd_bring_to_front(targetPid);
            }
            NSDictionary *w = hd_find_window_for_pid(targetPid);
            if (w && isFront) {
                uint32_t wid = [w[(id)kCGWindowNumber] unsignedIntValue];
                CGRect bounds = CGRectZero;
                CGRectMakeWithDictionaryRepresentation(
                    (__bridge CFDictionaryRef)w[(id)kCGWindowBounds], &bounds);
                return hd_dup_json(@{
                    @"ok": @YES,
                    @"pid": @(targetPid),
                    @"window_id": @(wid),
                    @"bundle_id": running.bundleIdentifier ?: bundleId,
                    @"name": running.localizedName ?: (info[@"name"] ?: @""),
                    @"frontmost": @YES,
                    @"bounds": @{
                        @"x": @(bounds.origin.x),
                        @"y": @(bounds.origin.y),
                        @"width": @(bounds.size.width),
                        @"height": @(bounds.size.height),
                    },
                });
            }
            if ([NSThread isMainThread]) {
                [[NSRunLoop currentRunLoop]
                    runMode:NSDefaultRunLoopMode
                 beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
            } else {
                [NSThread sleepForTimeInterval:0.05];
            }
        }
        return hd_dup_json(@{
            @"ok": @NO,
            @"error": @"app_frontmost_wait_timeout",
            @"pid": @(targetPid),
            @"bundle_id": running.bundleIdentifier ?: bundleId,
        });
    }
}

char *hd_window_state(int pid) {
    @autoreleasepool {
        if (!AXIsProcessTrusted()) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"ax_not_trusted"});
        }
        AXUIElementRef win = NULL;
        if (!hd_copy_target_window(pid, &win)) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"no_focused_window"});
        }
        AXUIElementSetMessagingTimeout(win, 0.5);
        NSMutableDictionary *out = [@{@"ok": @YES} mutableCopy];
        NSString *title = hd_ax_copy_string(win, kAXTitleAttribute);
        if (title) out[@"title"] = title;
        NSString *subrole = hd_ax_copy_string(win, kAXSubroleAttribute);
        BOOL dialog = [subrole isEqualToString:@"AXDialog"] || [subrole isEqualToString:@"AXSystemDialog"];

        CFTypeRef modalRef = NULL;
        if (AXUIElementCopyAttributeValue(win, kAXModalAttribute, &modalRef) == kAXErrorSuccess && modalRef) {
            dialog = dialog || (CFGetTypeID(modalRef) == CFBooleanGetTypeID() && CFBooleanGetValue(modalRef));
        }
        if (modalRef) CFRelease(modalRef);

        CFTypeRef kids = NULL;
        if (AXUIElementCopyAttributeValue(win, kAXChildrenAttribute, &kids) == kAXErrorSuccess && kids) {
            if (CFGetTypeID(kids) == CFArrayGetTypeID()) {
                for (id kid in (__bridge NSArray *)kids) {
                    NSString *role = hd_ax_copy_string((__bridge AXUIElementRef)kid, kAXRoleAttribute);
                    if ([role isEqualToString:@"AXSheet"]) dialog = YES;
                }
            }
        }
        if (kids) CFRelease(kids);

        CFTypeRef closeRef = NULL;
        if (AXUIElementCopyAttributeValue(win, kAXCloseButtonAttribute, &closeRef) == kAXErrorSuccess && closeRef) {
            CFTypeRef editedRef = NULL;
            if (AXUIElementCopyAttributeValue((AXUIElementRef)closeRef, kAXEditedAttribute, &editedRef) ==
                    kAXErrorSuccess &&
                editedRef && CFGetTypeID(editedRef) == CFBooleanGetTypeID()) {
                out[@"edited"] = @((BOOL)CFBooleanGetValue(editedRef));
            }
            if (editedRef) CFRelease(editedRef);
        }
        if (closeRef) CFRelease(closeRef);
        out[@"dialog"] = @(dialog);
        CFRelease(win);
        return hd_dup_json(out);
    }
}

static char *hd_mask_refused(int pid, NSString *reason) {
    return hd_dup_json(@{@"ok": @NO, @"state": @"unverifiable", @"reason": reason,
                         @"pid": @(pid), @"rects": @[]});
}

static char *hd_scan_issue(int pid, NSString *reason, NSString *stage,
                           AXError code, NSUInteger visited, NSUInteger depth) {
    return hd_dup_json(@{@"ok":@NO, @"state":@"unverifiable", @"reason":reason,
                         @"pid":@(pid), @"rects":@[], @"stage":stage, @"code":@(code),
                         @"visited":@(visited), @"depth":@(depth)});
}

static AXError hd_mask_attribute_error(id value) {
    if (value == [NSNull null]) return kAXErrorNoValue;
    if (CFGetTypeID((__bridge CFTypeRef)value) != AXValueGetTypeID()) return kAXErrorSuccess;
    AXError err = kAXErrorFailure;
    if (!AXValueGetValue((__bridge AXValueRef)value, kAXValueTypeAXError, &err)) return kAXErrorFailure;
    return err;
}

char *hd_ax_secure_field_mask(int pid, uint32_t budgetMs) {
    @autoreleasepool {
        if (!AXIsProcessTrusted()) return hd_mask_refused(pid, @"missing_ax");
        AXUIElementRef winEl = NULL;
        if (!hd_copy_target_window(pid, &winEl)) return hd_mask_refused(pid, @"no_target_window");

        id root = CFBridgingRelease(winEl);
        NSMutableArray *rects = [NSMutableArray array];
        NSUInteger visited = 0, coveredGroups = 0;
        const uint64_t deadline = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) +
            (uint64_t)MIN(budgetMs, 2400u) * NSEC_PER_MSEC;
        NSArray *attrs = @[(__bridge id)kAXRoleAttribute, (__bridge id)kAXSubroleAttribute,
                           (__bridge id)kAXChildrenAttribute];
        // Keep just the pending child enumerators on this path. No partial tree can certify a frame.
        NSMutableArray<NSEnumerator *> *branches = [NSMutableArray arrayWithObject:@[root].objectEnumerator];
        NSMutableOrderedSet *parents = [NSMutableOrderedSet orderedSet];
        while (branches.count) {
            @autoreleasepool {
                uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                if (now >= deadline) return hd_scan_issue(pid, @"ax_timeout", @"deadline", kAXErrorCannotComplete, visited, parents.count);
                id node = [branches.lastObject nextObject];
                if (!node) {
                    [branches removeLastObject];
                    if (parents.count) [parents removeObjectAtIndex:parents.count - 1];
                    continue;
                }
                if (CFGetTypeID((__bridge CFTypeRef)node) != AXUIElementGetTypeID() ||
                    [parents containsObject:node]) return hd_scan_issue(pid, @"ax_scan_failed", @"node", kAXErrorInvalidUIElement, visited, parents.count);
                AXUIElementRef el = (__bridge AXUIElementRef)node;
                AXUIElementSetMessagingTimeout(el, MIN(0.30, (double)(deadline - now) / NSEC_PER_SEC));
                CFArrayRef raw = NULL;
                AXError status = AXUIElementCopyMultipleAttributeValues(el, (__bridge CFArrayRef)attrs, 0, &raw);
                NSArray *values = CFBridgingRelease(raw);
                if (status != kAXErrorSuccess || values.count != attrs.count) {
                    NSString *reason = status == kAXErrorInvalidUIElement ? @"ax_tree_changed" :
                        status == kAXErrorCannotComplete ? @"ax_timeout" : @"ax_scan_failed";
                    return hd_scan_issue(pid, reason, @"batch", status, visited, parents.count);
                }
                BOOL coverGroup = NO;
                for (NSUInteger i = 0; i < values.count; i++) {
                    AXError err = hd_mask_attribute_error(values[i]);
                    if (err == kAXErrorSuccess ||
                        (i != 0 && (err == kAXErrorAttributeUnsupported || err == kAXErrorNoValue))) continue;
                    // Some AX groups advertise a subrole but return kAXErrorFailure even on a
                    // direct read. Cover the entire group and still verify every descendant.
                    if (i == 1 && err == kAXErrorFailure && [values[0] isEqual:@"AXGroup"] &&
                        AXValueGetType((__bridge AXValueRef)values[i]) == kAXValueTypeAXError &&
                        [values[2] isKindOfClass:NSArray.class]) {
                        coverGroup = YES;
                        continue;
                    }
                    NSString *reason = err == kAXErrorInvalidUIElement ? @"ax_tree_changed" :
                        err == kAXErrorCannotComplete ? @"ax_timeout" : @"ax_scan_failed";
                    return hd_scan_issue(pid, reason, i == 0 ? @"role" : i == 1 ? @"subrole" : @"children",
                                         err, visited, parents.count);
                }
                NSString *role = values[0];
                NSString *subrole = hd_mask_attribute_error(values[1]) == kAXErrorSuccess ? values[1] : nil;
                NSArray *children = hd_mask_attribute_error(values[2]) == kAXErrorSuccess ? values[2] : nil;
                if (![role isKindOfClass:NSString.class] || !role.length ||
                    (subrole && ![subrole isKindOfClass:NSString.class]) ||
                    (children && ![children isKindOfClass:NSArray.class]))
                    return hd_scan_issue(pid, @"ax_scan_failed", @"shape", kAXErrorIllegalArgument, visited, parents.count);
                if (coverGroup || [role isEqualToString:@"AXSecureTextField"] ||
                    [subrole isEqualToString:@"AXSecureTextField"]) {
                    CGRect r = CGRectZero;
                    if (hd_ax_copy_rect(el, &r) && isfinite(r.origin.x) && isfinite(r.origin.y) &&
                        isfinite(r.size.width) && isfinite(r.size.height)) {
                        if (coverGroup) coveredGroups++;
                        [rects addObject:@{
                            @"x": @(r.origin.x),
                            @"y": @(r.origin.y),
                            @"width": @(r.size.width),
                            @"height": @(r.size.height),
                        }];
                    } else {
                        return hd_scan_issue(pid, @"secure_field_rect_missing", @"bounds", kAXErrorFailure, visited, parents.count);
                    }
                }
                visited++;
                if (children.count) {
                    [parents addObject:node];
                    [branches addObject:children.objectEnumerator];
                }
            }
        }
        AXUIElementRef current = NULL;
        if (!hd_copy_target_window(pid, &current)) return hd_mask_refused(pid, @"no_target_window");
        BOOL same = CFEqual((__bridge CFTypeRef)root, current);
        CFRelease(current);
        if (!same) return hd_mask_refused(pid, @"ax_tree_changed");
        if (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) >= deadline) return hd_mask_refused(pid, @"ax_timeout");
        return hd_dup_json(@{
            @"ok": @YES,
            @"state": rects.count > 0 ? @"masked" : @"verified_clear",
            @"visited": @(visited),
            @"covered_groups": @(coveredGroups),
            @"stage": coveredGroups ? @"subrole" : @"complete",
            @"code": @(coveredGroups ? kAXErrorFailure : kAXErrorSuccess),
            @"pid": @(pid),
            @"rects": rects,
        });
    }
}

static CGImageRef hd_paint_masks_and_copy(
    CGImageRef src,
    CGRect windowFrameLogical,
    NSArray<NSDictionary *> *maskRectsLogical
) {
    size_t w = CGImageGetWidth(src);
    size_t h = CGImageGetHeight(src);
    if (w == 0 || h == 0 || windowFrameLogical.size.width <= 0.0 ||
        windowFrameLogical.size.height <= 0.0) {
        return NULL;
    }
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(
        NULL, w, h, 8, w * 4, cs,
        kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(cs);
    if (!ctx) return NULL;

    CGContextDrawImage(ctx, CGRectMake(0, 0, (CGFloat)w, (CGFloat)h), src);
    CGFloat sx = (CGFloat)w / windowFrameLogical.size.width;
    CGFloat sy = (CGFloat)h / windowFrameLogical.size.height;
    CGContextSetRGBFillColor(ctx, 0.0, 0.0, 0.0, 1.0);
    for (NSDictionary *mr in maskRectsLogical) {
        CGFloat rx = [mr[@"x"] doubleValue];
        CGFloat ry = [mr[@"y"] doubleValue];
        CGFloat rw = [mr[@"width"] doubleValue];
        CGFloat rh = [mr[@"height"] doubleValue];
        CGFloat lx = (rx - windowFrameLogical.origin.x) * sx - 2.0;
        CGFloat lyTop = (ry - windowFrameLogical.origin.y) * sy - 2.0;
        CGFloat lw = rw * sx + 4.0;
        CGFloat lh = rh * sy + 4.0;
        CGFloat cgY = (CGFloat)h - (lyTop + lh);
        CGContextFillRect(ctx, CGRectMake(lx, cgY, lw, lh));
    }
    CGImageRef masked = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return masked;
}

static CGImageRef hd_downscale_image(CGImageRef src, uint32_t maxDim) {
    size_t w = CGImageGetWidth(src);
    size_t h = CGImageGetHeight(src);
    if (maxDim == 0 || (w <= maxDim && h <= maxDim)) {
        CGImageRetain(src);
        return src;
    }
    double scale = (double)maxDim / (double)(w > h ? w : h);
    size_t nw = (size_t)MAX(1.0, round((double)w * scale));
    size_t nh = (size_t)MAX(1.0, round((double)h * scale));
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(
        NULL, nw, nh, 8, nw * 4, cs,
        kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(cs);
    if (!ctx) return NULL;
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, (CGFloat)nw, (CGFloat)nh), src);
    CGImageRef scaled = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return scaled;
}

// Use only the JPEG already masked and recorded for this turn. This function
// cannot capture a window, look up UI attributes or generate input.
char *hd_click_detail(const char *base64, int x, int y) {
    @autoreleasepool {
        if (!base64 || x < 0 || y < 0) return NULL;
        NSData *bytes = [[NSData alloc] initWithBase64EncodedString:[NSString stringWithUTF8String:base64] options:0];
        if (!bytes.length) return NULL;
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)bytes, NULL);
        if (!source) return NULL;
        CGImageRef frame = CGImageSourceCreateImageAtIndex(source, 0, NULL);
        CFRelease(source);
        if (!frame) return NULL;
        CGFloat w = CGImageGetWidth(frame), h = CGImageGetHeight(frame);
        if (x >= w || y >= h) { CGImageRelease(frame); return NULL; }
        CGRect region = CGRectIntersection(CGRectMake(0,0,w,h), CGRectMake(x-52,y-32,104,64));
        CGImageRef part = CGImageCreateWithImageInRect(frame, region);
        CGImageRelease(frame);
        if (!part) return NULL;
        size_t width = CGImageGetWidth(part)*4, height = CGImageGetHeight(part)*4;
        CGColorSpaceRef rgb = CGColorSpaceCreateDeviceRGB();
        CGContextRef ctx = CGBitmapContextCreate(NULL,width,height,8,width*4,rgb,
            kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
        CGColorSpaceRelease(rgb);
        if (!ctx) { CGImageRelease(part); return NULL; }
        CGContextSetInterpolationQuality(ctx, kCGInterpolationNone);
        CGContextDrawImage(ctx, CGRectMake(0,0,width,height),part);
        CGImageRelease(part);
        CGImageRef enlarged = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        if (!enlarged) return NULL;
        NSMutableData *png = [NSMutableData data];
        CGImageDestinationRef dest = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)png,
            (__bridge CFStringRef)UTTypePNG.identifier,1,NULL);
        if (!dest) { CGImageRelease(enlarged); return NULL; }
        CGImageDestinationAddImage(dest,enlarged,NULL);
        BOOL ok = CGImageDestinationFinalize(dest);
        CFRelease(dest);
        CGImageRelease(enlarged);
        return ok ? hd_dup_json(@{@"png":[png base64EncodedStringWithOptions:0]}) : NULL;
    }
}

static NSArray<NSDictionary *> *hd_parse_mask_array(const char *jsonCStr) {
    if (!jsonCStr || jsonCStr[0] == '\0') return @[];
    NSData *data = [[NSString stringWithUTF8String:jsonCStr] dataUsingEncoding:NSUTF8StringEncoding];
    if (!data) return nil;
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return [parsed isKindOfClass:[NSArray class]] ? (NSArray<NSDictionary *> *)parsed : nil;
}

extern CGImageRef hd_copy_bound_image(uint32_t window, CGRect rect, int *state);
static CGImageRef hd_capture_masked_window_image(
    uint32_t windowId,
    NSArray<NSDictionary *> *masks,
    CGRect *outWinFrame,
    double *outScale,
    NSString **outError
) {
    if (!CGPreflightScreenCaptureAccess()) {
        if (outError) *outError = @"missing_screen_capture_access";
        return NULL;
    }
    if (@available(macOS 14.0, *)) {
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        __block SCShareableContent *content = nil;
        __block NSError *contentErr = nil;
        [SCShareableContent getShareableContentExcludingDesktopWindows:YES
                                                  onScreenWindowsOnly:YES
                                                    completionHandler:^(SCShareableContent *sc, NSError *err) {
                                                        content = sc;
                                                        contentErr = err;
                                                        dispatch_semaphore_signal(sem);
                                                    }];
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC)));
        if (contentErr || !content) {
            if (outError) *outError = contentErr ? contentErr.localizedDescription : @"sck_content_timeout";
            return NULL;
        }
        SCWindow *target = nil;
        for (SCWindow *w in content.windows) {
            if (w.windowID == windowId) {
                target = w;
                break;
            }
        }
        if (!target) {
            if (outError) *outError = @"sck_window_not_found";
            return NULL;
        }
        CGRect frame = target.frame;
        double scale = hd_backing_scale_for_rect(frame);
        SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
        SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
        cfg.width = (size_t)MAX(1.0, round(frame.size.width * scale));
        cfg.height = (size_t)MAX(1.0, round(frame.size.height * scale));
        cfg.showsCursor = NO;
        cfg.capturesAudio = NO;

        int streamState = 0;
        __block CGImageRef rawImg = hd_copy_bound_image(windowId, frame, &streamState);
        if (streamState < 0) {
            if (outError) *outError = @"stream_revoked_or_window_resized";
            return NULL;
        }
        atomic_store(&g_hd_capture_active, true);
        __block NSError *capErr = nil;
        // Static windows may have only idle callbacks. Request fresh pixels for this same window.
        if (!rawImg) {
        [SCScreenshotManager captureImageWithFilter:filter
                                      configuration:cfg
                                  completionHandler:^(CGImageRef image, NSError *error) {
                                      if (image) rawImg = CGImageRetain(image);
                                      capErr = error;
                                      dispatch_semaphore_signal(sem);
                                  }];
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC)));
        }
        atomic_store(&g_hd_capture_active, false);
        if (capErr || !rawImg) {
            if (rawImg) CGImageRelease(rawImg);
            if (outError) *outError = capErr ? capErr.localizedDescription : @"sck_single_frame_timeout";
            return NULL;
        }
        CGImageRef masked = hd_paint_masks_and_copy(rawImg, frame, masks);
        // Security invariant: release unmasked CGImage immediately before encoding or OCR.
        CGImageRelease(rawImg);
        if (!masked) {
            if (outError) *outError = @"mask_paint_failed";
            return NULL;
        }
        if (outWinFrame) *outWinFrame = frame;
        if (outScale) *outScale = scale;
        return masked;
    } else {
        if (outError) *outError = @"sck_single_frame_requires_macos_14";
        return NULL;
    }
}

int64_t hd_content_crop_rows(double windowHeight, double contentTop, uint32_t imageHeight) {
    if (!(windowHeight > 0) || !(contentTop >= 0) || contentTop >= windowHeight) return -1;
    double rows = ceil(contentTop * (double)imageHeight / windowHeight);
    return rows < (double)imageHeight ? (int64_t)rows : -1;
}

char *hd_sck_capture_safe_frame(
    uint32_t windowId,
    uint32_t maxDim,
    float quality,
    double contentTop,
    const char *maskRectsJson,
    int includeImage,
    int includeOcr,
    int fastOcr
) {
    @autoreleasepool {
        NSArray<NSDictionary *> *masks = hd_parse_mask_array(maskRectsJson);
        if (!masks) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_mask_json"});
        }
        CGRect winFrame = CGRectZero;
        double scale = 1.0;
        NSString *err = nil;
        CGImageRef masked = hd_capture_masked_window_image(windowId, masks, &winFrame, &scale, &err);
        if (!masked) {
            return hd_dup_json(@{@"ok": @NO, @"error": err ?: @"sck_capture_failed"});
        }
        if (contentTop > 0) {
            // Security invariant: the title bar is cut off before encoding or text recognition, and the reported bounds shrink with it so clicks cannot land there.
            size_t fullW = CGImageGetWidth(masked), fullH = CGImageGetHeight(masked);
            int64_t cut = hd_content_crop_rows(winFrame.size.height, contentTop, (uint32_t)fullH);
            CGImageRef body = NULL;
            if (cut >= 0) {
                body = CGImageCreateWithImageInRect(
                    masked, CGRectMake(0, (CGFloat)cut, (CGFloat)fullW, (CGFloat)(fullH - (size_t)cut)));
            }
            CGImageRelease(masked);
            if (!body) {
                return hd_dup_json(@{@"ok": @NO, @"error": @"content_area_invalid"});
            }
            masked = body;
            winFrame.origin.y += contentTop;
            winFrame.size.height -= contentTop;
        }

        size_t imgW = CGImageGetWidth(masked);
        size_t imgH = CGImageGetHeight(masked);
        NSString *jpegB64 = nil;
        if (includeImage) {
            CGImageRef scaled = hd_downscale_image(masked, maxDim);
            if (!scaled) {
                CGImageRelease(masked);
                return hd_dup_json(@{@"ok": @NO, @"error": @"downscale_failed"});
            }
            imgW = CGImageGetWidth(scaled);
            imgH = CGImageGetHeight(scaled);
            NSMutableData *buf = [NSMutableData data];
            CGImageDestinationRef dest = CGImageDestinationCreateWithData(
                (__bridge CFMutableDataRef)buf,
                (__bridge CFStringRef)UTTypeJPEG.identifier,
                1,
                NULL);
            if (dest) {
                NSDictionary *opts = @{(__bridge NSString *)kCGImageDestinationLossyCompressionQuality: @(quality)};
                CGImageDestinationAddImage(dest, scaled, (__bridge CFDictionaryRef)opts);
                CGImageDestinationFinalize(dest);
                CFRelease(dest);
                jpegB64 = [buf base64EncodedStringWithOptions:0];
            }
            CGImageRelease(scaled);
        }

        NSMutableArray *ocrLines = [NSMutableArray array];
        if (includeOcr) {
            VNRecognizeTextRequest *req = [[VNRecognizeTextRequest alloc] init];
            req.recognitionLevel = fastOcr ? VNRequestTextRecognitionLevelFast
                                           : VNRequestTextRecognitionLevelAccurate;
            req.usesLanguageCorrection = NO;
            VNImageRequestHandler *handler =
                [[VNImageRequestHandler alloc] initWithCGImage:masked options:@{}];
            NSError *ocrErr = nil;
            if ([handler performRequests:@[req] error:&ocrErr] && !ocrErr) {
                for (VNRecognizedTextObservation *obs in req.results) {
                    VNRecognizedText *top = [obs topCandidates:1].firstObject;
                    if (!top) continue;
                    CGRect nb = obs.boundingBox;
                    CGFloat lx = winFrame.origin.x + nb.origin.x * winFrame.size.width;
                    CGFloat ly = winFrame.origin.y + (1.0 - nb.origin.y - nb.size.height) * winFrame.size.height;
                    CGFloat lw = nb.size.width * winFrame.size.width;
                    CGFloat lh = nb.size.height * winFrame.size.height;
                    [ocrLines addObject:@{
                        @"text": top.string ?: @"",
                        @"bounds": @{@"x": @(lx), @"y": @(ly), @"width": @(lw), @"height": @(lh)},
                        @"confidence": @(top.confidence),
                    }];
                }
            }
        }
        CGImageRelease(masked);

        NSMutableDictionary *out = [@{
            @"ok": @YES,
            @"masked_before_encode": @YES,
            @"frame_ts": @(CFAbsoluteTimeGetCurrent()),
            @"image_width": @(imgW),
            @"image_height": @(imgH),
            @"backing_scale": @(scale),
            @"window_bounds": @{
                @"x": @(winFrame.origin.x),
                @"y": @(winFrame.origin.y),
                @"width": @(winFrame.size.width),
                @"height": @(winFrame.size.height),
            },
        } mutableCopy];
        if (jpegB64) {
            out[@"jpeg_base64"] = jpegB64;
        }
        if (includeOcr) {
            out[@"ocr"] = @{@"lines": ocrLines};
        }
        return hd_dup_json(out);
    }
}

char *hd_sck_crop_roi_png_masked(
    uint32_t windowId,
    uint32_t rx,
    uint32_t ry,
    uint32_t rw,
    uint32_t rh,
    const char *maskRectsJson
) {
    @autoreleasepool {
        NSArray<NSDictionary *> *masks = hd_parse_mask_array(maskRectsJson);
        if (!masks) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"invalid_mask_json"});
        }
        NSString *err = nil;
        CGImageRef masked = hd_capture_masked_window_image(windowId, masks, NULL, NULL, &err);
        if (!masked) {
            return hd_dup_json(@{@"ok": @NO, @"error": err ?: @"sck_capture_failed"});
        }
        CGRect imgBounds = CGRectMake(0, 0, CGImageGetWidth(masked), CGImageGetHeight(masked));
        CGRect crop = CGRectIntersection(imgBounds, CGRectMake(rx, ry, rw, rh));
        if (CGRectIsEmpty(crop) || crop.size.width < 1 || crop.size.height < 1) {
            CGImageRelease(masked);
            return hd_dup_json(@{@"ok": @NO, @"error": @"roi_out_of_bounds"});
        }
        CGImageRef cropped = CGImageCreateWithImageInRect(masked, crop);
        CGImageRelease(masked);
        if (!cropped) {
            return hd_dup_json(@{@"ok": @NO, @"error": @"roi_crop_failed"});
        }
        NSMutableData *buf = [NSMutableData data];
        CGImageDestinationRef dest = CGImageDestinationCreateWithData(
            (__bridge CFMutableDataRef)buf,
            (__bridge CFStringRef)UTTypePNG.identifier,
            1,
            NULL);
        if (!dest) {
            CGImageRelease(cropped);
            return hd_dup_json(@{@"ok": @NO, @"error": @"png_dest_failed"});
        }
        CGImageDestinationAddImage(dest, cropped, NULL);
        CGImageDestinationFinalize(dest);
        CFRelease(dest);
        CGImageRelease(cropped);
        return hd_dup_json(@{
            @"ok": @YES,
            @"png_base64": [buf base64EncodedStringWithOptions:0],
        });
    }
}

void hd_sck_stop_on_demand(void) {
    atomic_store(&g_hd_capture_active, false);
}

int hd_sck_on_demand_active(void) {
    return atomic_load(&g_hd_capture_active) ? 1 : 0;
}

static CGEventSourceRef hd_event_source(void) {
    return CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
}

int hd_move_pointer(double x, double y, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreateMouseEvent(
        src, kCGEventMouseMoved, CGPointMake(x, y), kCGMouseButtonLeft);
    if (src) CFRelease(src);
    if (!ev) return -1;
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, sourceTag);
    uint64_t mods = atomic_load(&g_hd_modifier_mask);
    if (mods != 0) CGEventSetFlags(ev, (CGEventFlags)mods);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int hd_mouse_button_clicks(
    int down,
    int button,
    int clickCount,
    double x,
    double y,
    int64_t sourceTag
) {
    if (!CGPreflightPostEventAccess()) return -10;
    CGMouseButton btn = kCGMouseButtonLeft;
    CGEventType type = down ? kCGEventLeftMouseDown : kCGEventLeftMouseUp;
    if (button == 1) {
        btn = kCGMouseButtonRight;
        type = down ? kCGEventRightMouseDown : kCGEventRightMouseUp;
    } else if (button == 2) {
        btn = kCGMouseButtonCenter;
        type = down ? kCGEventOtherMouseDown : kCGEventOtherMouseUp;
    }
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreateMouseEvent(src, type, CGPointMake(x, y), btn);
    if (src) CFRelease(src);
    if (!ev) return -1;
    int64_t tag = (sourceTag != 0) ? sourceTag : HD_SOURCE_TAG;
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, tag);
    CGEventSetIntegerValueField(ev, kCGMouseEventClickState, clickCount > 0 ? clickCount : 1);
    uint64_t mods = atomic_load(&g_hd_modifier_mask);
    if (mods != 0) CGEventSetFlags(ev, (CGEventFlags)mods);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int hd_mouse_button(int down, int button, double x, double y, int64_t sourceTag) {
    return hd_mouse_button_clicks(down, button, 1, x, y, sourceTag);
}

int hd_mouse_drag(int button, double x, double y, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    CGMouseButton btn = kCGMouseButtonLeft;
    CGEventType type = kCGEventLeftMouseDragged;
    if (button == 1) {
        btn = kCGMouseButtonRight;
        type = kCGEventRightMouseDragged;
    } else if (button == 2) {
        btn = kCGMouseButtonCenter;
        type = kCGEventOtherMouseDragged;
    }
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreateMouseEvent(src, type, CGPointMake(x, y), btn);
    if (src) CFRelease(src);
    if (!ev) return -1;
    int64_t tag = (sourceTag != 0) ? sourceTag : HD_SOURCE_TAG;
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, tag);
    uint64_t mods = atomic_load(&g_hd_modifier_mask);
    if (mods != 0) CGEventSetFlags(ev, (CGEventFlags)mods);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int hd_key_event(int down, uint16_t keyCode, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreateKeyboardEvent(src, (CGKeyCode)keyCode, down != 0);
    if (src) CFRelease(src);
    if (!ev) return -1;
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, sourceTag);
    uint64_t mods = atomic_load(&g_hd_modifier_mask);
    CGEventSetFlags(ev, (CGEventFlags)mods);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

// OS-INVARIANT: CGEventKeyboardSetUnicodeString has a hard 20 UTF-16 unit limit on macOS;
// chunk at <= 8 UTF-16 code units per event without splitting UTF-16 surrogate pairs.
int hd_type_unicode(const char *utf8, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    if (!utf8 || utf8[0] == '\0') return -1;
    int64_t tag = (sourceTag != 0) ? sourceTag : HD_SOURCE_TAG;
    @autoreleasepool {
        NSString *text = [NSString stringWithUTF8String:utf8];
        if (!text || text.length == 0) return -1;
        CGEventSourceRef src = hd_event_source();
        const NSUInteger kMaxChunkUnits = 8;
        NSUInteger i = 0;
        while (i < text.length) {
            unichar buf[8];
            NSUInteger bufLen = 0;
            while (i < text.length) {
                NSRange r = [text rangeOfComposedCharacterSequenceAtIndex:i];
                if (r.length == 0) break;
                if (bufLen > 0 && bufLen + r.length > kMaxChunkUnits) {
                    break;
                }
                if (r.length > kMaxChunkUnits) {
                    NSUInteger off = 0;
                    while (off < r.length) {
                        NSUInteger take = MIN(kMaxChunkUnits, r.length - off);
                        if (take == kMaxChunkUnits && off + take < r.length) {
                            unichar last = [text characterAtIndex:r.location + off + take - 1];
                            if (last >= 0xD800 && last <= 0xDBFF) {
                                take -= 1;
                            }
                        }
                        [text getCharacters:buf range:NSMakeRange(r.location + off, take)];
                        CGEventRef down = CGEventCreateKeyboardEvent(src, 0, true);
                        CGEventRef up = CGEventCreateKeyboardEvent(src, 0, false);
                        if (!down || !up) {
                            if (down) CFRelease(down);
                            if (up) CFRelease(up);
                            if (src) CFRelease(src);
                            return -2;
                        }
                        CGEventKeyboardSetUnicodeString(down, (UniCharCount)take, buf);
                        CGEventKeyboardSetUnicodeString(up, (UniCharCount)take, buf);
                        CGEventSetIntegerValueField(down, kCGEventSourceUserData, tag);
                        CGEventSetIntegerValueField(up, kCGEventSourceUserData, tag);
                        CGEventPost(kCGHIDEventTap, down);
                        CGEventPost(kCGHIDEventTap, up);
                        CFRelease(down);
                        CFRelease(up);
                        [NSThread sleepForTimeInterval:0.008];
                        off += take;
                    }
                    i = NSMaxRange(r);
                    bufLen = 0;
                    break;
                }
                [text getCharacters:&buf[bufLen] range:r];
                bufLen += r.length;
                i = NSMaxRange(r);
            }
            if (bufLen > 0) {
                CGEventRef down = CGEventCreateKeyboardEvent(src, 0, true);
                CGEventRef up = CGEventCreateKeyboardEvent(src, 0, false);
                if (!down || !up) {
                    if (down) CFRelease(down);
                    if (up) CFRelease(up);
                    if (src) CFRelease(src);
                    return -2;
                }
                CGEventKeyboardSetUnicodeString(down, (UniCharCount)bufLen, buf);
                CGEventKeyboardSetUnicodeString(up, (UniCharCount)bufLen, buf);
                CGEventSetIntegerValueField(down, kCGEventSourceUserData, tag);
                CGEventSetIntegerValueField(up, kCGEventSourceUserData, tag);
                CGEventPost(kCGHIDEventTap, down);
                CGEventPost(kCGHIDEventTap, up);
                CFRelease(down);
                CFRelease(up);
                [NSThread sleepForTimeInterval:0.008];
            }
        }
        if (src) CFRelease(src);
        return 0;
    }
}

int hd_scroll(double x, double y, int32_t dx, int32_t dy, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    int64_t tag = (sourceTag != 0) ? sourceTag : HD_SOURCE_TAG;
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreateScrollWheelEvent(src, kCGScrollEventUnitPixel, 2, dy, dx);
    if (src) CFRelease(src);
    if (!ev) return -1;
    CGEventSetLocation(ev, CGPointMake(x, y));
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, tag);
    uint64_t mods = atomic_load(&g_hd_modifier_mask);
    if (mods != 0) CGEventSetFlags(ev, (CGEventFlags)mods);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int hd_set_modifiers(uint64_t mask, int64_t sourceTag) {
    if (!CGPreflightPostEventAccess()) return -10;
    atomic_store(&g_hd_modifier_mask, mask);
    CGEventSourceRef src = hd_event_source();
    CGEventRef ev = CGEventCreate(src);
    if (src) CFRelease(src);
    if (!ev) return -1;
    CGEventSetType(ev, kCGEventFlagsChanged);
    CGEventSetFlags(ev, (CGEventFlags)mask);
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, sourceTag);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

typedef struct {
    int kind;
    double x;
    double y;
    uint64_t prev_flags;
    uint64_t next_flags;
    int64_t source_tag;
    uint64_t ts_ms;
} HDTapEvent;

#define HD_TAP_CAP 256
static os_unfair_lock g_hd_tap_lock = OS_UNFAIR_LOCK_INIT;
static HDTapEvent g_hd_tap_buf[HD_TAP_CAP];
static uint32_t g_hd_tap_head = 0;
static uint32_t g_hd_tap_tail = 0;
static uint64_t g_hd_tap_prev_flags = 0;
static CFMachPortRef g_hd_tap_port = NULL;
static CFMachPortRef g_hd_escape_port = NULL;
static char g_hd_session_marker;
// Both taps run on the same serial run loop. A hardware press can arrive
// at both stages with the same CGEvent timestamp. Count that press once.
static CGEventTimestamp g_hd_esc_times[8];
static unsigned g_hd_esc_index;
static BOOL hd_unique_escape(CGEventRef event, BOOL session) {
    if (CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat)) return NO;
    CGEventTimestamp ts = CGEventGetTimestamp(event);
    if (!ts) return !session;
    for (unsigned i=0; i<8; ++i) if (g_hd_esc_times[i]==ts) return NO;
    g_hd_esc_times[g_hd_esc_index++ % 8] = ts;
    return YES;
}
static CFRunLoopRef g_hd_tap_loop = NULL;

static CGEventRef hd_tap_cb(
    CGEventTapProxy proxy,
    CGEventType type,
    CGEventRef event,
    void *refcon
) {
    (void)proxy;
    BOOL session = refcon == &g_hd_session_marker;
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        os_unfair_lock_lock(&g_hd_tap_lock);
        CFMachPortRef p = session ? g_hd_escape_port : g_hd_tap_port;
        if (p) CGEventTapEnable(p, true);
        os_unfair_lock_unlock(&g_hd_tap_lock);
        return event;
    }
    int64_t tag = CGEventGetIntegerValueField(event, kCGEventSourceUserData);
    HDTapEvent slot = {0};
    slot.source_tag = tag;
    slot.ts_ms = hd_now_ms();
    if (type == kCGEventMouseMoved) {
        CGPoint pt = CGEventGetLocation(event);
        slot.kind = 1;
        slot.x = pt.x;
        slot.y = pt.y;
    } else if (type == kCGEventKeyDown) {
        int64_t keyCode = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
        // Discard key identity. Retain only Escape versus user takeover.
        if (session && keyCode != 53) return event;
        if (keyCode==53 && !hd_unique_escape(event,session)) return event;
        slot.kind = keyCode == 53 ? 2 : 5;
    } else if (type == kCGEventLeftMouseDown || type == kCGEventRightMouseDown || type == kCGEventOtherMouseDown) {
        slot.kind = 5;
    } else if (type == kCGEventLeftMouseUp || type == kCGEventRightMouseUp || type == kCGEventOtherMouseUp ||
               type == kCGEventLeftMouseDragged || type == kCGEventRightMouseDragged || type == kCGEventOtherMouseDragged) {
        // Drags and releases renew the idle interval even when the pointer barely moves.
        slot.kind = 5;
    } else if (type == kCGEventFlagsChanged) {
        uint64_t next = (uint64_t)CGEventGetFlags(event);
        slot.kind = 3;
        slot.prev_flags = g_hd_tap_prev_flags;
        slot.next_flags = next;
        g_hd_tap_prev_flags = next;
    } else if (type == kCGEventScrollWheel) {
        // Synthetic scroll events carry HD_SOURCE_TAG and must never self-trigger physical_takeover.
        if (tag == HD_SOURCE_TAG) {
            return event;
        }
        slot.kind = 4;
    } else {
        return event;
    }
    os_unfair_lock_lock(&g_hd_tap_lock);
    uint32_t nextHead = (g_hd_tap_head + 1) % HD_TAP_CAP;
    if (nextHead == g_hd_tap_tail) {
        g_hd_tap_tail = (g_hd_tap_tail + 1) % HD_TAP_CAP;
    }
    g_hd_tap_buf[g_hd_tap_head] = slot;
    g_hd_tap_head = nextHead;
    os_unfair_lock_unlock(&g_hd_tap_lock);
    return event;
}

int hd_event_tap_start(void) {
    if (!CGPreflightListenEventAccess()) return -1;
    if (atomic_load(&g_hd_tap_active)) return 0;

    // Initialize from actual flags. A held modifier can never be mistaken for a zero baseline.
    g_hd_tap_prev_flags = CGEventSourceFlagsState(kCGEventSourceStateHIDSystemState);
    CGEventMask mask = CGEventMaskBit(kCGEventMouseMoved) |
                       CGEventMaskBit(kCGEventLeftMouseDown) |
                       CGEventMaskBit(kCGEventRightMouseDown) |
                       CGEventMaskBit(kCGEventOtherMouseDown) |
                       CGEventMaskBit(kCGEventLeftMouseUp) | CGEventMaskBit(kCGEventRightMouseUp) |
                       CGEventMaskBit(kCGEventOtherMouseUp) | CGEventMaskBit(kCGEventLeftMouseDragged) |
                       CGEventMaskBit(kCGEventRightMouseDragged) | CGEventMaskBit(kCGEventOtherMouseDragged) |
                       CGEventMaskBit(kCGEventKeyDown) |
                       CGEventMaskBit(kCGEventFlagsChanged) |
                       CGEventMaskBit(kCGEventScrollWheel);
    CFMachPortRef port = CGEventTapCreate(
        kCGHIDEventTap,
        kCGHeadInsertEventTap,
        kCGEventTapOptionListenOnly,
        mask,
        hd_tap_cb,
        NULL);
    if (!port) return -2;
    // Session-generated Escape events do not traverse the HID tap. Keep the
    // mandatory hardware watch, even if this secondary listen-only tap fails.
    CFMachPortRef esc = CGEventTapCreate(kCGSessionEventTap,kCGHeadInsertEventTap,
        kCGEventTapOptionListenOnly,CGEventMaskBit(kCGEventKeyDown),hd_tap_cb,&g_hd_session_marker);

    os_unfair_lock_lock(&g_hd_tap_lock);
    g_hd_tap_port = port;
    g_hd_escape_port = esc;
    os_unfair_lock_unlock(&g_hd_tap_lock);
    atomic_store(&g_hd_tap_active, true);
    dispatch_semaphore_t ready = dispatch_semaphore_create(0);
    [NSThread detachNewThreadWithBlock:^{
        @autoreleasepool {
            CFRunLoopSourceRef src =
                CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0);
            CFRunLoopRef loop = CFRunLoopGetCurrent();
            os_unfair_lock_lock(&g_hd_tap_lock);
            g_hd_tap_loop = loop;
            os_unfair_lock_unlock(&g_hd_tap_lock);
            memset(g_hd_esc_times,0,sizeof(g_hd_esc_times));
            CFRunLoopSourceRef escSrc = esc ? CFMachPortCreateRunLoopSource(NULL,esc,0) : NULL;
            if (escSrc) {
                CFRunLoopAddSource(loop,escSrc,kCFRunLoopCommonModes);
                CGEventTapEnable(esc,true);
            }
            CFRunLoopAddSource(loop, src, kCFRunLoopCommonModes);
            CGEventTapEnable(port, true);
            dispatch_semaphore_signal(ready);
            CFRunLoopRun();
            CFRunLoopRemoveSource(loop, src, kCFRunLoopCommonModes);
            CFRelease(src);
            os_unfair_lock_lock(&g_hd_tap_lock);
            g_hd_tap_port = NULL;
            g_hd_escape_port = NULL;
            g_hd_tap_loop = NULL;
            os_unfair_lock_unlock(&g_hd_tap_lock);
            if (escSrc) {
                CFRunLoopRemoveSource(loop,escSrc,kCFRunLoopCommonModes);
                CFRelease(escSrc);
            }
            if (esc) CFRelease(esc);
            CFRelease(port);
            atomic_store(&g_hd_tap_active, false);
        }
    }];
    dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1 * NSEC_PER_SEC)));
    return 0;
}

void hd_event_tap_stop(void) {
    os_unfair_lock_lock(&g_hd_tap_lock);
    CFRunLoopRef loop = g_hd_tap_loop;
    os_unfair_lock_unlock(&g_hd_tap_lock);
    if (loop) {
        CFRunLoopStop(loop);
    }
    atomic_store(&g_hd_tap_active, false);
}

int hd_event_tap_is_active(void) {
    return atomic_load(&g_hd_tap_active) ? 1 : 0;
}

char *hd_event_tap_poll(void) {
    @autoreleasepool {
        NSMutableArray *items = [NSMutableArray array];
        os_unfair_lock_lock(&g_hd_tap_lock);
        while (g_hd_tap_tail != g_hd_tap_head) {
            HDTapEvent ev = g_hd_tap_buf[g_hd_tap_tail];
            g_hd_tap_tail = (g_hd_tap_tail + 1) % HD_TAP_CAP;
            [items addObject:@{
                @"kind": @(ev.kind),
                @"x": @(ev.x),
                @"y": @(ev.y),
                @"prev_flags": @(ev.prev_flags),
                @"next_flags": @(ev.next_flags),
                @"source_tag": @(ev.source_tag),
                @"ts_ms": @(ev.ts_ms),
            }];
        }
        os_unfair_lock_unlock(&g_hd_tap_lock);
        return hd_dup_json(@{@"ok": @YES, @"events": items});
    }
}
