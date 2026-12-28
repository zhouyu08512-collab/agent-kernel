#import "CapsuleModel.h"

static NSString *text(NSDictionary *view, NSString *key) {
    id value = view[key];
    return [value isKindOfClass:NSString.class] ? value : @"";
}

static BOOL flag(NSDictionary *view, NSString *key) {
    id value = view[key];
    return [value isKindOfClass:NSNumber.class] && [value boolValue];
}

@implementation CapsuleModel

- (instancetype)init {
    if ((self = [super init])) _view = @{};
    return self;
}

- (NSString *)phase {
    return text(self.view, @"phase");
}

- (BOOL)halted {
    return flag(self.view, @"halted");
}

- (BOOL)driving {
    return self.linked && !self.halted && flag(self.view, @"driving");
}

- (BOOL)listening {
    return self.linked && [self.phase isEqualToString:@"listening"];
}

- (BOOL)active {
    return self.driving || self.listening || [@[ @"asked", @"starting" ] containsObject:self.phase];
}

- (NSInteger)cells {
    id value = self.view[@"cells"];
    if (!self.listening || ![value isKindOfClass:NSNumber.class]) return 0;
    return MAX(0, MIN(6, [value integerValue]));
}

// Phase J5 (Skydive single morphing button):
// Idle / Halted -> mic icon; Listening or Driving -> solid dark circle with stop square; Finishing -> busy dots.
- (CapsuleSlot)slot {
    if (!self.linked) return CapsuleSlotMic;
    if (self.driving) return CapsuleSlotStop;
    if ([self.phase isEqualToString:@"finishing"]) return CapsuleSlotBusy;
    if ([@[ @"asked", @"starting", @"listening" ] containsObject:self.phase]) return CapsuleSlotStop;
    return CapsuleSlotMic;
}

- (NSString *)text:(CapsuleWords *)words {
    return words[[text(self.view, @"lang") isEqualToString:@"en"] ? 1 : 0];
}

- (NSString *)placeholder {
    if (flag(self.view, @"yielding")) return [self text:CapsuleSay(@"你先操作，回到原窗口后继续", @"Your turn. Return to resume")];
    if (flag(self.view, @"sharing")) return [self text:CapsuleSay(@"单窗共享中，点右侧停止", @"Sharing one window. Click stop to halt")];
    if (self.driving) return [self text:CapsuleSay(@"正在准备桌面，点击右侧停止", @"Preparing task. Click stop to halt")];
    return [self text:self.listening ? CapsuleSay(@"正在听，也可以打字", @"Listening. You can also type")
                                     : CapsuleSay(@"向 HyperDive 说出或输入任务", @"Speak or type a HyperDive task")];
}

- (NSString *)line {
    if (self.notice) return [self text:self.notice];
    if (!self.linked) return [self text:CapsuleSay(@"正在连接本机服务…", @"Connecting to the local service…")];
    NSString *status = text(self.view, @"status");
    if (flag(self.view, @"error") && status.length > 0) return status;
    NSString *caption = text(self.view, @"caption");
    if (caption.length > 0) return caption;
    if (flag(self.view, @"waiting")) {
        return [self text:CapsuleSay(@"有操作在等你确认，请到 Studio 窗口点按钮。", @"Something needs your approval. Use the buttons in the Studio window.")];
    }
    if (self.driving) {
        NSString *hint = [self text:CapsuleSay(@"正在操作桌面，点右侧方块或连按两次 Esc 停止。", @"Using the desktop. Click stop or press Esc twice to halt.")];
        NSString *tag = text(self.view, @"highlight_session");
        if (tag.length == 4) return [NSString stringWithFormat:@"#%@  %@", tag.uppercaseString, hint];
        return hint;
    }
    if ([self.phase isEqualToString:@"asked"]) return [self text:CapsuleSay(@"正在打开麦克风…", @"Turning on the microphone…")];
    return status;
}

- (BOOL)lineIsError {
    if (self.notice) return self.noticeIsError;
    return self.linked && flag(self.view, @"error") && text(self.view, @"status").length > 0;
}

- (CapsuleWords *)whyCannotSend {
    if (!self.linked) return CapsuleSay(@"连接不上本机服务，还没有发送。", @"Can't reach the local service. Nothing was sent.");
    if (!flag(self.view, @"window")) return [CapsuleModel wordsForRefusal:@"no_window"];
    return nil;
}

- (CapsuleWords *)whyCannotTalk {
    if (!self.linked) return CapsuleSay(@"连接不上本机服务，请稍后再试。", @"Can't reach the local service. Try again in a moment.");
    if (!flag(self.view, @"window")) return CapsuleSay(@"请先打开 Studio 窗口。", @"Open the Studio window first.");
    return nil;
}

+ (CapsuleWords *)wordsForRefusal:(NSString *)code {
    if ([code isEqualToString:@"no_window"]) return CapsuleSay(@"请先打开 Studio 窗口，还没有发送。", @"Nothing was sent. Open the Studio window first.");
    if ([code isEqualToString:@"text_length"]) return CapsuleSay(@"这段话太长，请分几次发。", @"That is too long. Send it in parts.");
    return CapsuleSay(@"Studio 窗口没有回应。请到窗口里看一下是否已发送。", @"The Studio window is not responding. Check there whether it was sent.");
}

@end
