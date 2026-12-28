#import "CapsuleLink.h"

NSString *const CapsuleLinkOffline = @"offline";
static const NSTimeInterval kRetryAfter = 0.3;

@interface CapsuleLink () <NSURLSessionWebSocketDelegate>
@end

@implementation CapsuleLink {
    NSInteger _port;
    NSString *_token;
    NSURLSession *_live;
    NSURLSession *_calls;
    NSURLSessionWebSocketTask *_socket;
    BOOL _up;
}

- (instancetype)initWithPort:(NSInteger)port token:(NSString *)token {
    if ((self = [super init])) {
        _port = port;
        _token = [token copy];
        _live = [self sessionWithTimeout:DBL_MAX];
        _calls = [self sessionWithTimeout:5];
    }
    return self;
}

- (NSURLSession *)sessionWithTimeout:(NSTimeInterval)seconds {
    NSURLSessionConfiguration *config = NSURLSessionConfiguration.ephemeralSessionConfiguration;
    // Security invariant: a system-wide proxy must never see the loopback token.
    config.connectionProxyDictionary = @{};
    if (seconds < DBL_MAX) config.timeoutIntervalForRequest = seconds;
    return [NSURLSession sessionWithConfiguration:config delegate:self delegateQueue:NSOperationQueue.mainQueue];
}

- (NSMutableURLRequest *)request:(NSString *)scheme path:(NSString *)path {
    NSString *address = [NSString stringWithFormat:@"%@://127.0.0.1:%ld%@", scheme, (long)_port, path];
    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:address]];
    [request setValue:[@"Bearer " stringByAppendingString:_token] forHTTPHeaderField:@"Authorization"];
    return request;
}

- (void)start {
    NSURLSessionWebSocketTask *socket =
        [_live webSocketTaskWithRequest:[self request:@"ws" path:@"/api/capsule/link?role=capsule"]];
    _socket = socket;
    [socket resume];
    [self receiveFrom:socket];
}

- (void)receiveFrom:(NSURLSessionWebSocketTask *)socket {
    __weak typeof(self) weakSelf = self;
    [socket receiveMessageWithCompletionHandler:^(NSURLSessionWebSocketMessage *message, NSError *error) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [weakSelf socket:socket got:message error:error];
        });
    }];
}

- (void)socket:(NSURLSessionWebSocketTask *)socket
           got:(NSURLSessionWebSocketMessage *)message
         error:(NSError *)error {
    if (socket != _socket) return;
    if (error) {
        [self setUp:NO];
        [socket cancel];
        _socket = nil;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(kRetryAfter * NSEC_PER_SEC)), dispatch_get_main_queue(),
                       ^{ [self start]; });
        return;
    }
    [self setUp:YES];
    NSData *raw = [message.string dataUsingEncoding:NSUTF8StringEncoding];
    id parsed = raw ? [NSJSONSerialization JSONObjectWithData:raw options:0 error:nil] : nil;
    if ([parsed isKindOfClass:NSDictionary.class] && self.onMessage) self.onMessage(parsed);
    [self receiveFrom:socket];
}

- (void)setUp:(BOOL)up {
    if (_up == up) return;
    _up = up;
    if (self.onChange) self.onChange(up);
}

- (void)send:(NSDictionary *)message {
    NSData *raw = [NSJSONSerialization dataWithJSONObject:message options:0 error:nil];
    NSString *line = [[NSString alloc] initWithData:raw encoding:NSUTF8StringEncoding];
    [_socket sendMessage:[[NSURLSessionWebSocketMessage alloc] initWithString:line]
        completionHandler:^(NSError *error) { (void)error; }];
}

- (void)post:(NSString *)path body:(NSDictionary *)body done:(void (^)(NSString *))done {
    [self call:path
          body:body
          done:^(NSDictionary *answer, NSString *error) {
              (void)answer;
              if (done) done(error);
          }];
}

- (void)ask:(NSString *)path done:(void (^)(NSDictionary *, NSString *))done {
    [self call:path body:@{} done:done];
}

- (void)call:(NSString *)path body:(NSDictionary *)body done:(void (^)(NSDictionary *, NSString *))done {
    NSMutableURLRequest *request = [self request:@"http" path:path];
    request.HTTPMethod = @"POST";
    request.HTTPBody = [NSJSONSerialization dataWithJSONObject:body options:0 error:nil];
    [request setValue:@"application/json" forHTTPHeaderField:@"Content-Type"];
    [[_calls dataTaskWithRequest:request
               completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
                   if (error) {
                       done(nil, CapsuleLinkOffline);
                       return;
                   }
                   NSInteger status = ((NSHTTPURLResponse *)response).statusCode;
                   id reply = data.length > 0 ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
                   if (![reply isKindOfClass:NSDictionary.class]) reply = nil;
                   if (status >= 200 && status < 300) {
                       done(reply, nil);
                       return;
                   }
                   id code = reply[@"error"];
                   done(nil, [code isKindOfClass:NSString.class] ? code : [NSString stringWithFormat:@"HTTP %ld", (long)status]);
               }] resume];
}

@end
