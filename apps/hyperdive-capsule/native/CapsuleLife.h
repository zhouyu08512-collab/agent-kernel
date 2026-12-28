#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

@interface CapsuleHandover : NSObject
@property(nonatomic, readonly) NSInteger port;
@property(nonatomic, readonly, copy) NSString *token;
+ (nullable instancetype)readFromStandardInput;
@end

pid_t CapsuleParentArgument(NSArray<NSString *> *arguments);
void CapsuleExitWithParent(pid_t parent, dispatch_block_t leave);

NS_ASSUME_NONNULL_END
