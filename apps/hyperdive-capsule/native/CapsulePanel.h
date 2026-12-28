#import "CapsuleModel.h"
#import <AppKit/AppKit.h>

NS_ASSUME_NONNULL_BEGIN

@protocol CapsuleActions <NSObject>
- (void)capsuleToggledMicrophone;
- (void)capsulePressedHide;
- (void)capsuleEntered:(NSString *)text;
@end

@interface CapsulePanel : NSPanel

@property(nonatomic, weak, nullable) id<CapsuleActions> actions;
@property(nonatomic, readonly) NSString *typedText;

- (instancetype)initCapsule;
- (void)render:(CapsuleModel *)model;
- (void)avoidTaskBounds:(NSRect)bounds;
- (void)hideByUser;
- (void)showWithoutFocus;
- (void)showAndFocus;
- (void)giveFocusBack;
- (void)clearTyped:(NSString *)sent;

@end

NS_ASSUME_NONNULL_END
