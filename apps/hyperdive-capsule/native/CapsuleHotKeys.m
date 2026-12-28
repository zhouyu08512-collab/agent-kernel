#import "CapsuleHotKeys.h"
#import <Carbon/Carbon.h>

static const OSType kSignature = 'HDcp';

@implementation CapsuleHotKeys {
    EventHandlerRef _handler;
    EventHotKeyRef _keys[2];
    void (^_pressed)(CapsuleHotKey);
}

static OSStatus hot_key_pressed(EventHandlerCallRef next, EventRef event, void *context) {
    (void)next;
    EventHotKeyID pressed = {0};
    OSStatus status = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL, sizeof pressed, NULL, &pressed);
    CapsuleHotKeys *owner = (__bridge CapsuleHotKeys *)context;
    if (status != noErr || pressed.signature != kSignature || !owner->_pressed) return eventNotHandledErr;
    owner->_pressed((CapsuleHotKey)pressed.id);
    return noErr;
}

- (NSArray<NSString *> *)registerWithHandler:(void (^)(CapsuleHotKey))handler {
    [self unregister];
    _pressed = [handler copy];
    const EventTypeSpec kind = {kEventClassKeyboard, kEventHotKeyPressed};
    InstallEventHandler(GetApplicationEventTarget(), hot_key_pressed, 1, &kind, (__bridge void *)self, &_handler);

    const struct {
        UInt32 key, modifiers;
        CapsuleHotKey hotKey;
        const char *name;
    } wanted[2] = {
        {kVK_ANSI_D, cmdKey, CapsuleHotKeySummon, "⌘D"},
        {kVK_ANSI_Period, cmdKey | shiftKey, CapsuleHotKeyStopTask, "⇧⌘."},
    };
    NSMutableArray<NSString *> *taken = [NSMutableArray array];
    for (int i = 0; i < 2; i++) {
        EventHotKeyID hotKey = {kSignature, wanted[i].hotKey};
        OSStatus status = RegisterEventHotKey(wanted[i].key, wanted[i].modifiers, hotKey, GetApplicationEventTarget(), 0, &_keys[i]);
        if (status != noErr) [taken addObject:@(wanted[i].name)];
    }
    return taken;
}

- (void)unregister {
    for (int i = 0; i < 2; i++) {
        if (_keys[i]) UnregisterEventHotKey(_keys[i]);
        _keys[i] = NULL;
    }
    if (_handler) RemoveEventHandler(_handler);
    _handler = NULL;
    _pressed = nil;
}

- (void)dealloc {
    [self unregister];
}

@end
