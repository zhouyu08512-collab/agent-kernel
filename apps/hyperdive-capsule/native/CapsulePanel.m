#import "CapsulePanel.h"

// Phase J5 (OpenAI Skydive compact frosted pill):
// Compact 360px bar with outer left dismiss 'x', clean input field, subtle 5-dot wave when active,
// and a SINGLE morphing right circular button (Idle = light-gray mic <-> Listening/Driving = dark circle stop square).
static const CGFloat kWidth = 360;
static const CGFloat kBarHeight = 46;
static const CGFloat kLineGap = 6;
static const CGFloat kLinePadding = 9;
static const CGFloat kLineMaxText = 36;
static const CGFloat kTopMargin = 10;
static const NSInteger kLevelDots = 5;

static NSColor *error_text(void) {
    return [NSColor colorWithName:nil
                  dynamicProvider:^NSColor *(NSAppearance *look) {
                      NSAppearanceName base = [look bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]];
                      BOOL dark = [base isEqualToString:NSAppearanceNameDarkAqua];
                      return dark ? [NSColor colorWithSRGBRed:1 green:0.55 blue:0.51 alpha:1]
                                  : [NSColor colorWithSRGBRed:0.76 green:0.11 blue:0.11 alpha:1];
                  }];
}

@interface CapsuleBox : NSView
@end

@implementation CapsuleBox

- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    CGFloat radius = MIN(NSHeight(self.bounds) / 2, 23);
    NSBezierPath *shape = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds, 0.5, 0.5) xRadius:radius yRadius:radius];
    [[NSColor.windowBackgroundColor colorWithAlphaComponent:0.96] setFill];
    [shape fill];
    [[NSColor.separatorColor colorWithAlphaComponent:0.7] setStroke];
    [shape stroke];
}

@end

@interface CapsuleButton : NSButton
@property(nonatomic, strong, nullable) NSColor *fill;
@end

@implementation CapsuleButton

- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    (void)event;
    return YES;
}

- (void)drawRect:(NSRect)dirty {
    CGFloat radius = NSHeight(self.bounds) / 2;
    if (self.fill) {
        [[self.fill colorWithAlphaComponent:self.isHighlighted ? 0.72 : self.fill.alphaComponent] setFill];
        [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:radius yRadius:radius] fill];
    }
    [super drawRect:dirty];
}

@end

@interface CapsuleLevel : NSView
@property(nonatomic) NSInteger cells;
@property(nonatomic) BOOL pulsing;
@end

@implementation CapsuleLevel

- (void)setCells:(NSInteger)cells {
    if (_cells == cells) return;
    _cells = cells;
    self.needsDisplay = YES;
    self.accessibilityValue = @(cells);
}

- (void)setPulsing:(BOOL)pulsing {
    if (_pulsing == pulsing) return;
    _pulsing = pulsing;
    self.needsDisplay = YES;
}

- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    CGFloat step = NSWidth(self.bounds) / kLevelDots;
    NSInteger activeDots = self.pulsing ? kLevelDots : MAX(1, MIN(kLevelDots, (self.cells * kLevelDots + 5) / 6));
    for (NSInteger i = 0; i < kLevelDots; i++) {
        BOOL lit = self.pulsing ? (i % 2 == 0) : (i < activeDots);
        CGFloat d = lit ? 4.5 : 3.2;
        NSRect dot = NSMakeRect(i * step + (step - d) / 2, (NSHeight(self.bounds) - d) / 2, d, d);
        [(lit ? NSColor.labelColor : NSColor.tertiaryLabelColor) setFill];
        [[NSBezierPath bezierPathWithOvalInRect:dot] fill];
    }
}

@end

@interface CapsulePanel () <NSTextFieldDelegate>
@end

@implementation CapsulePanel {
    CapsuleBox *_bar;
    CapsuleBox *_lineBox;
    NSTextField *_input;
    NSTextField *_line;
    CapsuleLevel *_level;
    CapsuleButton *_slot;
    CapsuleButton *_hide;
    BOOL _positioned, _hiddenByUser, _hiddenForTask, _summoned;
}

- (instancetype)initCapsule {
    self = [super initWithContentRect:NSMakeRect(0, 0, kWidth, kBarHeight)
                            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                              backing:NSBackingStoreBuffered
                                defer:YES];
    if (!self) return nil;
    self.title = @"HyperDive";
    self.level = NSStatusWindowLevel;
    self.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary |
                              NSWindowCollectionBehaviorIgnoresCycle;
    self.becomesKeyOnlyIfNeeded = YES;
    self.hidesOnDeactivate = NO;
    self.releasedWhenClosed = NO;
    self.opaque = NO;
    self.backgroundColor = NSColor.clearColor;
    self.hasShadow = YES;
    self.movableByWindowBackground = YES;
    [self buildBar];
    [self buildLine];
    return self;
}

- (BOOL)canBecomeKeyWindow {
    return YES;
}

- (BOOL)canBecomeMainWindow {
    return NO;
}

