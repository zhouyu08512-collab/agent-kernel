#import "CapsuleController.h"
#import "CapsulePointer.h"
#import "CapsuleLife.h"
#import <Carbon/Carbon.h>

static int failures = 0;

static void check(BOOL ok, NSString *what) {
    if (ok) return;
    failures++;
    fprintf(stderr, "FAIL %s\n", what.UTF8String);
}

static void check_text(NSString *got, NSString *want, NSString *what) {
    check([got isEqualToString:want], [NSString stringWithFormat:@"%@: got “%@”, want “%@”", what, got, want]);
}

static void settle(NSTimeInterval seconds) {
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]];
}

static NSDictionary *view(NSDictionary *changes) {
    NSMutableDictionary *base = [@{
        @"type" : @"view", @"window" : @YES, @"phase" : @"idle", @"cells" : @0, @"caption" : @"", @"status" : @"",
        @"error" : @NO, @"waiting" : @NO, @"halted" : @NO, @"driving" : @NO, @"quota" : @""
    } mutableCopy];
    [base addEntriesFromDictionary:changes];
    return base;
}

@interface RecordingLink : CapsuleLink
@property(nonatomic) NSMutableArray<NSDictionary *> *sent;
@property(nonatomic) NSMutableArray<NSString *> *posts;
@property(nonatomic) NSMutableArray<NSDictionary *> *bodies;
@property(nonatomic) NSMutableDictionary<NSString *, NSString *> *failing;
@end

@implementation RecordingLink
- (instancetype)init {
    if ((self = [super initWithPort:1 token:@"unused"])) {
        _sent = [NSMutableArray array];
        _posts = [NSMutableArray array];
        _bodies = [NSMutableArray array];
        _failing = [NSMutableDictionary dictionary];
    }
    return self;
}
- (void)start {
}
- (void)send:(NSDictionary *)message {
    [self.sent addObject:message];
}
- (void)post:(NSString *)path body:(NSDictionary *)body done:(void (^)(NSString *))done {
    [self.posts addObject:path];
    [self.bodies addObject:body];
    if (done) done(self.failing[path]);
}
@end

static CapsuleController *capsule_with(RecordingLink *link, NSDictionary *changes) {
    CapsuleController *capsule = [[CapsuleController alloc] initWithLink:link];
    capsule.panel.alphaValue = 0;
    capsule.panel.ignoresMouseEvents = YES;
    [capsule start];
    link.onChange(YES);
    link.onMessage(view(changes));
    return capsule;
}

static void check_model(void) {
    CapsuleModel *model = [CapsuleModel new];
    check_text(model.line, @"正在连接本机服务…", @"before the first view");
    check(model.whyCannotTalk != nil, @"cannot talk before the link is up");

    model.linked = YES;
    model.view = view(@{@"window" : @NO});
    check_text([model text:model.whyCannotTalk], @"请先打开 Studio 窗口。", @"no window");
    check_text(model.line, @"", @"idle shows no second row");

    NSArray *slots = @[
        @[ @"idle", @(CapsuleSlotMic) ], @[ @"asked", @(CapsuleSlotStop) ], @[ @"starting", @(CapsuleSlotStop) ],
        @[ @"listening", @(CapsuleSlotStop) ], @[ @"finishing", @(CapsuleSlotBusy) ]
    ];
    for (NSArray *pair in slots) {
        model.view = view(@{@"phase" : pair[0], @"cells" : @4});
        check(model.slot == [pair[1] integerValue], [@"slot for " stringByAppendingString:pair[0]]);
        check(model.cells == ([pair[0] isEqual:@"listening"] ? 4 : 0), [@"cells for " stringByAppendingString:pair[0]]);
    }
    model.view = view(@{@"phase" : @"listening", @"cells" : @99});
    check(model.cells == 6, @"cells are capped");

    model.view = view(@{@"phase" : @"listening", @"caption" : @"帮我看看", @"status" : @"正在听你说…"});
    check_text(model.line, @"帮我看看", @"live caption wins over the status");
    model.view = view(@{@"caption" : @"帮我看看", @"status" : @"麦克风已断开。", @"error" : @YES});
    check_text(model.line, @"麦克风已断开。", @"an error wins over the caption");
    check(model.lineIsError, @"an error is marked");
    model.view = view(@{@"waiting" : @YES, @"driving" : @YES});
    check([model.line containsString:@"请到 Studio 窗口点按钮"], @"a pending confirmation points to the window");
    model.view = view(@{@"driving" : @YES});
    check([model.line containsString:@"正在操作桌面"], @"driving is shown");
    check(model.slot == CapsuleSlotStop, @"driving morphs the single button to stop square");

    model.view = view(@{@"halted" : @YES, @"driving" : @NO});
    check(model.halted && model.slot == CapsuleSlotMic, @"halting the task returns the microphone");
    check(model.whyCannotTalk == nil && model.whyCannotSend == nil, @"halted keeps chat and voice open");

    model.view = view(@{@"halted" : @YES, @"phase" : @"listening", @"cells" : @5, @"driving" : @YES});
    check(!model.driving && model.listening && model.slot == CapsuleSlotStop && model.cells == 5,
          @"a stale driving flag cannot override a local halt or suppress voice");
    model.view = view(@{@"driving" : @YES, @"phase" : @"finishing"});
    check(model.slot == CapsuleSlotStop, @"finishing speech never hides the stop button during a task");

    model.view = view(@{@"cells" : @"six", @"caption" : @7, @"status" : NSNull.null});
    check_text(model.line, @"", @"wrong types are ignored");
}

