#import "CapsuleHotKeys.h"
#import "CapsuleLink.h"
#import "CapsulePanel.h"

NS_ASSUME_NONNULL_BEGIN

@interface CapsuleController : NSObject <CapsuleActions>

@property(nonatomic, readonly) CapsulePanel *panel;
@property(nonatomic, readonly) CapsuleModel *model;

- (instancetype)initWithLink:(CapsuleLink *)link;
- (void)start;
- (void)pressed:(CapsuleHotKey)key;
- (void)showNotice:(CapsuleWords *)words isError:(BOOL)isError;

@end

NS_ASSUME_NONNULL_END
