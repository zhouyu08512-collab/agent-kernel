#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

typedef NS_ENUM(uint32_t, CapsuleHotKey) {
    CapsuleHotKeySummon = 1,
    CapsuleHotKeyStopTask = 2,
};

@interface CapsuleHotKeys : NSObject
- (NSArray<NSString *> *)registerWithHandler:(void (^)(CapsuleHotKey key))handler;
- (void)unregister;
@end

NS_ASSUME_NONNULL_END