static void check_controller(void) {
    RecordingLink *link = [RecordingLink new];
    CapsuleController *capsule = capsule_with(link, @{@"window" : @NO});
    [capsule capsuleToggledMicrophone];
    check_text(capsule.model.line, @"请先打开 Studio 窗口。", @"microphone without a window");
    [capsule capsuleEntered:@"你好"];
    check(link.sent.count == 0, @"nothing is sent without a window");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{});
    [capsule capsuleToggledMicrophone];
    check([link.sent isEqual:@[ @{@"type" : @"mic", @"on" : @YES} ]], @"microphone on");
    link.onMessage(view(@{@"phase" : @"listening"}));
    [capsule capsuleToggledMicrophone];
    check([link.sent.lastObject isEqual:@{@"type" : @"mic", @"on" : @NO}], @"microphone off");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{@"waiting" : @YES});
    for (NSString *words in @[ @"好的", @"确认执行", @"继续" ]) {
        [capsule capsuleEntered:words];
        NSDictionary *said = link.sent.lastObject;
        check([said[@"type"] isEqual:@"say"] && [said[@"text"] isEqual:words], @"typed words are a plain message");
        link.onMessage(@{@"type" : @"said", @"id" : said[@"id"], @"ok" : @YES});
    }
    check(link.posts.count == 0, @"typed words never call a control endpoint");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{});
    [capsule capsuleEntered:@"第一句"];
    [capsule capsuleEntered:@"第二句"];
    check(link.sent.count == 1, @"one message at a time");
    link.onMessage(@{@"type" : @"said", @"id" : @"someone-else", @"ok" : @YES});
    [capsule capsuleEntered:@"第三句"];
    check(link.sent.count == 1, @"a foreign receipt is ignored");
    link.onChange(NO);
    check([capsule.model.line containsString:@"没有回应"], @"a lost link is reported");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{@"driving" : @YES});
    check(capsule.model.slot == CapsuleSlotStop, @"driving shows stop square");
    [capsule capsuleToggledMicrophone];
    check([link.posts isEqual:@[ @"/api/hyperdive/halt" ]], @"clicking stop calls only the desktop halt endpoint");
    check(capsule.model.slot == CapsuleSlotMic && !capsule.model.driving, @"clicking stop immediately morphs button back to mic");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{});
    link.onChange(NO);
    [capsule pressed:CapsuleHotKeyStopTask];
    check([link.posts isEqual:@[ @"/api/hyperdive/halt" ]], @"the hot key halts HyperDive even while the live link is down");
    link.failing[@"/api/hyperdive/halt"] = CapsuleLinkOffline;
    [capsule pressed:CapsuleHotKeyStopTask];
    check_text(capsule.model.line, @"停止桌面任务失败：连接不上本机服务", @"a failed halt is reported");
    link.onMessage(view(@{@"lang" : @"en"}));
    check_text(capsule.model.line, @"Could not stop desktop task: can't reach the local service", @"a notice follows the language");
    link.failing[@"/api/hyperdive/halt"] = @"denied";
    [capsule pressed:CapsuleHotKeyStopTask];
    check_text(capsule.model.line, @"Could not stop desktop task: denied", @"other failures keep their code");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{@"driving" : @YES, @"phase" : @"listening"});
    [capsule capsuleToggledMicrophone];
    check([link.posts isEqual:@[ @"/api/hyperdive/halt" ]] &&
          [link.bodies.firstObject[@"reason"] isEqual:@"capsule_stop_button"], @"the square stops this desktop task once");
    check([link.sent isEqual:@[ @{@"type" : @"mic", @"on" : @NO} ]], @"the same click ends an active recording");
    link.onMessage(view(@{@"halted" : @YES}));
    check(link.posts.count == 1, @"a halted view alone cannot restart a task");
    [capsule capsuleToggledMicrophone];
    check([link.posts isEqual:(@[ @"/api/hyperdive/halt", @"/api/hyperdive/resume" ])] &&
          [link.sent.lastObject isEqual:@{@"type" : @"mic", @"on" : @YES}], @"microphone can restart after a local stop");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{@"halted" : @YES});
    [capsule capsuleEntered:@"新的任务"];
    check([link.posts isEqual:@[ @"/api/hyperdive/resume" ]] &&
          [link.sent.lastObject[@"type"] isEqual:@"say"], @"a new typed task resumes only HyperDive");

    link = [RecordingLink new];
    capsule = capsule_with(link, @{@"phase" : @"listening"});
    [capsule capsulePressedHide];
    check([link.sent.lastObject isEqual:@{@"type" : @"hide"}], @"hiding tells the server");
    check(!capsule.panel.visible, @"hidden");
}

