#import <AppKit/AppKit.h>

NS_ASSUME_NONNULL_BEGIN

@interface CapsulePointer : NSObject
@property(nonatomic, readonly) NSRect botFrame;
@property(nonatomic, readonly) NSRect trailFrame;
@property(nonatomic, readonly) NSImage *bot;
@property(nonatomic, readonly, nullable) NSImage *trail;

- (void)reset;
- (void)sample:(NSPoint)point inRect:(NSRect)bounds down:(BOOL)down
    presses:(uint32_t)presses time:(NSTimeInterval)now;
@end

NS_ASSUME_NONNULL_END
