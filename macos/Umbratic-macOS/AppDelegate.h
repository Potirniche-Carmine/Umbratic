#import <Cocoa/Cocoa.h>

@interface AppDelegate : NSObject <NSApplicationDelegate, NSWindowDelegate>

@property (nonatomic, strong) NSWindow *window;
// Handed to the root component: @{@"engine": @{@"url": …, @"key": …}}, or empty when the engine did not answer.
@property (nonatomic, copy) NSDictionary *initialProps;

// Ends the engine and waits for it to exit (a few seconds at most). Also UmbraticStopEngine(), for native modules.
- (void)stopEngine;

@end