static void check_hot_keys(void) {
    NSMutableArray<NSNumber *> *pressed = [NSMutableArray array];
    CapsuleHotKeys *keys = [CapsuleHotKeys new];
    [keys registerWithHandler:^(CapsuleHotKey key) { [pressed addObject:@(key)]; }];
    void (^press)(OSType, UInt32) = ^(OSType signature, UInt32 number) {
        EventHotKeyID hotKey = {signature, number};
        EventRef event = NULL;
        CreateEvent(NULL, kEventClassKeyboard, kEventHotKeyPressed, 0, kEventAttributeNone, &event);
        SetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, sizeof hotKey, &hotKey);
        SendEventToEventTarget(event, GetApplicationEventTarget());
        ReleaseEvent(event);
    };
    press('HDcp', CapsuleHotKeySummon);
    press('HDcp', CapsuleHotKeyStopTask);
    press('else', CapsuleHotKeyStopTask);
    check([pressed isEqual:(@[ @(CapsuleHotKeySummon), @(CapsuleHotKeyStopTask) ])], @"both hot keys reach the handler, foreign ones do not");
    [keys unregister];
    press('HDcp', CapsuleHotKeyStopTask);
    check(pressed.count == 2, @"released hot keys stay silent");
}

static void check_pointer(void) {
    NSRect area = NSMakeRect(-640,20,640,400);
    NSPoint start = NSMakePoint(-340,200);
    CapsulePointer *p = [CapsulePointer new];
    [p sample:start inRect:area down:NO presses:12 time:1];
    NSImage *ready = p.bot;
    check(ready && !p.trail && NSContainsRect(area,p.botFrame), @"ready in left-hand display");
    [p sample:start inRect:area down:NO presses:13 time:1.01];
    NSImage *pressed = p.bot;
    check(pressed != ready && !p.trail, @"a click between ticks has feedback but no trail");
    [p sample:start inRect:area down:NO presses:13 time:1.20];
    check(p.bot == ready, @"click clears");
    [p sample:start inRect:area down:YES presses:14 time:2];
    check(p.bot == pressed, @"button down");
    [p sample:start inRect:area down:YES presses:14 time:2.40];
    NSImage *held = p.bot;
    check(held != pressed && held != ready && !p.trail, @"stationary held pose has no tail");
    for (int i=1; i<=64; i++) {
        CGFloat step = i <= 32 ? i : 64-i;
        NSPoint pt = NSMakePoint(start.x+step*9,start.y+35*sin(i*.25));
        [p sample:pt inRect:area down:YES presses:14 time:2.40+i*.016];
        check(p.bot == held && p.trail && !NSIsEmptyRect(p.trailFrame), @"continuous drag including a reversal");
        check(!NSPointInRect(pt,p.botFrame) && !NSPointInRect(pt,p.trailFrame), @"no overlay at input point");
        check(NSContainsRect(area,p.trailFrame) && NSWidth(p.trailFrame) <= 118, @"tail stays local and bounded");
    }
    [p sample:start inRect:area down:YES presses:14 time:3.75];
    check(p.bot == held && !p.trail, @"pause fades trail without releasing");
    [p sample:NSMakePoint(-380,200) inRect:area down:YES presses:14 time:3.78];
    check(p.trail != nil, @"drag resumes from rest");
    [p sample:NSMakePoint(-380,200) inRect:area down:NO presses:14 time:3.80];
    check(p.bot == ready && p.trail, @"release leaves a short fading tail");
    [p sample:NSMakePoint(-412,200) inRect:area down:NO presses:14 time:4.08];
    check(!p.trail, @"hover adds no marks");
    [p sample:NSMakePoint(-2,21) inRect:area down:YES presses:15 time:4.1];
    check(!p.trail && NSContainsRect(area,p.botFrame) && NSMaxX(p.botFrame)<-2, @"corner flips, new press starts clean");
    [p sample:NSMakePoint(-80,84) inRect:area down:YES presses:15 time:4.12];
    check(p.trail != nil, @"drag toward interior");
    [p sample:NSMakePoint(20,120) inRect:area down:YES presses:15 time:4.13];
    check(!p.trail && NSIsEmptyRect(p.botFrame), @"leaving the authorized window clears both");
    [p reset];
    [p sample:start inRect:area down:NO presses:47 time:7];
    check(p.bot == ready && !p.trail, @"no stale presses after reset");
    CapsuleModel *model = [CapsuleModel new];
    model.linked = YES;
    model.view = view(@{@"driving":@YES,@"highlight_session":@"26bd"});
    check([model.line hasPrefix:@"#26BD"] && [model.line containsString:@"Esc"], @"ID in capsule, stop hint intact");
    model.view = view(@{@"driving":@YES,@"highlight_session":@"26bd",@"caption":@"live"});
    check_text(model.line,@"live",@"caption takes precedence over badge");

    RecordingLink *link = [RecordingLink new];
    NSDictionary *driving = @{@"driving":@YES, @"highlight_session":@"26bd",
                              @"highlight_window":@(UINT32_MAX), @"highlight_owner":@(getpid())};
    CapsuleController *capsule = capsule_with(link, driving);
    NSTimer *sampling = [capsule valueForKey:@"guideTimer"];
    check(sampling.valid && ![capsule valueForKey:@"botPanel"], @"no decorated window without verified ownership");
    NSMutableDictionary *yield = [driving mutableCopy];
    yield[@"yielding"] = @YES;
    link.onMessage(view(yield));
    check(!sampling.valid && ![capsule valueForKey:@"guideTimer"], @"handoff stops the timer");
    link.onMessage(view(driving));
    sampling = [capsule valueForKey:@"guideTimer"];
    check(sampling.valid, @"return starts a fresh timer");
    link.onChange(NO);
    check(!sampling.valid, @"link loss stops sampling");
    link.onChange(YES);
    link.onMessage(view(driving));
    sampling = [capsule valueForKey:@"guideTimer"];
    [capsule capsuleToggledMicrophone];
    check(!sampling.valid && !capsule.model.driving, @"confirmed halt immediately clears visual tracking");
}

