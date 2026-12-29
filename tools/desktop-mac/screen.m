// A second screen, made in software, for as long as somebody holds the input
// of this open: `screen <points wide> <points high> <1 or 2 pixels a point>`.
// The system has the classes, and says so in no header.
#import <Cocoa/Cocoa.h>

@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned)width height:(unsigned)height refreshRate:(double)rate;
@end
@interface CGVirtualDisplaySettings : NSObject
@property unsigned hiDPI;
@property(retain) NSArray *modes;
@end
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain) dispatch_queue_t queue;
@property(retain) NSString *name;
@property unsigned maxPixelsWide, maxPixelsHigh, productID, vendorID, serialNum;
@property CGSize sizeInMillimeters;
@end
@interface CGVirtualDisplay : NSObject
@property(readonly) unsigned displayID;
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)descriptor;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
@end

int main(int count, char **said) {
    @autoreleasepool {
        if (count != 4) return 2;
        unsigned wide = atoi(said[1]), high = atoi(said[2]), dense = atoi(said[3]);
        CGVirtualDisplayDescriptor *about = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
        about.queue = dispatch_get_main_queue();
        about.name = @"Murci";
        about.maxPixelsWide = wide * dense;
        about.maxPixelsHigh = high * dense;
        about.sizeInMillimeters = CGSizeMake(wide * 0.25, high * 0.25);
        about.productID = 0x1234;
        about.vendorID = 0x3456;
        about.serialNum = dense;
        CGVirtualDisplay *display = [[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:about];
        CGVirtualDisplaySettings *settings = [NSClassFromString(@"CGVirtualDisplaySettings") new];
        settings.hiDPI = dense > 1;
        settings.modes = @[ [[NSClassFromString(@"CGVirtualDisplayMode") alloc] initWithWidth:wide height:high refreshRate:60] ];
        if (!display || ![display applySettings:settings]) {
            fprintf(stderr, "no screen was made\n");
            return 1;
        }
        CGRect box = CGRectZero;
        double pixels = 0;
        for (int n = 0; n < 40 && !pixels; n++) {
            [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.25]];
            CGDisplayModeRef mode = CGDisplayCopyDisplayMode(display.displayID);
            if (!mode) continue;
            box = CGDisplayBounds(display.displayID);
            pixels = (double)CGDisplayModeGetPixelWidth(mode) / CGDisplayModeGetWidth(mode);
            CGDisplayModeRelease(mode);
        }
        CGDisplayModeRef first = CGDisplayCopyDisplayMode(CGMainDisplayID());
        printf("{\"box\": [%g, %g, %g, %g], \"dense\": %g, \"first\": %g}\n", box.origin.x, box.origin.y, box.size.width, box.size.height, pixels, (double)CGDisplayModeGetPixelWidth(first) / CGDisplayModeGetWidth(first));
        fflush(stdout);
        [NSFileHandle.fileHandleWithStandardInput readDataToEndOfFile];
    }
    return 0;
}
