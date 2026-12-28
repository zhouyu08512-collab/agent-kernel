#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

static const CGFloat kWidth = 1280;
static const CGFloat kHeight = 800;
static const NSTimeInterval kDeadline = 12;
static const NSTimeInterval kSettle = 0.7;

static NSString *gRules = nil;

// OS-INVARIANT: WebKit stops animation frames in a window nobody can see, so a page drawn in a frame callback would look blank; timers keep running.
static NSString *const kFrames =
    @"window.requestAnimationFrame=f=>setTimeout(()=>f(performance.now()),16);window.cancelAnimationFrame=clearTimeout;";

static void finish(NSDictionary *answer) {
  if (gRules) [NSFileManager.defaultManager removeItemAtPath:gRules error:nil];
  NSData *line = [NSJSONSerialization dataWithJSONObject:answer options:0 error:nil];
  fwrite(line.bytes, 1, line.length, stdout);
  fputc('\n', stdout);
  fflush(stdout);
  exit(0);
}

static void fail(NSString *reason) { finish(@{@"status" : reason}); }

static void answerWithImage(NSImage *image) {
  CGImageRef cg = [image CGImageForProposedRect:NULL context:nil hints:nil];
  CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGContextRef ctx = CGBitmapContextCreate(NULL, (size_t)kWidth, (size_t)kHeight, 8, 0, space,
                                           (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
  CGColorSpaceRelease(space);
  if (!cg || !ctx) fail(@"snapshot_failed");
  CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
  CGContextDrawImage(ctx, CGRectMake(0, 0, kWidth, kHeight), cg);
  CGImageRef flat = CGBitmapContextCreateImage(ctx);
  NSData *png = [[[NSBitmapImageRep alloc] initWithCGImage:flat] representationUsingType:NSBitmapImageFileTypePNG
                                                                              properties:@{}];
  if (!png) fail(@"snapshot_failed");
  finish(@{@"status" : @"ok", @"png" : [png base64EncodedStringWithOptions:0]});
}

@interface Snapper : NSObject <WKNavigationDelegate>
@property(nonatomic) NSURL *page;
@property(nonatomic) BOOL settled;
@end

@implementation Snapper

- (BOOL)staysOnPage:(NSURL *)url {
  return [url.host isEqualToString:self.page.host] && [url.scheme isEqualToString:self.page.scheme] &&
         (url.port ?: @80).intValue == (self.page.port ?: @80).intValue;
}

// Security invariant: the main page never leaves the local address it was given; Studio only asked for a picture of that page.
- (void)webView:(WKWebView *)view
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
  BOOL main = action.targetFrame == nil || action.targetFrame.isMainFrame;
  if (main && ![self staysOnPage:action.request.URL]) {
    decide(WKNavigationActionPolicyCancel);
    if (action.targetFrame.isMainFrame) fail(@"left_page");
    return;
  }
  decide(WKNavigationActionPolicyAllow);
}

- (void)webView:(WKWebView *)view
    decidePolicyForNavigationResponse:(WKNavigationResponse *)response
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
  NSHTTPURLResponse *http = (NSHTTPURLResponse *)response.response;
  BOOL bad = [http isKindOfClass:NSHTTPURLResponse.class] && http.statusCode >= 400;
  if (response.isForMainFrame && (bad || !response.canShowMIMEType)) fail(@"load_failed");
  decide(response.canShowMIMEType ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}

- (void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)navigation {
  if (self.settled) return;
  self.settled = YES;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(kSettle * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
    WKSnapshotConfiguration *shot = [WKSnapshotConfiguration new];
    shot.rect = CGRectMake(0, 0, kWidth, kHeight);
    [view takeSnapshotWithConfiguration:shot
                      completionHandler:^(NSImage *image, NSError *error) {
                        if (!image || error) fail(@"snapshot_failed");
                        answerWithImage(image);
                      }];
  });
}

- (void)webView:(WKWebView *)view
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  fail(@"load_failed");
}

- (void)webView:(WKWebView *)view didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
  if (!self.settled) fail(@"load_failed");
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)view {
  fail(@"page_crashed");
}

@end

static BOOL isLocal(NSURL *url) {
  return [url.scheme isEqualToString:@"http"] && !url.user && !url.password &&
         [@[ @"127.0.0.1", @"localhost", @"::1" ] containsObject:url.host ?: @""];
}

int main(int argc, const char *argv[]) {
  @autoreleasepool {
    NSURL *page = argc == 3 ? [NSURL URLWithString:@(argv[1])] : nil;
    int blocked = argc == 3 ? atoi(argv[2]) : 0;
    if (!page || !isLocal(page) || blocked < 0 || blocked > 65535 || (blocked && page.port.intValue == blocked)) {
      fail(@"refused");
    }
    [NSApplication sharedApplication];
    // OS-INVARIANT: a prohibited app has no Dock icon and can never take focus from the person.
    [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(kDeadline * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
      fail(@"timeout");
    });

    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    config.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeAll;
    config.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    [config.userContentController
        addUserScript:[[WKUserScript alloc] initWithSource:kFrames
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:NO]];
    Snapper *snapper = [Snapper new];
    snapper.page = page;
    NSRect frame = NSMakeRect(0, 0, kWidth, kHeight);
    __block NSWindow *window = nil;

    gRules = [NSTemporaryDirectory() stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    WKContentRuleListStore *store = [WKContentRuleListStore storeWithURL:[NSURL fileURLWithPath:gRules isDirectory:YES]];
    // Security invariant: a checked page can never reach Studio's own control port, whatever name it uses for this Mac.
    NSString *rules = [NSString
        stringWithFormat:@"[{\"trigger\":{\"url-filter\":\"^[a-z]+://[^/]*:%d/\"},\"action\":{\"type\":\"block\"}}]", blocked];
    [store compileContentRuleListForIdentifier:@"control-port"
                        encodedContentRuleList:rules
                             completionHandler:^(WKContentRuleList *list, NSError *error) {
                               if (!list || error) fail(@"snapshot_failed");
                               [config.userContentController addContentRuleList:list];
                               WKWebView *view = [[WKWebView alloc] initWithFrame:frame configuration:config];
                               view.navigationDelegate = snapper;
                               window = [[NSWindow alloc] initWithContentRect:frame
                                                                    styleMask:NSWindowStyleMaskBorderless
                                                                      backing:NSBackingStoreBuffered
                                                                        defer:NO];
                               window.contentView = view;
                               [view loadRequest:[NSURLRequest requestWithURL:page]];
                             }];
    [NSApp run];
  }
  return 0;
}