// Exercise native positioning and the controller without showing a window or taking the keyboard.
@interface TestToolbar : CapsulePanel
@property(nonatomic) BOOL ordered;
@end

@implementation TestToolbar
- (BOOL)isVisible { return self.ordered; }
- (void)orderFrontRegardless { self.ordered = YES; }
- (void)orderOut:(id)sender { (void)sender; self.ordered = NO; }
- (void)makeKeyWindow {}
- (BOOL)makeFirstResponder:(NSResponder *)responder { (void)responder; return YES; }
@end

static BOOL same_anchor(NSRect a, NSRect b) {
    return NSMinX(a) == NSMinX(b) && NSMaxY(a) == NSMaxY(b);
}

@interface GeometryController : CapsuleController
@property(nonatomic, copy) NSDictionary *windowInfo;
@end

@implementation GeometryController
- (NSDictionary *)windowInfoForTask:(CGWindowID)windowID {
    return windowID == UINT32_MAX ? self.windowInfo : nil;
}
@end

static void check_without_colored_cursor(void) {
    RecordingLink *link = [RecordingLink new];
    GeometryController *capsule = [[GeometryController alloc] initWithLink:link];
    TestToolbar *panel = [[TestToolbar alloc] initCapsule];
    [capsule setValue:panel forKey:@"panel"];
    panel.actions = capsule;
    [capsule start];
    link.onChange(YES);
    [panel showWithoutFocus];
    NSRect anchor = panel.frame;
    CGRect rect = NSRectToCGRect(anchor);
    rect.origin.y = NSMaxY(NSScreen.screens.firstObject.frame) - NSMaxY(anchor);
    NSDictionary *target = @{(id)kCGWindowNumber:@(UINT32_MAX), (id)kCGWindowOwnerPID:@(getpid()),
                             (id)kCGWindowIsOnscreen:@YES,
                             (id)kCGWindowBounds:CFBridgingRelease(CGRectCreateDictionaryRepresentation(rect))};
    NSMutableDictionary *active = [@{@"driving":@YES, @"highlight_session":@"26bd",
                                     @"highlight_window":@(UINT32_MAX), @"highlight_owner":@(getpid()),
                                     @"draw_guides":@YES} mutableCopy];
    link.onMessage(view(active));
    NSTimer *pointerTimer = [capsule valueForKey:@"guideTimer"];
    check(pointerTimer.valid && pointerTimer.timeInterval < .03, @"cursor timer runs when enabled");
    capsule.windowInfo = target;
    active[@"draw_guides"] = @NO;
    link.onMessage(view(active));
    NSTimer *avoidance = [capsule valueForKey:@"guideTimer"];
    check(!pointerTimer.valid && avoidance.valid && avoidance.timeInterval >= .12, @"geometry only, no cursor timer");
    check(!panel.visible && same_anchor(anchor,panel.frame), @"verified overlap hides even without colored cursor");
    check(![capsule valueForKey:@"guides"] && ![capsule valueForKey:@"botPanel"] &&
          ![capsule valueForKey:@"trailPanel"], @"disabled cursor creates no border, bot or trail");
    NSMutableDictionary *wrong = [target mutableCopy];
    wrong[(id)kCGWindowOwnerPID] = @(getpid()+1);
    capsule.windowInfo = wrong;
    [avoidance fire];
    check(panel.visible && same_anchor(anchor,panel.frame), @"a different owner cannot hide the toolbar");
    capsule.windowInfo = target;
    [avoidance fire];
    check(!panel.visible, @"geometry timer resumes avoidance without a server update");
    link.onMessage(view(@{}));
    check(!avoidance.valid && panel.visible && same_anchor(anchor,panel.frame), @"completion restores in place");
}

