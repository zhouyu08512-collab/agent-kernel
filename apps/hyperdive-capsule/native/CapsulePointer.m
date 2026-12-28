#import "CapsulePointer.h"

static const NSTimeInterval kHold = 0.26;
static const NSTimeInterval kTail = 0.22;
static const CGFloat kReach = 108;
static const CGFloat kSide = 40;
typedef NS_ENUM(NSUInteger, BotPose) { BotReady, BotPress, BotHold };
typedef struct { NSPoint point; NSTimeInterval time; } TrailPoint;

static NSColor *ice(CGFloat r, CGFloat g, CGFloat b, CGFloat alpha) {
    return [NSColor colorWithSRGBRed:r green:g blue:b alpha:alpha];
}

static NSBezierPath *roundBox(CGFloat x, CGFloat y, CGFloat width, CGFloat height, CGFloat radius) {
    return [NSBezierPath bezierPathWithRoundedRect:NSMakeRect(x,y,width,height) xRadius:radius yRadius:radius];
}

static NSImage *drawBot(BotPose pose) {
    return [NSImage imageWithSize:NSMakeSize(kSide,kSide) flipped:NO drawingHandler:^BOOL(NSRect rect) {
        [NSGraphicsContext saveGraphicsState];
        NSAffineTransform *t = [NSAffineTransform transform];
        [t translateXBy:NSMidX(rect) yBy:NSMidY(rect)];
        [t rotateByDegrees:pose == BotHold ? 4 : 8];
        [t concat];
        NSColor *glow = ice(.25,.76,1,.32);
        [[[NSGradient alloc] initWithStartingColor:glow endingColor:[glow colorWithAlphaComponent:0]]
            drawFromCenter:NSZeroPoint radius:7 toCenter:NSZeroPoint radius:20 options:0];
        if (pose == BotHold) {
            NSBezierPath *ring = roundBox(-16,-14,32,28,11);
            ring.lineWidth = 1.35;
            [ice(.16,.69,1,.88) setStroke];
            [ring stroke];
        }
        if (pose != BotReady) {
            NSAffineTransform *press = [NSAffineTransform transform];
            [press scaleXBy:.93 yBy:.88];
            [press concat];
        }
        NSBezierPath *shell = roundBox(-14,-12,28,24,8.8);
        [[[NSGradient alloc] initWithStartingColor:ice(.56,.9,1,.94) endingColor:ice(.43,.69,1,.95)]
            drawInBezierPath:shell angle:-80];
        [ice(.92,.99,1,.94) setStroke];
        shell.lineWidth = .85;
        [shell stroke];
        [ice(.07,.22,.36,1) setFill];
        [roundBox(-9.1,-5.05,17.4,10.4,5) fill];
        [ice(.86,1,1,1) set];
        for (NSInteger i = -1; i <= 1; i+=2) {
            CGFloat x = i * 3.2 - .85;
            if (pose == BotReady) {
                [roundBox(x-1.06,-1.78,2.12,4.15,1.06) fill];
            } else {
                NSBezierPath *eye = [NSBezierPath bezierPath];
                eye.lineWidth = 1.38;
                eye.lineCapStyle = NSLineCapStyleRound;
                [eye moveToPoint:NSMakePoint(x-1.45,-.35)];
                [eye curveToPoint:NSMakePoint(x+1.45,-.35)
                    controlPoint1:NSMakePoint(x-.7,1.24) controlPoint2:NSMakePoint(x+.7,1.24)];
                [eye stroke];
            }
        }
        [NSGraphicsContext restoreGraphicsState];
        return YES;
    }];
}

@implementation CapsulePointer {
    NSArray<NSImage *> *_poses;
    TrailPoint _path[18];
    NSUInteger _count;
    BOOL _tracking, _down;
    uint32_t _presses;
    NSTimeInterval _began, _flashUntil;
}

- (instancetype)init {
    if ((self = [super init])) {
        _poses = @[drawBot(BotReady),drawBot(BotPress),drawBot(BotHold)];
        [self reset];
    }
    return self;
}

- (void)reset {
    _count = 0;
    _tracking = _down = NO;
    _began = _flashUntil = 0;
    _bot = _poses[BotReady];
    _botFrame = _trailFrame = NSZeroRect;
    _trail = nil;
}

- (void)sample:(NSPoint)point inRect:(NSRect)bounds down:(BOOL)down
    presses:(uint32_t)presses time:(NSTimeInterval)now {
    if (!NSPointInRect(point,bounds) || NSWidth(bounds)<kSide || NSHeight(bounds)<kSide) {
        [self reset];
        return;
    }
    CGFloat x = point.x+6, y = point.y-36;
    if (x+kSide > NSMaxX(bounds)) x = point.x-6-kSide;
    y = MAX(NSMinY(bounds),MIN(y,NSMaxY(bounds)-kSide));
    _botFrame = NSMakeRect(round(x),round(y),kSide,kSide);
    if (!NSContainsRect(bounds,_botFrame)) { [self reset]; return; }

    // A down/up pair can finish between consecutive display samples.
    if ((_tracking && presses != _presses) || (down && !_down)) {
        _began = now;
        _flashUntil = now + .105;
        _count = 0;
    }
    _tracking = YES;
    _presses = presses;
    _bot = _poses[down && now-_began >= kHold ? BotHold : (down || now<_flashUntil ? BotPress : BotReady)];
    if (down) {
        if (_count && now-_path[_count-1].time >= kTail) _count = 0;
        if (!_count || !NSEqualPoints(_path[_count-1].point,point)) {
            if (_count == sizeof(_path)/sizeof(_path[0])) {
                memmove(_path,_path+1,(--_count)*sizeof(TrailPoint));
            }
            _path[_count++] = (TrailPoint){point,now};
        } else {
            _path[_count-1].time = now;
        }
    }
    _down = down;
    [self updateTrailAt:now pointer:point bounds:bounds];
}

