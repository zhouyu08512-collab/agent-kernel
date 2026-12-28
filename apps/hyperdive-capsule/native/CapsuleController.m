#import "CapsuleController.h"
#import "CapsulePointer.h"

static const NSTimeInterval kNoticeFor = 6;

// Decorations are outside the captured window. Keep the cursor badge away from its hit point.
static NSPanel *HDGuidePanel(void) {
    NSPanel *p=[[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,2,2)
        styleMask:NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    p.level=NSFloatingWindowLevel;
    p.ignoresMouseEvents=YES;
    p.hidesOnDeactivate=NO;
    p.opaque=NO;
    p.hasShadow=YES;
    p.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
    return p;
}

@implementation CapsuleController {
    NSArray<NSPanel *> *_guides;
    NSTimer *_guideTimer;
    CapsulePointer *_pointer;
    NSPanel *_botPanel, *_trailPanel;
    NSRect _taskBounds;
    NSTimeInterval _nextGeometry;
    CapsuleLink *_link;
    NSString *_sayId;
    NSString *_sayText;
    NSUInteger _noticeSerial;
}

- (instancetype)initWithLink:(CapsuleLink *)link {
    if ((self = [super init])) {
        _link = link;
        _model = [CapsuleModel new];
        _panel = [[CapsulePanel alloc] initCapsule];
        _panel.actions = self;
    }
    return self;
}

- (void)start {
    __weak typeof(self) weakSelf = self;
    _link.onChange = ^(BOOL up) { [weakSelf linkIsUp:up]; };
    _link.onMessage = ^(NSDictionary *message) { [weakSelf received:message]; };
    [_link start];
    [self.panel render:self.model];
}

static NSPanel *pointerPanel(void) {
    NSPanel *panel = HDGuidePanel();
    panel.hasShadow = NO;
    panel.backgroundColor = NSColor.clearColor;
    NSImageView *view = [[NSImageView alloc] initWithFrame:panel.contentView.bounds];
    view.imageScaling = NSImageScaleNone;
    view.accessibilityElement = NO;
    panel.contentView = view;
    return panel;
}

static void displayGuide(NSPanel *panel, NSRect frame, NSImage *image) {
    if (!image || NSIsEmptyRect(frame)) {
        if (panel.visible) [panel orderOut:nil];
        return;
    }
    NSImageView *view = (NSImageView *)panel.contentView;
    if (!NSEqualRects(panel.frame,frame)) [panel setFrame:frame display:NO];
    if (view.image != image) view.image = image;
    if (!panel.visible) [panel orderFrontRegardless];
}

- (void)clearGuides {
    _taskBounds = NSZeroRect;
    [_pointer reset];
    [_botPanel orderOut:nil];
    [_trailPanel orderOut:nil];
    for (NSPanel *p in _guides) [p orderOut:nil];
}

- (void)hideGuide {
    [_guideTimer invalidate];
    _guideTimer = nil;
    [self clearGuides];
    [self.panel avoidTaskBounds:NSZeroRect];
}

- (BOOL)shouldDrawGuides {
    id flag = self.model.view[@"draw_guides"];
    // Older servers only sent a target when drawing was enabled.
    return !flag || ([flag isKindOfClass:NSNumber.class] && [flag boolValue]);
}

- (void)refreshGuide {
    NSDictionary *v = self.model.view;
    if (!self.model.driving || self.model.halted || [v[@"yielding"] boolValue] ||
        ![v[@"highlight_window"] unsignedIntValue] || ![v[@"highlight_owner"] intValue] ||
        ![v[@"highlight_session"] isKindOfClass:NSString.class] || ![v[@"highlight_session"] length]) {
        [self hideGuide];
        return;
    }
    NSTimeInterval interval = [self shouldDrawGuides] ? 1.0/60 : .125;
    if (_guideTimer && fabs(_guideTimer.timeInterval - interval) > .001) {
        [_guideTimer invalidate];
        _guideTimer = nil;
        [self clearGuides];
    }
    if (!_guideTimer) {
        __weak typeof(self) weakSelf = self;
        _guideTimer = [NSTimer timerWithTimeInterval:interval repeats:YES block:^(NSTimer *timer) {
            CapsuleController *controller = weakSelf;
            if (!controller) { [timer invalidate]; return; }
            [controller updatePointer];
        }];
        [NSRunLoop.mainRunLoop addTimer:_guideTimer forMode:NSRunLoopCommonModes];
    }
    _nextGeometry = 0;
    [self updatePointer];
}

- (void)updatePointer {
    if (![self shouldDrawGuides]) {
        [self refreshBounds];
        return;
    }
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    if (now >= _nextGeometry) {
        _nextGeometry = now + .125;
        [self refreshBounds];
    }
    if (NSIsEmptyRect(_taskBounds)) return;
    NSPoint pt = NSEvent.mouseLocation;
    if (!NSPointInRect(pt,_taskBounds)) {
        [_pointer reset];
        if (_botPanel.visible) [_botPanel orderOut:nil];
        if (_trailPanel.visible) [_trailPanel orderOut:nil];
        return;
    }
    const CGEventSourceStateID state = kCGEventSourceStateCombinedSessionState;
    uint32_t presses = CGEventSourceCounterForEventType(state,kCGEventLeftMouseDown) +
                       CGEventSourceCounterForEventType(state,kCGEventRightMouseDown);
    [_pointer sample:pt inRect:_taskBounds down:(NSEvent.pressedMouseButtons & 3) != 0 presses:presses time:now];
    displayGuide(_trailPanel,_pointer.trailFrame,_pointer.trail);
    displayGuide(_botPanel,_pointer.botFrame,_pointer.bot);
}

- (NSDictionary *)windowInfoForTask:(CGWindowID)windowID {
    NSArray *info = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow,windowID));
    return info.firstObject;
}