static void check_toolbar_overlap(void) {
    RecordingLink *link = [RecordingLink new];
    CapsuleController *capsule = capsule_with(link, @{});
    TestToolbar *panel = [[TestToolbar alloc] initCapsule];
    [capsule setValue:panel forKey:@"panel"];
    panel.actions = capsule;
    [panel showWithoutFocus];
    NSRect work = NSScreen.mainScreen.visibleFrame;
    [panel setFrameTopLeftPoint:NSMakePoint(NSMinX(work)+23, floor(NSMidY(work)))];
    NSRect dragged = panel.frame;
    NSDictionary *active = view(@{@"driving":@YES});
    link.onMessage(active);
    NSRect edge = NSMakeRect(NSMaxX(dragged), NSMidY(dragged), 40, 10);
    NSRect overlap = NSOffsetRect(edge,-2,0);
    [panel avoidTaskBounds:edge];
    check(panel.visible && same_anchor(dragged,panel.frame), @"edge contact leaves the toolbar alone");
    [panel avoidTaskBounds:overlap];
    [panel showWithoutFocus];
    check(!panel.visible && same_anchor(dragged,panel.frame), @"partial overlap hides without parking or reappearing");
    [panel avoidTaskBounds:edge];
    check(panel.visible && same_anchor(dragged,panel.frame), @"moving clear restores the user position");
    [panel avoidTaskBounds:overlap];
    [capsule pressed:CapsuleHotKeySummon];
    [panel avoidTaskBounds:overlap];
    check(panel.visible && same_anchor(dragged,panel.frame), @"explicit recall wins over repeated geometry samples");
    [panel giveFocusBack];
    [panel avoidTaskBounds:overlap];
    check(!panel.visible, @"returning focus permits temporary hiding again");
    link.onMessage(view(@{}));
    check(panel.visible && same_anchor(dragged,panel.frame), @"task completion returns the toolbar in place");
    link.onMessage(active);
    [panel avoidTaskBounds:overlap];
    link.onChange(NO);
    check(panel.visible && same_anchor(dragged,panel.frame), @"disconnect restores a temporarily hidden toolbar");
    link.onChange(YES);
    link.onMessage(active);
    [panel avoidTaskBounds:overlap];
    [capsule pressed:CapsuleHotKeyStopTask];
    check(panel.visible && same_anchor(dragged,panel.frame) && [link.posts.lastObject isEqual:@"/api/hyperdive/halt"],
          @"desktop stop restores the toolbar in place");
    link.onMessage(active);
    [panel avoidTaskBounds:overlap];
    link.onMessage(view(@{@"halted":@YES}));
    check(panel.visible && same_anchor(dragged,panel.frame), @"a reported desktop halt restores a temporarily hidden toolbar");
    link.onMessage(active);
    [panel avoidTaskBounds:overlap];
    [capsule capsulePressedHide];
    link.onMessage(view(@{}));
    link.onChange(NO);
    link.onChange(YES);
    link.onMessage(view(@{@"halted":@YES}));
    check(!panel.visible, @"manual hide survives completion, reconnect and a desktop halt");
    [capsule pressed:CapsuleHotKeySummon];
    check(panel.visible && same_anchor(dragged,panel.frame), @"summon restores the manually hidden toolbar at its anchor");
}