- (void)updateTrailAt:(NSTimeInterval)now pointer:(NSPoint)pointer bounds:(NSRect)bounds {
    _trail = nil;
    _trailFrame = NSZeroRect;
    while (_count && now-_path[0].time >= kTail) {
        memmove(_path,_path+1,(--_count)*sizeof(TrailPoint));
    }
    if (_count < 2) return;
    NSPoint head = _path[_count-1].point;
    NSRect frame = NSMakeRect(head.x-4,head.y-4,8,8);
    CGFloat distance = 0;
    NSPoint tail = head;
    NSUInteger first = _count-1;
    while (first > 0 && distance < kReach) {
        NSPoint next = _path[--first].point;
        CGFloat step = hypot(next.x-tail.x,next.y-tail.y);
        CGFloat ratio = MIN(1,(kReach-distance)/MAX(.01,step));
        tail = NSMakePoint(tail.x+(next.x-tail.x)*ratio,tail.y+(next.y-tail.y)*ratio);
        distance += step;
        frame = NSUnionRect(frame,NSMakeRect(tail.x-4,tail.y-4,8,8));
    }
    if (distance < 2) return;

    // OS-INVARIANT: the private window hit test checks entire window rectangles, even transparent pixels.
    frame = NSIntersectionRect(NSIntegralRect(frame),bounds);
    if (NSPointInRect(pointer,NSInsetRect(frame,-2,-2))) {
        CGFloat lengths[] = {pointer.x-NSMinX(frame),NSMaxX(frame)-pointer.x,
                             pointer.y-NSMinY(frame),NSMaxY(frame)-pointer.y};
        NSRectEdge edges[] = {NSMinXEdge,NSMaxXEdge,NSMinYEdge,NSMaxYEdge};
        NSUInteger side = 0;
        for (NSUInteger i = 1; i < 4; i++) {
            if (lengths[i] > lengths[side]) side = i;
        }
        if (lengths[side] <= 4) return;
        NSRect unused;
        NSDivideRect(frame,&frame,&unused,floor(lengths[side])-3,edges[side]);
    }
    if (NSIsEmptyRect(frame)) return;
    _trailFrame = frame;
    NSData *samples = [NSData dataWithBytes:_path length:_count*sizeof(TrailPoint)];
    _trail = [NSImage imageWithSize:frame.size flipped:NO drawingHandler:^BOOL(NSRect rect) {
        CGContextRef context = NSGraphicsContext.currentContext.CGContext;
        CGContextSaveGState(context);
        CGContextSetShadowWithColor(context,CGSizeZero,2.5,ice(.21,.72,1,.6).CGColor);
        CGContextBeginTransparencyLayer(context,NULL);
        CGContextSetBlendMode(context,kCGBlendModeCopy);
        CGContextSetLineCap(context,kCGLineCapRound);
        const TrailPoint *path = samples.bytes;
        NSPoint start = NSMakePoint(head.x-frame.origin.x,head.y-frame.origin.y);
        CGFloat travelled = 0;
        for (NSUInteger j = samples.length/sizeof(TrailPoint)-1; j > first; j--) {
            NSPoint target = j == first+1 ? tail : path[j-1].point;
            NSPoint end = NSMakePoint(target.x-frame.origin.x,target.y-frame.origin.y);
            CGFloat length = hypot(end.x-start.x,end.y-start.y);
            CGFloat age = (now-path[j-1].time)/kTail;
            NSInteger pieces = MAX(1,(NSInteger)ceil(length/5));
            for (NSInteger k = 0; k < pieces; k++) {
                CGFloat a = (CGFloat)k/pieces, b = (CGFloat)(k+1)/pieces;
                CGFloat f = (1-age) * MAX(0,1-(travelled+a*length)/MIN(distance,kReach));
                NSPoint q = NSMakePoint(start.x+(end.x-start.x)*a,start.y+(end.y-start.y)*a);
                NSPoint r = NSMakePoint(start.x+(end.x-start.x)*b,start.y+(end.y-start.y)*b);
                if (!NSPointInRect(q,NSInsetRect(rect,1,1))) continue;
                CGContextSetRGBStrokeColor(context,.13,.63+.15*f,1,.92*f);
                CGContextSetLineWidth(context,.8+2.1*f);
                CGContextMoveToPoint(context,q.x,q.y);
                CGContextAddLineToPoint(context,r.x,r.y);
                CGContextStrokePath(context);
            }
            travelled += length;
            start = end;
        }
        CGContextEndTransparencyLayer(context);
        CGContextRestoreGState(context);
        return YES;
    }];
}
@end