- (void)refreshBounds {
    NSNumber *wid = self.model.view[@"highlight_window"];
    // Use geometry only after verifying the exact onscreen window and its owner.
    NSDictionary *item = [self windowInfoForTask:wid.unsignedIntValue];
    CGRect rect=CGRectZero;
    if(![item[(id)kCGWindowIsOnscreen] boolValue] ||
       [item[(id)kCGWindowNumber] unsignedIntValue]!=wid.unsignedIntValue ||
       [item[(id)kCGWindowOwnerPID] intValue]!=[self.model.view[@"highlight_owner"] intValue] ||
       !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)item[(id)kCGWindowBounds],&rect) ||
       CGRectIsEmpty(rect)) {
        [self clearGuides];
        [self.panel avoidTaskBounds:NSZeroRect];
        return;
    }
    CGFloat x = rect.origin.x, y = NSMaxY(NSScreen.screens.firstObject.frame) - CGRectGetMaxY(rect);
    CGFloat w = rect.size.width, h = rect.size.height;
    _taskBounds = NSMakeRect(x,y,w,h);
    [self.panel avoidTaskBounds:_taskBounds];
    if (![self shouldDrawGuides]) return;
    NSString *slug = self.model.view[@"highlight_session"];
    if (!_guides) {
        _guides = @[HDGuidePanel(),HDGuidePanel(),HDGuidePanel(),HDGuidePanel()];
        _pointer = [CapsulePointer new];
        _botPanel = pointerPanel();
        _trailPanel = pointerPanel();
    }
    NSColor *color = [NSColor colorWithHue:([slug hash]%36)/36.0 saturation:0.82 brightness:0.74 alpha:0.94];
    NSRect edges[] = {NSMakeRect(x-2,y-2,w+4,2),NSMakeRect(x-2,y+h,w+4,2),
                      NSMakeRect(x-2,y,2,h),NSMakeRect(x+w,y,2,h)};
    for (NSUInteger i = 0; i < _guides.count; i++) {
        NSPanel *p = _guides[i];
        if (![p.backgroundColor isEqual:color]) p.backgroundColor = color;
        if (!NSEqualRects(p.frame,edges[i])) [p setFrame:edges[i] display:YES];
        if (!p.visible) [p orderFrontRegardless];
    }
}

- (void)linkIsUp:(BOOL)up {
    self.model.linked = up;
    if (!up) [self hideGuide];
    if (!up && _sayId) [self finishSay:NO reason:@"window_silent"];
    [self.panel render:self.model];
}

- (void)received:(NSDictionary *)message {
    id type = message[@"type"];
    if ([type isEqual:@"said"]) {
        if ([message[@"id"] isEqual:_sayId]) [self finishSay:[message[@"ok"] boolValue] reason:message[@"error"]];
        return;
    }
    if (![type isEqual:@"view"]) return;
    if (_guideTimer) {
        for (NSString *field in @[@"highlight_session", @"highlight_owner", @"highlight_window"]) {
            if (![self.model.view[field] isEqual:message[field]]) { [self clearGuides]; break; }
        }
    }
    self.model.view = message;
    [self.panel render:self.model];
    [self refreshGuide];
}

