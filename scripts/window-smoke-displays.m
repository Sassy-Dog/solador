// Opens two virtual displays, one at 1x and one at 2x, for the window harness
// (scripts/window-state-smoke.py) on a CI Mac that has a single display. They last
// until it is killed, or 20 minutes. CI only: on your own Mac it rearranges the desktop.
// CGVirtualDisplay is private to CoreGraphics, so a macOS update may break this;
// the app never uses it.
#import <Cocoa/Cocoa.h>
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(NSUInteger)w height:(NSUInteger)h refreshRate:(double)r;
@end
@interface CGVirtualDisplaySettings : NSObject
@property(nonatomic) unsigned int hiDPI;
@property(retain, nonatomic) NSArray *modes;
@end
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain, nonatomic) dispatch_queue_t queue;
@property(retain, nonatomic) NSString *name;
@property(nonatomic) unsigned int maxPixelsWide, maxPixelsHigh, vendorID, productID, serialNum;
@property(nonatomic) CGSize sizeInMillimeters;
@end
@interface CGVirtualDisplay : NSObject
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)s;
@property(readonly, nonatomic) unsigned int displayID;
@end
static CGVirtualDisplay *display(unsigned serial, BOOL hidpi) {
  unsigned w = 1440, h = 900, k = hidpi ? 2 : 1;
  CGVirtualDisplayDescriptor *d = [CGVirtualDisplayDescriptor new];
  d.queue = dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0);
  d.name = [NSString stringWithFormat:@"Smoke display %u", serial];
  d.maxPixelsWide = w * k;
  d.maxPixelsHigh = h * k;
  d.sizeInMillimeters = CGSizeMake(300, 190);
  d.vendorID = 505;
  d.productID = serial;
  d.serialNum = serial;
  CGVirtualDisplay *v = [[CGVirtualDisplay alloc] initWithDescriptor:d];
  CGVirtualDisplaySettings *s = [CGVirtualDisplaySettings new];
  s.hiDPI = hidpi;
  s.modes = @[ [[CGVirtualDisplayMode alloc] initWithWidth:w height:h refreshRate:60] ];
  return [v applySettings:s] ? v : nil;
}

int main(void) {
  @autoreleasepool {
    NSMutableArray *open = [NSMutableArray new];
    for (unsigned i = 1; i <= 2; i++) {
      CGVirtualDisplay *v = display(i, i == 2);
      if (!v) {
        fprintf(stderr, "could not open virtual display %u\n", i);
        return 1;
      }
      [open addObject:v];
      printf("virtual display %u, %ux\n", v.displayID, i);
    }
    fflush(stdout);
    [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1200]];
    [open removeAllObjects];
  }
  return 0;
}
