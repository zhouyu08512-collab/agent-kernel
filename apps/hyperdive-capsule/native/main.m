#import "CapsuleController.h"
#import "CapsuleLife.h"

@interface CapsuleAppDelegate : NSObject <NSApplicationDelegate>
@property(nonatomic, weak) CapsuleController *capsule;
@end

@implementation CapsuleAppDelegate

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    (void)sender;
    (void)flag;
    [self.capsule.panel showAndFocus];
    return YES;
}

@end

static NSMenu *edit_menu(void) {
    NSMenu *edit = [[NSMenu alloc] initWithTitle:@"编辑"];
    [edit addItemWithTitle:@"撤销" action:@selector(undo:) keyEquivalent:@"z"];
    [edit addItemWithTitle:@"剪切" action:@selector(cut:) keyEquivalent:@"x"];
    [edit addItemWithTitle:@"拷贝" action:@selector(copy:) keyEquivalent:@"c"];
    [edit addItemWithTitle:@"粘贴" action:@selector(paste:) keyEquivalent:@"v"];
    [edit addItemWithTitle:@"全选" action:@selector(selectAll:) keyEquivalent:@"a"];
    NSMenuItem *holder = [NSMenuItem new];
    holder.submenu = edit;
    NSMenu *menu = [NSMenu new];
    [menu addItem:[NSMenuItem new]];
    [menu addItem:holder];
    return menu;
}

int main(void) {
    @autoreleasepool {
        pid_t parent = CapsuleParentArgument(NSProcessInfo.processInfo.arguments);
        CapsuleHandover *handover = parent ? [CapsuleHandover readFromStandardInput] : nil;
        if (!handover) return 64;

        // Phase J5: Standalone Dock app icon while HyperDive is enabled; exits cleanly when disabled or Studio quits.
        NSApplication *app = NSApplication.sharedApplication;
        app.activationPolicy = NSApplicationActivationPolicyRegular;
        app.mainMenu = edit_menu();

        CapsuleLink *link = [[CapsuleLink alloc] initWithPort:handover.port token:handover.token];
        CapsuleController *capsule = [[CapsuleController alloc] initWithLink:link];
        CapsuleAppDelegate *delegate = [CapsuleAppDelegate new];
        delegate.capsule = capsule;
        app.delegate = delegate;

        CapsuleHotKeys *keys = [CapsuleHotKeys new];
        CapsuleExitWithParent(parent, ^{
            [keys unregister];
            [capsule.panel orderOut:nil];
            exit(0);
        });
        [capsule start];
        [capsule.panel showWithoutFocus];
        NSArray<NSString *> *taken = [keys registerWithHandler:^(CapsuleHotKey key) { [capsule pressed:key]; }];
        if (taken.count > 0) {
            [capsule showNotice:CapsuleSay([NSString stringWithFormat:@"快捷键 %@ 已被其他程序占用。", [taken componentsJoinedByString:@"、"]],
                                           [NSString stringWithFormat:@"Another app is using the shortcut %@.", [taken componentsJoinedByString:@", "]])
                        isError:YES];
        }
        [app run];
    }
    return 0;
}