static void check_panel(void) {
    check_toolbar_overlap();
    check_without_colored_cursor();
    CapsulePanel *panel = [[CapsulePanel alloc] initCapsule];
    check((panel.styleMask & NSWindowStyleMaskNonactivatingPanel) != 0, @"non-activating");
    check(panel.canBecomeKeyWindow && !panel.canBecomeMainWindow, @"can take typing, never main");
    check(panel.becomesKeyOnlyIfNeeded && !panel.hidesOnDeactivate, @"clicks on buttons do not take focus");
    check(panel.level > NSFloatingWindowLevel, @"above other floating windows");
    check((panel.collectionBehavior & NSWindowCollectionBehaviorFullScreenAuxiliary) != 0, @"over full-screen apps");

    CapsuleModel *model = [CapsuleModel new];
    model.linked = YES;
    model.view = view(@{});
    [panel render:model];
    NSMutableArray<NSButton *> *barButtons = [NSMutableArray array];
    for (NSView *box in panel.contentView.subviews) {
        for (NSView *child in box.subviews) {
            if ([child isKindOfClass:NSButton.class] && !child.hidden) {
                [barButtons addObject:(NSButton *)child];
            }
        }
    }
    check(barButtons.count == 2, @"compact Skydive bar has exactly 2 visible buttons (hide + single morphing slot)");
    NSButton *slotBtn = nil;
    for (NSButton *b in barButtons) {
        if ([b.accessibilityLabel containsString:@"开始说话"]) slotBtn = b;
        check([b.accessibilityLabel containsString:@"开始说话"] || [b.accessibilityLabel containsString:@"隐藏胶囊"],
              @"only hide and microphone controls are present at rest");
    }
    check(slotBtn != nil && slotBtn.imagePosition == NSImageOnly && slotBtn.image != nil, @"idle slot button renders mic icon only");
    check(NSWidth(slotBtn.frame) == NSHeight(slotBtn.frame), @"slot button is circular");

    NSRect work = NSScreen.mainScreen.visibleFrame;
    [panel setFrameTopLeftPoint:NSMakePoint(round(NSMidX(work) - NSWidth(panel.frame)/2), NSMaxY(work)-10)];
    NSRect home = panel.frame;
    model.view = view(@{@"driving" : @YES});
    [panel render:model];
    check([slotBtn.accessibilityLabel containsString:@"停止 HyperDive"], @"driving morphs slot button label to stop HyperDive");
    check(NSContainsRect(work, panel.frame) && NSMinX(home)==NSMinX(panel.frame) && NSMaxY(home)==NSMaxY(panel.frame),
          @"starting a task without verified overlap never moves the toolbar");
    model.view = view(@{});
    [panel render:model];
    check(NSEqualRects(home,panel.frame), @"idle restores the original position");
    model.view = view(@{@"driving" : @YES});
    [panel render:model];
    NSPoint userPoint = NSMakePoint(NSMinX(work)+15, NSMidY(work));
    [panel setFrameTopLeftPoint:userPoint];
    [panel render:model];
    model.view = view(@{});
    [panel render:model];
    check(NSMinX(panel.frame)==userPoint.x && NSMaxY(panel.frame)==userPoint.y, @"the user's own movement always wins");
}

static void collect_texts(NSView *part, NSMutableArray<NSString *> *into) {
    for (NSString *text in @[ part.toolTip ?: @"", part.accessibilityLabel ?: @"" ]) [into addObject:text];
    if ([part isKindOfClass:NSButton.class]) {
        NSButton *button = (NSButton *)part;
        [into addObject:button.title];
        CGFloat spare = NSWidth(button.frame) - button.attributedTitle.size.width;
        check(button.imagePosition == NSImageOnly || spare >= 12, [@"room for the title " stringByAppendingString:button.title]);
    }
    if ([part isKindOfClass:NSTextField.class]) {
        NSTextField *field = (NSTextField *)part;
        NSAttributedString *hint = field.placeholderAttributedString;
        [into addObject:hint.string ?: @""];
        [into addObject:field.stringValue];
        check(hint.size.width <= NSWidth(field.frame) - 4, [@"room for the hint " stringByAppendingString:hint.string ?: @""]);
        check(![field.stringValue hasPrefix:@"…"], [@"room for the line " stringByAppendingString:field.stringValue]);
    }
    for (NSView *child in part.subviews) collect_texts(child, into);
}

static void check_english(void) {
    NSRegularExpression *chinese = [NSRegularExpression regularExpressionWithPattern:@"[\\u3000-\\u303f\\u4e00-\\u9fff\\uff00-\\uffef]" options:0 error:nil];
    NSArray<NSDictionary *> *states = @[
        @{}, @{@"phase" : @"asked"}, @{@"phase" : @"listening", @"cells" : @3}, @{@"phase" : @"finishing"}, @{@"waiting" : @YES},
        @{@"driving" : @YES}, @{@"halted" : @YES}, @{@"window" : @NO},
        @{@"yielding" : @YES, @"quota" : @"Claude\u00a072%\u00a0left · Codex\u00a045%\u00a0left · Antigravity\u00a088%\u00a0left"}
    ];
    NSMutableArray<NSString *> *texts = [NSMutableArray array];
    for (NSDictionary *state in states) {
        NSMutableDictionary *changes = [state mutableCopy];
        changes[@"lang"] = @"en";
        CapsuleModel *model = [CapsuleModel new];
        model.view = view(changes);
        CapsulePanel *panel = [[CapsulePanel alloc] initCapsule];
        NSMutableArray<CapsuleWords *> *notices = [NSMutableArray array];
        for (NSNumber *linked in @[ @NO, @YES ]) {
            model.linked = linked.boolValue;
            if (model.whyCannotTalk) [notices addObject:model.whyCannotTalk];
            if (model.whyCannotSend) [notices addObject:model.whyCannotSend];
            [panel render:model];
            collect_texts(panel.contentView, texts);
        }
        for (NSString *code in @[ @"no_window", @"text_length", @"window_silent" ]) [notices addObject:[CapsuleModel wordsForRefusal:code]];
        for (CapsuleWords *words in notices) {
            model.notice = words;
            [panel render:model];
            collect_texts(panel.contentView, texts);
        }
    }
    for (NSString *text in [NSSet setWithArray:texts]) {
        NSRange all = NSMakeRange(0, text.length);
        check([chinese numberOfMatchesInString:text options:0 range:all] == 0, [@"left in Chinese: " stringByAppendingString:text]);
    }
    check([texts containsObject:@"Speak or type a HyperDive task"] && [texts containsObject:@"Stop HyperDive (chat stays active)"], @"English is shown");

    RecordingLink *link = [RecordingLink new];
    CapsuleController *capsule = capsule_with(link, @{@"lang" : @"en"});
    [capsule capsuleEntered:@"hi"];
    link.onMessage(@{@"type" : @"said", @"id" : link.sent.lastObject[@"id"], @"ok" : @YES});
    check_text(capsule.model.line, @"HyperDive received your instruction.", @"a receipt in English");
    link.onMessage(view(@{}));
    check_text(capsule.model.line, @"已收到 HyperDive 指令。", @"back to Chinese");
}

