#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

typedef NS_ENUM(NSInteger, CapsuleSlot) {
    CapsuleSlotMic,
    CapsuleSlotStop,
    CapsuleSlotBusy,
};

typedef NSArray<NSString *> CapsuleWords;

static inline CapsuleWords *CapsuleSay(NSString *zh, NSString *en) {
    return @[ zh, en ];
}

@interface CapsuleModel : NSObject

@property(nonatomic) BOOL linked;
@property(nonatomic, copy) NSDictionary *view;
@property(nonatomic, copy, nullable) CapsuleWords *notice;
@property(nonatomic) BOOL noticeIsError;

@property(nonatomic, readonly) BOOL halted;
@property(nonatomic, readonly) BOOL driving;
@property(nonatomic, readonly) BOOL listening;
@property(nonatomic, readonly) BOOL active;
@property(nonatomic, readonly) NSInteger cells;
@property(nonatomic, readonly) CapsuleSlot slot;
@property(nonatomic, readonly) NSString *placeholder;
@property(nonatomic, readonly) NSString *line;
@property(nonatomic, readonly) BOOL lineIsError;

- (NSString *)text:(CapsuleWords *)words;
- (nullable CapsuleWords *)whyCannotTalk;
- (nullable CapsuleWords *)whyCannotSend;
+ (CapsuleWords *)wordsForRefusal:(NSString *)code;

@end

NS_ASSUME_NONNULL_END