- (void)showNotice:(CapsuleWords *)words isError:(BOOL)isError {
    NSUInteger serial = ++_noticeSerial;
    self.model.notice = words;
    self.model.noticeIsError = isError;
    [self.panel render:self.model];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(kNoticeFor * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        if (serial != self->_noticeSerial) return;
        self.model.notice = nil;
        [self.panel render:self.model];
    });
}

- (void)pressed:(CapsuleHotKey)key {
    if (key == CapsuleHotKeyStopTask) {
        // Phase J1: Hotkey halts ONLY HyperDive desktop tasks; never freezes normal Studio chat!
        [self haltHyperDive:@"capsule_hotkey_halt"];
    } else if (self.panel.visible && self.panel.keyWindow) {
        [self capsuleToggledMicrophone];
    } else {
        [self.panel showAndFocus];
    }
}

// Phase J5: Single morphing right button handles BOTH mic toggle and HyperDive desktop halt.
- (void)capsuleToggledMicrophone {
    if (self.model.slot == CapsuleSlotStop) {
        if (self.model.driving) {
            [self haltHyperDive:@"capsule_stop_button"];
        }
        if (self.model.listening || [@[ @"asked", @"starting" ] containsObject:self.model.view[@"phase"] ?: @""]) {
            [_link send:@{@"type" : @"mic", @"on" : @NO}];
        }
        return;
    }
    if (self.model.slot == CapsuleSlotBusy) return;
    CapsuleWords *why = self.model.whyCannotTalk;
    if (why) {
        [self showNotice:why isError:YES];
        return;
    }
    self.model.notice = nil;
    if (self.model.halted) {
        [_link post:@"/api/hyperdive/resume" body:@{} done:nil];
    }
    [_link send:@{@"type" : @"mic", @"on" : @YES}];
}

- (void)showFailure:(CapsuleWords *)what because:(NSString *)error {
    BOOL offline = [error isEqualToString:CapsuleLinkOffline];
    [self showNotice:CapsuleSay([NSString stringWithFormat:@"%@：%@", what[0], offline ? @"连接不上本机服务" : error],
                                [NSString stringWithFormat:@"%@: %@", what[1], offline ? @"can't reach the local service" : error])
             isError:YES];
}

// Stop only the desktop task. Its halt endpoint releases any held keys and buttons.
- (void)haltHyperDive:(NSString *)reason {
    [_link post:@"/api/hyperdive/halt"
           body:@{@"reason" : reason}
           done:^(NSString *error) {
               if (error) {
                   [self showFailure:CapsuleSay(@"停止桌面任务失败", @"Could not stop desktop task") because:error];
                   return;
               }
               // Immediately reflect non-driving state locally so the single button morphs back to mic without lag.
               NSMutableDictionary *updated = [self.model.view mutableCopy] ?: [NSMutableDictionary dictionary];
               updated[@"driving"] = @NO;
               updated[@"halted"] = @YES;
               self.model.view = updated;
               [self hideGuide];
               [self.panel render:self.model];
           }];
}

- (void)capsulePressedHide {
    [_link send:@{@"type" : @"hide"}];
    [self.panel hideByUser];
}

- (void)capsuleEntered:(NSString *)text {
    if (_sayId) return;
    CapsuleWords *why = self.model.whyCannotSend;
    if (why) {
        [self showNotice:why isError:YES];
        return;
    }
    if (self.model.halted) {
        [_link post:@"/api/hyperdive/resume" body:@{} done:nil];
    }
    _sayId = NSUUID.UUID.UUIDString;
    _sayText = [text copy];
    [_link send:@{@"type" : @"say", @"id" : _sayId, @"text" : text}];
}

- (void)finishSay:(BOOL)ok reason:(id)reason {
    if (ok) {
        [self.panel clearTyped:_sayText];
        [self showNotice:CapsuleSay(@"已收到 HyperDive 指令。", @"HyperDive received your instruction.") isError:NO];
    } else {
        NSString *code = [reason isKindOfClass:NSString.class] ? reason : @"";
        [self showNotice:[CapsuleModel wordsForRefusal:code] isError:YES];
    }
    _sayId = nil;
    _sayText = nil;
}

@end