static NSString *front_app(void) {
    char name[128] = "";
    FILE *pipe = popen("/usr/bin/lsappinfo front", "r");
    if (pipe && !fgets(name, sizeof name, pipe)) name[0] = 0;
    if (pipe) pclose(pipe);
    return @(name);
}

static void check_focus(void) {
    NSString *front = front_app();
    check(front.length > 0, @"the front app is known");
    RecordingLink *link = [RecordingLink new];
    CapsuleController *capsule = capsule_with(link, @{});
    CapsulePanel *panel = capsule.panel;
    [panel showWithoutFocus];
    settle(0.1);
    check(panel.visible && !panel.keyWindow, @"opening leaves the keyboard alone");

    [capsule pressed:CapsuleHotKeySummon];
    settle(0.1);
    check(panel.keyWindow && [front_app() isEqual:front], @"the hot key takes the keyboard and leaves the front app in front");
    NSTextView *editor = (NSTextView *)panel.firstResponder;
    check([editor isKindOfClass:NSTextView.class], @"the text field is ready for typing");
    [editor insertText:@"你好" replacementRange:NSMakeRange(NSNotFound, 0)];
    [editor doCommandBySelector:@selector(insertNewline:)];
    NSDictionary *said = link.sent.lastObject;
    check([said[@"type"] isEqual:@"say"] && [said[@"text"] isEqual:@"你好"], @"Return sends");
    check_text(panel.typedText, @"你好", @"the text stays until it is accepted");
    link.onMessage(@{@"type" : @"said", @"id" : said[@"id"], @"ok" : @YES});
    check_text(panel.typedText, @"", @"accepted text is cleared");

    [capsule pressed:CapsuleHotKeySummon];
    check([link.sent.lastObject isEqual:@{@"type" : @"mic", @"on" : @YES}], @"a second press starts the microphone");
    [(NSTextView *)panel.firstResponder doCommandBySelector:@selector(cancelOperation:)];
    settle(0.1);
    check(panel.visible && !panel.keyWindow, @"Escape gives the keyboard back and keeps the capsule");
    check([front_app() isEqual:front], @"the front app never changed");
    [capsule capsulePressedHide];
    [capsule pressed:CapsuleHotKeySummon];
    settle(0.1);
    check(panel.visible && panel.keyWindow, @"the hot key brings a hidden capsule back");
    [panel orderOut:nil];
}

