#import "CapsuleLife.h"
#import <poll.h>
#import <unistd.h>

static const int kHandoverWaitMs = 3000;
static const size_t kHandoverMaxBytes = 1024;

@implementation CapsuleHandover

- (instancetype)initWithPort:(NSInteger)port token:(NSString *)token {
    if ((self = [super init])) {
        _port = port;
        _token = [token copy];
    }
    return self;
}

+ (instancetype)readFromStandardInput {
    NSMutableData *line = [NSMutableData data];
    char byte = 0;
    while (line.length < kHandoverMaxBytes) {
        struct pollfd input = {.fd = STDIN_FILENO, .events = POLLIN};
        if (poll(&input, 1, kHandoverWaitMs) != 1) return nil;
        if (read(STDIN_FILENO, &byte, 1) != 1) return nil;
        if (byte == '\n') break;
        [line appendBytes:&byte length:1];
    }
    id parsed = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
    if (![parsed isKindOfClass:NSDictionary.class]) return nil;
    id port = parsed[@"port"];
    id token = parsed[@"token"];
    if (![port isKindOfClass:NSNumber.class] || ![token isKindOfClass:NSString.class]) return nil;
    if ([port integerValue] < 1 || [port integerValue] > 65535 || [token length] == 0) return nil;
    return [[self alloc] initWithPort:[port integerValue] token:token];
}

@end

pid_t CapsuleParentArgument(NSArray<NSString *> *arguments) {
    NSUInteger at = [arguments indexOfObject:@"--parent-pid"];
    if (at == NSNotFound || at + 1 >= arguments.count) return 0;
    pid_t parent = arguments[at + 1].intValue;
    return parent > 1 && parent == getppid() ? parent : 0;
}

// OS-INVARIANT: the closed pipe covers a crash or kill -9 of the server at once; the parent check covers a pipe end leaked into another child.
void CapsuleExitWithParent(pid_t parent, dispatch_block_t leave) {
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        char sink[256];
        while (read(STDIN_FILENO, sink, sizeof sink) > 0) {
        }
        dispatch_async(dispatch_get_main_queue(), leave);
    });
    [NSTimer scheduledTimerWithTimeInterval:0.5
                                    repeats:YES
                                      block:^(NSTimer *timer) {
                                          if (getppid() == parent) return;
                                          [timer invalidate];
                                          leave();
                                      }];
}
