#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

extern NSString *const CapsuleLinkOffline;

@interface CapsuleLink : NSObject

@property(nonatomic, copy, nullable) void (^onChange)(BOOL up);
@property(nonatomic, copy, nullable) void (^onMessage)(NSDictionary *message);

- (instancetype)initWithPort:(NSInteger)port token:(NSString *)token;
- (void)start;
- (void)send:(NSDictionary *)message;
- (void)ask:(NSString *)path done:(void (^)(NSDictionary *_Nullable answer, NSString *_Nullable error))done;
- (void)post:(NSString *)path
        body:(NSDictionary *)body
        done:(void (^_Nullable)(NSString *_Nullable error))done;

@end

NS_ASSUME_NONNULL_END