- (CapsuleBox *)addBox {
    CapsuleBox *box = [[CapsuleBox alloc] initWithFrame:NSZeroRect];
    [self.contentView addSubview:box];
    return box;
}

- (CapsuleButton *)buttonIn:(NSView *)box action:(SEL)action {
    CapsuleButton *button = [[CapsuleButton alloc] initWithFrame:NSZeroRect];
    button.bordered = NO;
    button.title = @"";
    button.imagePosition = NSImageOnly;
    button.target = self;
    button.action = action;
    [box addSubview:button];
    return button;
}

- (void)setLabel:(NSString *)label on:(CapsuleButton *)button {
    button.toolTip = label;
    button.accessibilityLabel = label;
}

- (void)setSymbol:(NSString *)name tint:(NSColor *)tint on:(CapsuleButton *)button {
    NSImageSymbolConfiguration *size = [NSImageSymbolConfiguration configurationWithPointSize:13 weight:NSFontWeightSemibold];
    button.image = [[NSImage imageWithSystemSymbolName:name accessibilityDescription:nil] imageWithSymbolConfiguration:size];
    button.contentTintColor = tint;
}

- (void)buildBar {
    _bar = [self addBox];
    _hide = [self buttonIn:_bar action:@selector(hidePressed)];
    _hide.frame = NSMakeRect(10, 11, 24, 24);
    [self setSymbol:@"xmark" tint:NSColor.secondaryLabelColor on:_hide];

    // One circular button switches between microphone and task stop.
    _slot = [self buttonIn:_bar action:@selector(slotPressed)];
    _slot.frame = NSMakeRect(kWidth - 40, 7, 32, 32);

    _level = [[CapsuleLevel alloc] initWithFrame:NSMakeRect(kWidth - 82, 13, 36, 20)];
    _level.accessibilityElement = YES;
    _level.accessibilityRole = NSAccessibilityLevelIndicatorRole;
    [_bar addSubview:_level];

    _input = [[NSTextField alloc] initWithFrame:NSZeroRect];
    _input.bordered = NO;
    _input.drawsBackground = NO;
    _input.focusRingType = NSFocusRingTypeNone;
    _input.font = [NSFont systemFontOfSize:14];
    _input.usesSingleLineMode = YES;
    _input.cell.scrollable = YES;
    _input.delegate = self;
    [_bar addSubview:_input];
}

- (void)buildLine {
    _lineBox = [self addBox];
    _line = [NSTextField wrappingLabelWithString:@""];
    _line.font = [NSFont systemFontOfSize:13];
    _line.selectable = NO;
    _line.maximumNumberOfLines = 2;
    _line.cell.truncatesLastVisibleLine = YES;
    [_lineBox addSubview:_line];
}

- (NSString *)typedText {
    return _input.stringValue;
}

- (void)render:(CapsuleModel *)model {
    BOOL showDots = model.listening || model.driving;
    _level.hidden = !showDots;
    _level.pulsing = model.driving && !model.listening;
    _level.cells = model.cells;
    CGFloat inputRight = NSMinX(showDots ? _level.frame : _slot.frame) - 8;
    _input.frame = NSMakeRect(40, 12, MAX(120, inputRight - 40), 22);
    _input.placeholderAttributedString =
        [[NSAttributedString alloc] initWithString:model.placeholder
                                        attributes:@{NSForegroundColorAttributeName : NSColor.secondaryLabelColor, NSFontAttributeName : _input.font}];
    [self renderLabels:model];
    [self renderSlot:model];
    [self renderLine:model];
}

- (void)renderLabels:(CapsuleModel *)model {
    [self setLabel:[model text:CapsuleSay(@"隐藏胶囊，点击程序坞图标或按快捷键可重新呼出", @"Hide capsule. Click the Dock icon or press the shortcut to reopen")] on:_hide];
    _level.accessibilityLabel = [model text:model.driving ? CapsuleSay(@"正在执行桌面任务", @"Running desktop task") : CapsuleSay(@"麦克风音量", @"Microphone level")];
    _input.accessibilityLabel = [model text:CapsuleSay(@"发给 HyperDive", @"Send to HyperDive")];
}

- (void)renderSlot:(CapsuleModel *)model {
    CapsuleSlot slot = model.slot;
    BOOL stop = slot == CapsuleSlotStop;
    CapsuleWords *label = stop
                              ? (model.driving ? CapsuleSay(@"停止 HyperDive（不影响普通聊天）", @"Stop HyperDive (chat stays active)")
                                               : CapsuleSay(@"结束说话", @"Stop talking"))
                              : slot == CapsuleSlotBusy ? CapsuleSay(@"正在识别最后一句", @"Working out the last sentence")
                                                        : CapsuleSay(@"开始说话", @"Start talking");
    _slot.enabled = slot != CapsuleSlotBusy;
    _slot.fill = stop ? NSColor.labelColor : NSColor.quaternaryLabelColor;
    [self setLabel:[model text:label] on:_slot];
    NSString *symbol = stop ? @"stop.fill" : slot == CapsuleSlotBusy ? @"ellipsis" : @"mic.fill";
    [self setSymbol:symbol tint:stop ? NSColor.windowBackgroundColor : NSColor.labelColor on:_slot];
}

