
// Unit fixture for the platform traversal only. This process owns no window,
// posts no HID input and supplies metadata in place of all AX reads.
#import <ApplicationServices/ApplicationServices.h>
#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#include <unistd.h>

static NSUInteger width, seen;
static BOOL withField, failLast;
static int fault;
static AXUIElementRef root, leaf;
static AXError sampleMulti(AXUIElementRef el, CFArrayRef attrs, AXCopyMultipleAttributeOptions options, CFArrayRef *out) {
    (void)options;
    NSArray *names=(__bridge NSArray *)attrs;
    assert(([names isEqualToArray:@[@"AXRole",@"AXSubrole",@"AXChildren"]]));
    if (el==root) {
        NSMutableArray *children=[NSMutableArray arrayWithCapacity:width];
        for (NSUInteger i=0;i<width;i++) [children addObject:(__bridge id)leaf];
        *out=(CFArrayRef)CFBridgingRetain(@[@"AXWindow", NSNull.null, children]);
    } else {
        assert(el==leaf);
        ++seen;
        if (failLast && seen==width) return kAXErrorCannotComplete;
        if (fault && seen==width) {
            AXError error = kAXErrorFailure;
            id bad = CFBridgingRelease(AXValueCreate(kAXValueTypeAXError, &error));
            NSArray *attrs = @[fault==2 ? @"AXTextField" : @"AXGroup", bad, fault==3 ? bad : @[]];
            *out=(CFArrayRef)CFBridgingRetain(attrs);
            return kAXErrorSuccess;
        }
        *out=(CFArrayRef)CFBridgingRetain(@[@"AXTextField", (withField&&seen==width)? @"AXSecureTextField":NSNull.null, NSNull.null]);
    }
    return kAXErrorSuccess;
}
static AXError sampleSingle(AXUIElementRef el, CFStringRef key, CFTypeRef *out) {
    if (CFEqual(key,kAXFocusedWindowAttribute)) {
        *out=CFRetain(root);
        return kAXErrorSuccess;
    }
    assert(el==leaf);
    if (fault==4) return kAXErrorFailure;
    if (CFEqual(key,kAXPositionAttribute)) {
        CGPoint point=CGPointMake(30,32);
        *out=AXValueCreate(kAXValueTypeCGPoint,&point);
    } else {
        assert(CFEqual(key,kAXSizeAttribute));
        CGSize size=CGSizeMake(105,30);
        *out=AXValueCreate(kAXValueTypeCGSize,&size);
    }
    return kAXErrorSuccess;
}
#define AXIsProcessTrusted() true
#define AXUIElementCopyMultipleAttributeValues sampleMulti
#define AXUIElementCopyAttributeValue sampleSingle
#define AXUIElementSetMessagingTimeout(element, time) ((void)0)
#include "../native/hyperdive_macos_driver.m"

int main(void) {
 @autoreleasepool {
    root=AXUIElementCreateSystemWide();
    leaf=AXUIElementCreateApplication(getpid());
    width=2048;
    for (int i=0; i<3; i++) {
        seen=0; withField=i==0; failLast=i==2;
        char *json=hd_ax_secure_field_mask(getpid(),600);
        NSDictionary *result=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)] options:0 error:NULL];
        printf("case=%d leaves=%lu %s\n",i,(unsigned long)seen,json);
        free(json);
        if (seen!=width) return 10;
        if (i==2) {
            if ([result[@"ok"] boolValue] || ![result[@"reason"] isEqual:@"ax_timeout"]) return 11;
        } else {
            if (![result[@"ok"] boolValue] || [result[@"visited"] unsignedIntegerValue]!=width+1) return 12;
            if (i==0 && (![result[@"state"] isEqual:@"masked"] || [result[@"rects"] count]!=1 ||
                [result[@"rects"][0][@"x"] intValue]!=30 || [result[@"rects"][0][@"height"] intValue]!=30)) return 13;
            if (i==1 && ![result[@"state"] isEqual:@"verified_clear"]) return 14;
        }
    }
    failLast=NO; withField=NO; width=453;
    for (fault=1;fault<=4;fault++) {
        seen=0;
        char *json=hd_ax_secure_field_mask(getpid(),600);
        NSDictionary *result=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)] options:0 error:NULL];
        printf("fault=%d %s\n",fault,json);
        free(json);
        if (fault==1) {
            if (![result[@"ok"] boolValue] || ![result[@"state"] isEqual:@"masked"] ||
                [result[@"covered_groups"] unsignedIntegerValue]!=1 || [result[@"rects"] count]!=1 ||
                [result[@"rects"][0][@"width"] intValue]!=105) return 14;
        } else {
            if ([result[@"ok"] boolValue] || [result[@"rects"] count]!=0 || !result[@"stage"]) return 15;
            if (fault==4 && ![result[@"reason"] isEqual:@"secure_field_rect_missing"]) return 16;
        }
    }
    CFRelease(leaf);
    CFRelease(root);
 }
 return 0;
}
