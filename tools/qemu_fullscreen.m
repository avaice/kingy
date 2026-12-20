#import <Cocoa/Cocoa.h>
#import <objc/runtime.h>

// Cocoa can expand QEMU's content view to the entire fullscreen window,
// even when QEMU requests an aspect-constrained window size.
@interface KingyFullscreenView : NSView
- (void)fitGuest;
@end

@implementation KingyFullscreenView
- (void)drawRect:(NSRect)rect
{
    [NSColor.blackColor setFill];
    NSRectFill(rect);
}

- (void)fitGuest
{
    NSView *guest = self.subviews.firstObject;
    NSSize size = self.window.contentAspectRatio;
    if (guest == nil || size.width <= 0 || size.height <= 0) {
        return;
    }

    NSRect area = self.bounds;
    CGFloat scale = MIN(NSWidth(area) / size.width, NSHeight(area) / size.height);
    size.width *= scale;
    size.height *= scale;
    NSRect frame = NSMakeRect(NSMidX(area) - size.width / 2,
                              NSMidY(area) - size.height / 2,
                              size.width, size.height);
    if (!NSEqualRects(guest.frame, frame)) {
        NSRect bounds = guest.bounds;
        guest.frame = frame;
        guest.bounds = bounds;
        self.needsDisplay = YES;
        guest.needsDisplay = YES;
    }
}

- (void)resizeSubviewsWithOldSize:(NSSize)oldSize
{
    [self fitGuest];
}
@end

static void (*updateBounds)(NSView *, SEL);
static void (*getDirtyRects)(NSView *, SEL, const NSRect **, NSInteger *);

static void getGuestDrawRects(NSView *guest, SEL selector, const NSRect **rects, NSInteger *count)
{
    if (![guest.superview isKindOfClass:KingyFullscreenView.class]) {
        getDirtyRects(guest, selector, rects, count);
        return;
    }

    // QEMU crops the source image to each dirty rectangle before drawing it.
    // At fractional zoom the crop rounds to source pixels, shifting the sample
    // positions between partial updates. Draw from fixed guest bounds and let
    // AppKit's existing dirty clip limit the pixels that actually get painted.
    static NSRect guestBounds;
    guestBounds = (NSRect){NSZeroPoint, guest.window.contentAspectRatio};
    *rects = &guestBounds;
    *count = 1;
}

static void fitGuestAndUpdateBounds(NSView *guest, SEL selector)
{
    NSView *parent = guest.superview;
    if ([parent isKindOfClass:KingyFullscreenView.class]) {
        [(KingyFullscreenView *)parent fitGuest];
    }
    updateBounds(guest, selector);
}

__attribute__((constructor))
static void installFullscreenLayout(void)
{
    Class guestClass = NSClassFromString(@"QemuCocoaView");
    Method method = class_getInstanceMethod(guestClass, @selector(updateBounds));
    if (method == NULL) {
        return;
    }
    updateBounds = (void (*)(NSView *, SEL))method_setImplementation(method, (IMP)fitGuestAndUpdateBounds);

    SEL dirtyRects = @selector(getRectsBeingDrawn:count:);
    Method inherited = class_getInstanceMethod(guestClass, dirtyRects);
    if (class_addMethod(guestClass, dirtyRects, (IMP)getGuestDrawRects, method_getTypeEncoding(inherited))) {
        getDirtyRects = (void (*)(NSView *, SEL, const NSRect **, NSInteger *))method_getImplementation(inherited);
    }

    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center addObserverForName:NSWindowDidEnterFullScreenNotification object:nil queue:nil
                    usingBlock:^(NSNotification *notification) {
        NSWindow *window = notification.object;
        NSView *guest = window.contentView;
        if (![guest isKindOfClass:guestClass]) {
            return;
        }
        KingyFullscreenView *container = [[KingyFullscreenView alloc] initWithFrame:guest.frame];
        window.contentView = container;
        [container addSubview:guest];
        [container fitGuest];
    }];
    [center addObserverForName:NSWindowWillExitFullScreenNotification object:nil queue:nil
                    usingBlock:^(NSNotification *notification) {
        NSWindow *window = notification.object;
        NSView *container = window.contentView;
        if ([container isKindOfClass:KingyFullscreenView.class]) {
            NSView *guest = container.subviews.firstObject;
            [guest removeFromSuperview];
            window.contentView = guest;
        }
    }];
}