- (void)renderLine:(CapsuleModel *)model {
    NSString *text = model.line;
    CGFloat lineHeight = 0;
    _lineBox.hidden = text.length == 0;
    if (text.length > 0) {
        CGFloat width = kWidth - 32;
        _line.stringValue = [self newestWordsOf:text width:width];
        _line.textColor = model.lineIsError ? error_text() : NSColor.labelColor;
        CGFloat height = MIN(kLineMaxText, ceil([_line.cell cellSizeForBounds:NSMakeRect(0, 0, width, 1000)].height));
        lineHeight = height + kLinePadding * 2;
        _line.frame = NSMakeRect(16, (lineHeight - height) / 2, width, height);
    }
    [self resizeForLine:lineHeight];
}

- (NSString *)newestWordsOf:(NSString *)text width:(CGFloat)width {
    NSDictionary *attributes = @{NSFontAttributeName : _line.font};
    NSString *shown = text;
    while (shown.length > 8 &&
           ceil([shown boundingRectWithSize:NSMakeSize(width - 4, 1000)
                                    options:NSStringDrawingUsesLineFragmentOrigin
                                 attributes:attributes]
                    .size.height) > kLineMaxText) {
        NSRange cut = [text rangeOfComposedCharacterSequenceAtIndex:text.length - shown.length + 5];
        shown = [@"…" stringByAppendingString:[text substringFromIndex:NSMaxRange(cut)]];
    }
    return shown;
}

- (void)resizeForLine:(CGFloat)lineHeight {
    CGFloat total = kBarHeight + (lineHeight > 0 ? kLineGap + lineHeight : 0);
    NSRect frame = self.frame;
    CGFloat top = NSMaxY(frame);
    if (NSHeight(frame) != total) {
        [self setFrame:NSMakeRect(NSMinX(frame), top - total, kWidth, total) display:NO];
    }
    _bar.frame = NSMakeRect(0, total - kBarHeight, kWidth, kBarHeight);
    _lineBox.frame = NSMakeRect(0, 0, kWidth, lineHeight);
    [self invalidateShadow];
    self.viewsNeedDisplay = YES;
}

- (void)placeAtTopCenter {
    NSRect area = (NSScreen.mainScreen ?: NSScreen.screens.firstObject).visibleFrame;
    NSSize size = self.frame.size;
    [self setFrameOrigin:NSMakePoint(round(NSMidX(area) - size.width / 2), NSMaxY(area) - kTopMargin - size.height)];
}

- (BOOL)barReachable {
    NSRect frame = self.frame;
    NSRect bar = NSMakeRect(NSMinX(frame), NSMaxY(frame) - kBarHeight, NSWidth(frame), kBarHeight);
    for (NSScreen *screen in NSScreen.screens) {
        if (NSIntersectsRect(screen.visibleFrame, bar)) return YES;
    }
    return NO;
}

- (void)avoidTaskBounds:(NSRect)bounds {
    if (!NSIsEmptyRect(bounds) && NSIntersectsRect(self.frame, bounds)) {
        if (self.visible && !self.keyWindow && !_summoned && !_hiddenByUser) {
            _hiddenForTask = YES;
            [self orderOut:nil];
        }
        return;
    }
    _summoned = NO;
    if (_hiddenForTask) {
        _hiddenForTask = NO;
        [self showWithoutFocus];
    }
}

- (void)hideByUser {
    _hiddenByUser = YES;
    _hiddenForTask = NO;
    _summoned = NO;
    [self orderOut:nil];
}

- (void)showWithoutFocus {
    if (_hiddenByUser || _hiddenForTask) return;
    if (!_positioned || ![self barReachable]) [self placeAtTopCenter];
    _positioned = YES;
    [self orderFrontRegardless];
}

- (void)showAndFocus {
    _summoned = YES;
    _hiddenByUser = NO;
    _hiddenForTask = NO;
    [self showWithoutFocus];
    [self makeKeyWindow];
    [self makeFirstResponder:_input];
}

- (void)resignKeyWindow {
    _summoned = NO;
    [super resignKeyWindow];
}

- (void)giveFocusBack {
    _summoned = NO;
    if (!self.visible) return;
    [self makeFirstResponder:nil];
    [self orderOut:nil];
    [self orderFrontRegardless];
}

- (void)clearTyped:(NSString *)sent {
    if ([_input.stringValue isEqualToString:sent]) _input.stringValue = @"";
}

- (BOOL)control:(NSControl *)control textView:(NSTextView *)textView doCommandBySelector:(SEL)command {
    (void)control;
    (void)textView;
    if (command == @selector(insertNewline:)) {
        NSString *text = [_input.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (text.length > 0) [self.actions capsuleEntered:_input.stringValue];
        return YES;
    }
    if (command == @selector(cancelOperation:)) {
        [self giveFocusBack];
        return YES;
    }
    return NO;
}

- (void)hidePressed {
    [self.actions capsulePressedHide];
}

- (void)slotPressed {
    [self.actions capsuleToggledMicrophone];
}

@end