static void render(NSString *folder) {
    NSString *longCaption = @"帮我看一下昨天那份报告里第三部分的结论，再对照最新的数据检查一遍，如果有出入就先列出来，不要直接改，等我确认以后再动，另外把图表的配色也统一一下";
    NSDictionary<NSString *, NSDictionary *> *states = @{
        @"1-idle" : @{},
        @"2-listening" : @{@"phase" : @"listening", @"cells" : @4, @"status" : @"正在听，直接说话即可。"},
        @"3-caption" : @{@"phase" : @"listening", @"cells" : @5, @"caption" : longCaption},
        @"4-halted" : @{@"halted" : @YES, @"quota" : @"Claude\u00a0剩\u00a072% · Codex\u00a0剩\u00a045% · Antigravity\u00a0剩\u00a088%"},
        @"5-yielding" : @{@"yielding" : @YES, @"driving" : @YES},
        @"6-error" : @{@"error" : @YES, @"status" : @"Studio 窗口没有回应，请点开它再试。"},
        @"7-driving" : @{@"driving" : @YES},
        @"en-1-idle" : @{@"lang" : @"en"},
        @"en-2-listening" : @{@"lang" : @"en", @"phase" : @"listening", @"cells" : @4, @"status" : @"Listening. Just speak."},
        @"en-4-halted" : @{@"lang" : @"en", @"halted" : @YES, @"quota" : @"Claude\u00a072%\u00a0left · Codex\u00a045%\u00a0left · Antigravity\u00a088%\u00a0left"},
        @"en-5-yielding" : @{@"lang" : @"en", @"yielding" : @YES, @"driving" : @YES},
        @"en-6-error" : @{@"lang" : @"en", @"error" : @YES, @"status" : @"The microphone is not on yet. Check whether the Studio window is asking for permission."},
        @"en-7-driving" : @{@"lang" : @"en", @"driving" : @YES},
        @"en-8-waiting" : @{@"lang" : @"en", @"waiting" : @YES},
    };
    for (NSAppearanceName look in @[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]) {
        for (NSString *name in states) {
            CapsuleModel *model = [CapsuleModel new];
            model.linked = YES;
            model.view = view(states[name]);
            CapsulePanel *panel = [[CapsulePanel alloc] initCapsule];
            panel.appearance = [NSAppearance appearanceNamed:look];
            [panel render:model];
            NSView *content = panel.contentView;
            [content layoutSubtreeIfNeeded];
            NSSize size = content.bounds.size;
            NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:(NSInteger)size.width * 2 pixelsHigh:(NSInteger)size.height * 2 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
            bitmap.size = size;
            [content cacheDisplayInRect:content.bounds toBitmapImageRep:bitmap];
            NSString *file = [NSString stringWithFormat:@"%@-%@.png", name, look == NSAppearanceNameAqua ? @"light" : @"dark"];
            [[bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}]
                writeToFile:[folder stringByAppendingPathComponent:file]
                 atomically:YES];
        }
    }
}

static void print_json(NSDictionary *value) {
    NSData *raw = [NSJSONSerialization dataWithJSONObject:value options:NSJSONWritingSortedKeys error:nil];
    fwrite(raw.bytes, 1, raw.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

static void drive(void) {
    CapsuleHandover *handover = [CapsuleHandover readFromStandardInput];
    if (!handover) exit(64);
    CapsuleLink *link = [[CapsuleLink alloc] initWithPort:handover.port token:handover.token];
    link.onChange = ^(BOOL up) { print_json(@{@"link" : @(up)}); };
    link.onMessage = ^(NSDictionary *message) { print_json(message); };
    [link start];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        char *line = NULL;
        size_t capacity = 0;
        while (getline(&line, &capacity, stdin) > 0) {
            NSData *raw = [NSData dataWithBytes:line length:strlen(line)];
            NSDictionary *command = [NSJSONSerialization JSONObjectWithData:raw options:0 error:nil];
            dispatch_async(dispatch_get_main_queue(), ^{
                if (command[@"send"]) [link send:command[@"send"]];
                if (command[@"ask"]) {
                    [link ask:command[@"ask"]
                         done:^(NSDictionary *answer, NSString *error) {
                             print_json(@{@"asked" : command[@"ask"], @"answer" : answer ?: @{}, @"error" : error ?: @""});
                         }];
                }
                if (command[@"post"]) {
                    [link post:command[@"post"]
                          body:command[@"body"] ?: @{}
                          done:^(NSString *error) { print_json(@{@"posted" : command[@"post"], @"error" : error ?: @""}); }];
                }
            });
        }
        exit(0);
    });
    [NSRunLoop.mainRunLoop run];
}

static void live(void) {
    pid_t parent = CapsuleParentArgument(NSProcessInfo.processInfo.arguments);
    if (!parent || ![CapsuleHandover readFromStandardInput]) exit(64);
    CapsuleExitWithParent(parent, ^{ exit(0); });
    printf("alive\n");
    fflush(stdout);
    [NSRunLoop.mainRunLoop run];
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        NSString *mode = argc > 1 ? @(argv[1]) : @"";
        if ([mode isEqualToString:@"drive"]) drive();
        if ([mode isEqualToString:@"live"]) live();
        NSApplication.sharedApplication.activationPolicy = NSApplicationActivationPolicyProhibited;
        if ([mode isEqualToString:@"render"] && argc == 3) {
            render(@(argv[2]));
            return 0;
        }
        if ([mode isEqualToString:@"focus"]) {
            NSApp.activationPolicy = NSApplicationActivationPolicyAccessory;
            [NSApp finishLaunching];
            check_focus();
            if (failures == 0) puts("focus checks passed");
            return failures == 0 ? 0 : 1;
        }
        if ([mode isEqualToString:@"pointer"]) {
            check_pointer();
            if (!failures) puts("capsule pointer checks passed");
            return failures == 0 ? 0 : 1;
        }
        if ([mode isEqualToString:@"panel"]) {
            check_panel();
            if (!failures) puts("capsule panel checks passed");
            return failures == 0 ? 0 : 1;
        }
        if (![mode isEqualToString:@"unit"]) return 64;
        check_model();
        check_pointer();
        check_panel();
        check_english();
        check_controller();
        check_hot_keys();
        if (failures == 0) puts("capsule checks passed");
    }
    return failures == 0 ? 0 : 1;
}
