#import "AppDelegate.h"

#import <RCTDefaultReactNativeFactoryDelegate.h>
#import <RCTReactNativeFactory.h>
#import <React/RCTBundleURLProvider.h>
#import <React/RCTHTTPRequestHandler.h>
#import <React/RCTRootView.h>
#import <React/RCTUIManager.h>
#import <ReactAppDependencyProvider/RCTAppDependencyProvider.h>
#import <UserNotifications/UserNotifications.h>

#import "../../native/macos/UMUpdateSupport.h"

#include <fcntl.h>

// A diagnostic for development builds; the app people install writes no log.
#if DEBUG
#define UmbraticLog(...) NSLog(__VA_ARGS__)
#else
#define UmbraticLog(...) do {} while (0)
#endif

// native/macos/UmbraticWindow.mm: white in light appearance, #1C1C1E in dark; sleep assertion & draft flush cleanup.
NSColor *UmbraticWindowBackground(void);
void UmbraticReleaseKeepAwake(void);
void UmbraticFlushBeforeTerminate(void);
// native/macos/UmbraticWindow.mm: tells the interface which channel or task a clicked notification is about.
void UmbraticNotificationClicked(NSDictionary *userInfo);
// native/macos/UmbraticWindow.mm: tells the interface the engine kept stopping and is not started again by itself.
void UmbraticEngineStopped(void);

// The interface draws a compact bar of this height across the top of the window;
// the traffic lights sit in its middle, this far from the left edge.
static const CGFloat UmbraticTitleBarHeight = 40;
static const CGFloat UmbraticTrafficLightInset = 16;
static const NSSize UmbraticWindowSize = {1028, 636};
static const NSSize UmbraticWindowMinimumSize = {720, 480};
// How long the engine has to print its address; moving older data over at the first start can take a while.
static const NSTimeInterval UmbraticEngineTimeout = 30;
// An engine that stops unexpectedly is started again after 1, 2, 4 … (at most 30) seconds; after this many stops
// within UmbraticEngineStopWindow it is left stopped and the interface says so, with a way to try again.
static const NSUInteger UmbraticEngineRestarts = 5;
static const NSTimeInterval UmbraticEngineStopWindow = 180;

@interface ReactNativeDelegate : RCTDefaultReactNativeFactoryDelegate
@end

@implementation ReactNativeDelegate

- (NSURL *)sourceURLForBridge:(RCTBridge *)bridge
{
  return [self bundleURL];
}

- (NSURL *)bundleURL
{
#if DEBUG
  return [[RCTBundleURLProvider sharedSettings] jsBundleURLForBundleRoot:@"index"];
#else
  return [[NSBundle mainBundle] URLForResource:@"main" withExtension:@"jsbundle"];
#endif
}

@end

// The engine's one line, {"url":"ws://127.0.0.1:…/ws","key":"<64 hex>"}, as the interface's `engine` prop, passed on
// unchanged; nil if it is not that.
static NSDictionary *UmbraticEngineFromLine(NSData *line)
{
  id json = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
  if (![json isKindOfClass:NSDictionary.class]) return nil;
  id url = ((NSDictionary *)json)[@"url"];
  id key = ((NSDictionary *)json)[@"key"];
  if (![url isKindOfClass:NSString.class] || ![key isKindOfClass:NSString.class] || ((NSString *)url).length == 0 || ((NSString *)key).length == 0) return nil;
  id theme = ((NSDictionary *)json)[@"theme"];
  if ([theme isKindOfClass:NSString.class] && [@[@"system", @"light", @"dark"] containsObject:theme]) {
    return @{@"url": url, @"key": key, @"theme": theme};
  }
  return @{@"url": url, @"key": key};
}

// Umbratic keeps its data in one folder: UMBRATIC_HOME when set, else a sibling umbratic-root.txt beside
// the .app (used by local build/current/ builds), else ~/Library/Application Support/Umbratic-Dev (Debug)
// or ~/Library/Application Support/Umbratic (Release). The engine receives the resolved path via UMBRATIC_HOME.
static NSString *UmbraticDataFolder(void)
{
  return UMResolvedDataRoot();
}

// The window's frame is remembered in window.json in the data folder, not in the app's defaults.
static NSString *UmbraticWindowFile(void)
{
  return [UmbraticDataFolder() stringByAppendingPathComponent:@"window.json"];
}

// A saved frame is used only when its title bar is on a screen, so the window can always be reached and moved.
static BOOL UmbraticFrameUsable(NSRect frame)
{
  if (!(frame.size.width >= UmbraticWindowMinimumSize.width && frame.size.height >= UmbraticWindowMinimumSize.height) ||
      frame.size.width > 100000 || frame.size.height > 100000) return NO;
  NSRect bar = NSMakeRect(NSMinX(frame), NSMaxY(frame) - UmbraticTitleBarHeight, NSWidth(frame), UmbraticTitleBarHeight);
  for (NSScreen *screen in NSScreen.screens) {
    NSRect visible = NSIntersectionRect(bar, screen.visibleFrame);
    if (NSWidth(visible) >= 100 && NSHeight(visible) >= 20) return YES;
  }
  return NO;
}

static NSRect UmbraticSavedFrame(void)
{
  NSData *data = [NSData dataWithContentsOfFile:UmbraticWindowFile()];
  id json = data.length && data.length < 4096 ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
  if (![json isKindOfClass:NSDictionary.class]) return NSZeroRect;
  NSDictionary *saved = json;
  for (NSString *name in @[@"x", @"y", @"width", @"height"]) {
    if (![saved[name] isKindOfClass:NSNumber.class] || !isfinite([saved[name] doubleValue])) return NSZeroRect;
  }
  NSRect frame = NSMakeRect([saved[@"x"] doubleValue], [saved[@"y"] doubleValue], [saved[@"width"] doubleValue], [saved[@"height"] doubleValue]);
  return UmbraticFrameUsable(frame) ? frame : NSZeroRect;
}

@interface AppDelegate () <UNUserNotificationCenterDelegate>
@end

@implementation AppDelegate {
  // The factory holds its delegate weakly.
  ReactNativeDelegate *_reactNativeDelegate;
  RCTReactNativeFactory *_reactNativeFactory;
  NSTask *_engine;
  // The engine runs with --owned: it exits when its standard input closes. The write end stays open,
  // and is never written to, for as long as the app runs, so the engine goes with the app even on a crash.
  NSPipe *_engineInput;
  NSPipe *_engineOutput;
  // Signalled when the engine's process ends.
  dispatch_semaphore_t _engineEnded;
  // The key every engine of this launch answers on, chosen here so an engine started again after a crash keeps it,
  // and the port the interface was given; with both, the interface's own reconnect finds the new engine.
  NSString *_engineKey;
  NSUInteger _enginePort;
  // Whether the engine now running gave its address: only such an engine is started again when it stops.
  BOOL _engineAnswered;
  // Set by a quit or an update: the engine ends because it was asked to.
  BOOL _engineStopping;
  // When the engine stopped unexpectedly, within the last UmbraticEngineStopWindow.
  NSMutableArray<NSDate *> *_engineStops;
  NSRect _savedFrame;
  NSSize _lastTrafficLightSize;
  // The menu bar item that opens the window again, or quits, while it is closed.
  NSStatusItem *_statusItem;
}

static __weak AppDelegate *UmbraticDelegate;

// For native/macos/UmbraticUpdate.mm: the update helper replaces the bundle the engine runs from.
void UmbraticStopEngine(void)
{
  [UmbraticDelegate stopEngine];
}

// For native/macos/UmbraticWindow.mm: the interface's Try again. Calls `completion` on the main thread.
void UmbraticRestartEngine(void (^completion)(NSDictionary *engine))
{
  AppDelegate *delegate = UmbraticDelegate;
  if (delegate) [delegate restartEngine:completion];
  else completion(nil);
}

// No saved application state: Umbratic keeps nothing outside its data folder, and opens its one window itself.
- (BOOL)applicationSupportsSecureRestorableState:(NSApplication *)app
{
  return YES;
}

- (void)applicationWillFinishLaunching:(NSNotification *)notification
{
  UmbraticDelegate = self;
  [NSApp disableRelaunchOnLogin];
  // Set before launching ends, so a click on a notification that opened the app is heard.
  UNUserNotificationCenter.currentNotificationCenter.delegate = self;
  // Keep React Native's HTTP requests in memory so macOS does not create ~/Library/HTTPStorages/ai.umbratic.app.
  NSURLCache.sharedURLCache = [[NSURLCache alloc] initWithMemoryCapacity:0 diskCapacity:0 directoryURL:nil];
  RCTSetCustomNSURLSessionConfigurationProvider(^NSURLSessionConfiguration *{
    NSURLSessionConfiguration *configuration = NSURLSessionConfiguration.ephemeralSessionConfiguration;
    configuration.HTTPCookieStorage = nil;
    configuration.URLCredentialStorage = nil;
    configuration.URLCache = nil;
    return configuration;
  });
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification
{
  _reactNativeDelegate = [ReactNativeDelegate new];
  _reactNativeDelegate.dependencyProvider = [RCTAppDependencyProvider new];
  _reactNativeFactory = [[RCTReactNativeFactory alloc] initWithDelegate:_reactNativeDelegate];
  [self addStatusItem];
  NSDictionary *launchOptions = notification.userInfo;
  uint8_t key[32];
  arc4random_buf(key, sizeof key);
  NSMutableString *hex = [NSMutableString stringWithCapacity:64];
  for (size_t index = 0; index < sizeof key; index++) [hex appendFormat:@"%02x", key[index]];
  _engineKey = hex;
  _engineStops = [NSMutableArray new];
  [self startEngine:^(NSDictionary *engine) {
    // Without an engine the interface gets no `engine` prop and says so on screen.
    self.initialProps = engine ? @{@"engine": engine} : @{};
    [self loadReactNativeWindow:launchOptions];
  }];
}

#pragma mark - Engine

// UMBRATIC_ENGINE (a development build: scripts/run-macos.sh), else the engine beside the app's own executable.
- (NSString *)enginePath
{
  NSFileManager *files = NSFileManager.defaultManager;
  NSString *override = NSProcessInfo.processInfo.environment[@"UMBRATIC_ENGINE"];
  if (override.length) {
    NSString *path = override.stringByExpandingTildeInPath;
    if ([files isExecutableFileAtPath:path]) return path;
    UmbraticLog(@"Umbratic: UMBRATIC_ENGINE is set but %@ is not an executable file; using the bundled engine.", path);
  }
  NSString *bundled = [NSBundle.mainBundle.executablePath.stringByDeletingLastPathComponent stringByAppendingPathComponent:@"umbratic-engine"];
  if ([files isExecutableFileAtPath:bundled]) return bundled;
  UmbraticLog(@"Umbratic: no engine at %@.", bundled);
  return nil;
}

// Starts the engine on `_enginePort` (0: any free port) and calls `completion` once, on the main thread, with its
// address or nil.
- (void)startEngine:(void (^)(NSDictionary *engine))completion
{
  NSTask *task = [NSTask new];
  __block BOOL finished = NO;
  void (^finish)(NSDictionary *) = ^(NSDictionary *engine) {
    if (finished) return;
    finished = YES;
    // An engine that never answered is of no use; with --owned it would only go when the app does.
    if (!engine && task.running) [task terminate];
    if (engine && task == self->_engine) {
      self->_engineAnswered = YES;
      self->_enginePort = [NSURL URLWithString:engine[@"url"]].port.unsignedIntegerValue;
    }
    completion(engine);
  };

  NSString *path = [self enginePath];
  if (!path) {
    finish(nil);
    return;
  }
  // The input of an engine before this one, if it is still open.
  [_engineInput.fileHandleForWriting closeFile];
  _engineInput = nil;
  _engineAnswered = NO;
  task.executableURL = [NSURL fileURLWithPath:path];
  task.arguments = @[@"--owned", @"--port", [NSString stringWithFormat:@"%lu", (unsigned long)_enginePort]];
  // Pass the resolved data folder (UMBRATIC_HOME, sibling umbratic-root.txt, or default) to the engine.
  NSMutableDictionary *environment = [NSProcessInfo.processInfo.environment mutableCopy];
  if (![environment[@"UMBRATIC_HOME"] length]) {
    environment[@"UMBRATIC_HOME"] = UmbraticDataFolder();
  }
  // In the environment, which only this user can read, and not on the command line, which everyone can.
  environment[@"UMBRATIC_ENGINE_KEY"] = _engineKey;
  task.environment = environment;
  _engineInput = [NSPipe pipe];
  _engineOutput = [NSPipe pipe];
  // Only the engine may hold the read end of its input; no other child may inherit the write end.
  fcntl(_engineInput.fileHandleForWriting.fileDescriptor, F_SETFD, FD_CLOEXEC);
  task.standardInput = _engineInput;
  task.standardOutput = _engineOutput;
  task.standardError = [NSFileHandle fileHandleWithNullDevice];

  // The engine prints one line when it is listening and should print nothing after. Read up to the first
  // newline; anything after it is read and dropped, so a stray print can never fill the pipe and stall the engine.
  // The handler runs on one background queue at a time, so `buffer` and `answered` need no lock.
  NSMutableData *buffer = [NSMutableData data];
  __block BOOL answered = NO;
  _engineOutput.fileHandleForReading.readabilityHandler = ^(NSFileHandle *handle) {
    NSData *chunk = handle.availableData;
    if (chunk.length == 0) {
      // End of file: the engine closed its output or exited.
      handle.readabilityHandler = nil;
      if (!answered) dispatch_async(dispatch_get_main_queue(), ^{ finish(nil); });
      answered = YES;
      return;
    }
    if (answered) return;
    [buffer appendData:chunk];
    NSRange newline = [buffer rangeOfData:[NSData dataWithBytes:"\n" length:1] options:0 range:NSMakeRange(0, buffer.length)];
    if (newline.location == NSNotFound) {
      if (buffer.length > 64 * 1024) {
        answered = YES;
        dispatch_async(dispatch_get_main_queue(), ^{ finish(nil); });
      }
      return;
    }
    answered = YES;
    NSDictionary *engine = UmbraticEngineFromLine([buffer subdataWithRange:NSMakeRange(0, newline.location)]);
    if (!engine) UmbraticLog(@"Umbratic: the engine's first line was not its address.");
    dispatch_async(dispatch_get_main_queue(), ^{ finish(engine); });
  };

  dispatch_semaphore_t ended = dispatch_semaphore_create(0);
  _engineEnded = ended;
  __weak AppDelegate *weakSelf = self;
  task.terminationHandler = ^(NSTask *finishedTask) {
    dispatch_semaphore_signal(ended);
    dispatch_async(dispatch_get_main_queue(), ^{ [weakSelf engineEnded:finishedTask]; });
  };
  _engine = task;
  NSError *error = nil;
  if (![task launchAndReturnError:&error]) {
    UmbraticLog(@"Umbratic: could not start the engine at %@: %@", path, error.localizedDescription);
    _engineOutput.fileHandleForReading.readabilityHandler = nil;
    finish(nil);
    return;
  }
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(UmbraticEngineTimeout * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
    if (!finished) UmbraticLog(@"Umbratic: the engine did not answer within %.0f seconds.", UmbraticEngineTimeout);
    finish(nil);
  });
}

// An engine that answered and then ended without being asked to (a crash, a panic, someone killing it) is
// started again, on the same port with the same key.
- (void)engineEnded:(NSTask *)task
{
  if (task != _engine || !_engineAnswered || _engineStopping) return;
  _engineAnswered = NO;
  UmbraticLog(@"Umbratic: the engine stopped unexpectedly (status %d).", task.terminationStatus);
  [self engineFailed];
}

// Counts a stop, then starts the engine again after a wait that doubles with each recent stop, or, after too many,
// leaves it stopped and tells the interface.
- (void)engineFailed
{
  NSDate *now = NSDate.date;
  [_engineStops filterUsingPredicate:[NSPredicate predicateWithBlock:^BOOL(NSDate *stop, NSDictionary *bindings) {
    return [now timeIntervalSinceDate:stop] < UmbraticEngineStopWindow;
  }]];
  [_engineStops addObject:now];
  if (_engineStops.count >= UmbraticEngineRestarts) {
    UmbraticLog(@"Umbratic: the engine stopped %lu times in a few minutes; it is left stopped.", (unsigned long)_engineStops.count);
    UmbraticEngineStopped();
    return;
  }
  NSTimeInterval wait = MIN(30, pow(2, _engineStops.count - 1));
  __weak AppDelegate *weakSelf = self;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(wait * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
    AppDelegate *strongSelf = weakSelf;
    if (!strongSelf || strongSelf->_engineStopping) return;
    [strongSelf startEngine:^(NSDictionary *engine) {
      // One that did not answer counts as another stop; one that did is found by the interface's reconnect.
      if (!engine && !strongSelf->_engineStopping) [strongSelf engineFailed];
    }];
  });
}

// The interface's Try again, once the engine was left stopped or did not start: on any free port, so a port taken
// meanwhile does not stand in the way; the interface connects to the address it is given.
- (void)restartEngine:(void (^)(NSDictionary *engine))completion
{
  if (_engineStopping) {
    completion(nil);
    return;
  }
  if (_engine.running) [self stopEngine];
  _engineStopping = NO;
  [_engineStops removeAllObjects];
  _enginePort = 0;
  [self startEngine:completion];
}

// Ends the engine and waits for it, at most a few seconds. Also before an update: the engine is not started again.
- (void)stopEngine
{
  _engineStopping = YES;
  if (!_engine.running) return;
  [_engineInput.fileHandleForWriting closeFile];
  _engineInput = nil;
  [_engine terminate];
  dispatch_semaphore_wait(_engineEnded, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
}

- (void)applicationWillTerminate:(NSNotification *)notification
{
  UmbraticFlushBeforeTerminate();
  UmbraticReleaseKeepAwake();
  [self saveWindowFrame];
  [self stopEngine];
}

#pragma mark - Window

- (void)loadReactNativeWindow:(NSDictionary *)launchOptions
{
  NSView *root = [_reactNativeFactory.rootViewFactory viewWithModuleName:@"Umbratic" initialProperties:self.initialProps launchOptions:launchOptions];
  root.frame = NSMakeRect(0, 0, UmbraticWindowSize.width, UmbraticWindowSize.height);
  root.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  NSWindow *window = [[NSWindow alloc] initWithContentRect:root.frame styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskResizable | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskFullSizeContentView backing:NSBackingStoreBuffered defer:NO];
  // Closing the window only hides it: the app and the engine keep working, and the Dock icon brings it back.
  window.releasedWhenClosed = NO;
  window.delegate = self;
  window.title = @"Umbratic";
  window.titleVisibility = NSWindowTitleHidden;
  window.titlebarAppearsTransparent = YES;
  // The interface reports the empty part of its bar, which UmbraticWindow.mm makes drag the window.
  window.movableByWindowBackground = NO;
  window.minSize = UmbraticWindowMinimumSize;
  NSString *initialTheme = self.initialProps[@"engine"][@"theme"];
  if ([initialTheme isEqual:@"dark"] || [initialTheme isEqual:@"light"]) {
    NSAppearance *initialAppearance = [NSAppearance appearanceNamed:[initialTheme isEqual:@"dark"] ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
    NSApp.appearance = initialAppearance;
    window.appearance = initialAppearance;
  }
  // The window's color shows through the root view, and follows the appearance (UmbraticWindow's setAppearance).
  window.backgroundColor = UmbraticWindowBackground();
  window.acceptsMouseMovedEvents = YES;
  window.restorable = NO;
  root.wantsLayer = YES;
  root.layer.backgroundColor = NSColor.clearColor.CGColor;
  if ([root respondsToSelector:@selector(setBackgroundColor:)]) [(RCTRootView *)root setBackgroundColor:NSColor.clearColor];
  NSViewController *controller = [NSViewController new];
  controller.view = root;
  window.contentViewController = controller;
  self.window = window;
  NSRect saved = UmbraticSavedFrame();
  if (NSIsEmptyRect(saved)) [window center];
  else [window setFrame:saved display:NO];
  _savedFrame = window.frame;
  [window makeKeyAndOrderFront:self];
  [NSApp activate];
  [self positionTrafficLights];
  // Once more after AppKit's first layout of the title bar.
  dispatch_async(dispatch_get_main_queue(), ^{ [self positionTrafficLights]; });
  [self fitReactContentToWindow];
}

// Writes the window's frame to window.json, unless it is in full screen. Written whole, then moved into place.
- (void)saveWindowFrame
{
  NSWindow *window = self.window;
  if (!window || (window.styleMask & NSWindowStyleMaskFullScreen) || window.miniaturized) return;
  NSRect frame = window.frame;
  if (NSEqualRects(frame, _savedFrame)) return;
  NSData *data = [NSJSONSerialization dataWithJSONObject:@{@"x": @(NSMinX(frame)), @"y": @(NSMinY(frame)), @"width": @(NSWidth(frame)), @"height": @(NSHeight(frame))} options:0 error:nil];
  NSString *folder = UmbraticDataFolder();
  if (!data || ![NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions: @0700} error:nil]) return;
  if ([data writeToFile:UmbraticWindowFile() options:NSDataWritingAtomic error:nil]) _savedFrame = frame;
}

- (void)scheduleSaveWindowFrame
{
  [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(saveWindowFrame) object:nil];
  [self performSelector:@selector(saveWindowFrame) withObject:nil afterDelay:0.4];
}

// AppKit puts the traffic lights in a 28pt title bar. Stretch the title bar's container to the interface's
// bar and centre the buttons in it, 16pt from the left. AppKit lays the title bar out again whenever it likes
// (a resize, leaving full screen, a change of appearance), so this runs when geometry changes and skips work
// while the window is simply being dragged across the screen.
- (void)positionTrafficLights
{
  NSWindow *window = self.window;
  if (!window || (window.styleMask & NSWindowStyleMaskFullScreen)) return;
  NSButton *close = [window standardWindowButton:NSWindowCloseButton];
  NSButton *miniaturize = [window standardWindowButton:NSWindowMiniaturizeButton];
  NSButton *zoom = [window standardWindowButton:NSWindowZoomButton];
  NSView *container = close.superview.superview;
  if (!close || !miniaturize || !zoom || !container) return;
  NSRect bar = container.frame;
  bar.size.height = UmbraticTitleBarHeight;
  bar.origin.y = NSHeight(window.frame) - UmbraticTitleBarHeight;
  if (!NSEqualRects(container.frame, bar)) container.frame = bar;
  CGFloat spacing = NSMinX(miniaturize.frame) - NSMinX(close.frame);
  if (spacing <= 0) spacing = 20;
  NSArray<NSButton *> *buttons = @[close, miniaturize, zoom];
  for (NSUInteger index = 0; index < buttons.count; index++) {
    NSButton *button = buttons[index];
    NSPoint origin = NSMakePoint(UmbraticTrafficLightInset + index * spacing, round((UmbraticTitleBarHeight - NSHeight(button.frame)) / 2));
    if (!NSEqualPoints(button.frame.origin, origin)) [button setFrameOrigin:origin];
  }
  _lastTrafficLightSize = window.frame.size;
}

// React lays out against the size its content view last reported. AppKit resizes the
// root view with the window but does not always ask it to lay out again (especially on
// double-click zoom/fill where inLiveResize is NO), so ensure the content view stretches
// with the root and force a settled Yoga layout pass after animated resizes finish.
- (void)fitReactContentToWindow
{
  NSView *root = self.window.contentViewController.view;
  if (!root) return;
  root.needsLayout = YES;
  // The content view is replaced whenever the JavaScript bundle loads again.
  for (NSView *view in root.subviews) {
    if (![NSStringFromClass(view.class) isEqualToString:@"RCTRootContentView"]) continue;
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    if (!NSEqualRects(view.frame, root.bounds)) view.frame = root.bounds;
    view.needsLayout = YES;
  }
  [root layoutSubtreeIfNeeded];
}

// Runs once after an animated non-live resize (such as double-click Fill/Zoom or macOS tiling) finishes,
// guaranteeing every React Native flex child receives the final window dimensions even if an earlier
// mid-animation bridge batch raced with setAvailableSize:.
- (void)finishAnimatedResize
{
  [self positionTrafficLights];
  [self fitReactContentToWindow];
  NSView *root = self.window.contentViewController.view;
  if (![root isKindOfClass:RCTRootView.class]) return;
  RCTRootView *rootView = (RCTRootView *)root;
  RCTUIView *contentView = rootView.contentView;
  RCTUIManager *uiManager = rootView.bridge.uiManager;
  if (!contentView || !uiManager) return;
  CGSize size = root.bounds.size;
  if (size.width <= 1 || size.height <= 1) return;
  if (!NSEqualRects(contentView.frame, root.bounds)) {
    contentView.frame = root.bounds;
  }
  // Nudge availableSize by 1pt on both axes and immediately restore so RCTUIManager does not short-circuit
  // on CGSizeEqualToSize and Yoga flushes fresh frames to every horizontal and vertical flex child.
  [uiManager setAvailableSize:CGSizeMake(size.width - 1, size.height - 1) forRootView:contentView];
  [uiManager setAvailableSize:size forRootView:contentView];
}

- (void)schedulePostResizeLayout
{
  [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(finishAnimatedResize) object:nil];
  [self performSelector:@selector(finishAnimatedResize) withObject:nil afterDelay:0.06];
}

// Always fill the full visible screen frame on Zoom/Fill instead of consulting RCTRootView's intrinsicContentSize.
- (NSRect)windowWillUseStandardFrame:(NSWindow *)window defaultFrame:(NSRect)newFrame
{
  return newFrame;
}

- (void)windowDidResize:(NSNotification *)notification
{
  [self positionTrafficLights];
  [self fitReactContentToWindow];
  // Debounce disk writes and schedule a clean post-zoom Yoga pass when resizing outside live corner drag.
  if (!self.window.inLiveResize) {
    [self schedulePostResizeLayout];
    [self scheduleSaveWindowFrame];
  }
}
- (void)windowDidEndLiveResize:(NSNotification *)notification
{
  [self fitReactContentToWindow];
  [self schedulePostResizeLayout];
  [self saveWindowFrame];
}
// A drag reports every step of the move: the frame is written once it has rested for a moment.
- (void)windowDidMove:(NSNotification *)notification
{
  [self scheduleSaveWindowFrame];
}
- (void)windowDidUpdate:(NSNotification *)notification
{
  NSWindow *window = self.window;
  if (!window || (window.styleMask & NSWindowStyleMaskFullScreen)) return;
  if (!NSEqualSizes(window.frame.size, _lastTrafficLightSize)) {
    [self positionTrafficLights];
  }
}
- (void)windowWillClose:(NSNotification *)notification
{
  [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(saveWindowFrame) object:nil];
  [self saveWindowFrame];
}
- (void)windowDidEnterFullScreen:(NSNotification *)notification
{
  [self fitReactContentToWindow];
  [self schedulePostResizeLayout];
}
- (void)windowDidExitFullScreen:(NSNotification *)notification
{
  _lastTrafficLightSize = NSZeroSize;
  [self positionTrafficLights];
  [self fitReactContentToWindow];
  [self schedulePostResizeLayout];
}
- (void)windowDidChangeScreen:(NSNotification *)notification
{
  _lastTrafficLightSize = NSZeroSize;
  [self positionTrafficLights];
  [self fitReactContentToWindow];
  [self schedulePostResizeLayout];
}

#pragma mark - Staying alive

// The team keeps working with the window closed; Quit ends the app, and with it the engine.
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender { return NO; }

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag
{
  if (flag || !self.window) return YES;
  [self showWindow];
  return NO;
}

// Brings the window back: from the Dock, the menu bar item, or a notification.
- (void)showWindow
{
  NSWindow *window = self.window;
  if (!window) return;
  if (window.miniaturized) [window deminiaturize:self];
  [window makeKeyAndOrderFront:self];
  [NSApp activate];
  [self positionTrafficLights];
  [self fitReactContentToWindow];
}

// The app's shape in the menu bar, drawn as a template so it follows the bar's appearance.
- (void)addStatusItem
{
  _statusItem = [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
  NSImage *image = [NSImage imageNamed:@"MenuBarIcon"];
  // `template` is a C++ keyword, so this Objective-C++ file sets the property by its setter.
  [image setTemplate:YES];
  image.accessibilityDescription = @"Umbratic";
  _statusItem.button.image = image;
  NSMenu *menu = [NSMenu new];
  NSMenuItem *open = [menu addItemWithTitle:@"Open Umbratic" action:@selector(openFromStatusItem:) keyEquivalent:@""];
  open.target = self;
  [menu addItem:NSMenuItem.separatorItem];
  NSMenuItem *quit = [menu addItemWithTitle:@"Quit Umbratic" action:@selector(terminate:) keyEquivalent:@""];
  quit.target = NSApp;
  _statusItem.menu = menu;
}

- (void)openFromStatusItem:(id)sender
{
  [self showWindow];
}

#pragma mark - Notifications

// A notification shows while Umbratic is in front too: the interface sends one only about what is not on screen.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center willPresentNotification:(UNNotification *)notification withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler
{
  completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList | UNNotificationPresentationOptionSound);
}

// A click opens the window on the channel or task the notification is about.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center didReceiveNotificationResponse:(UNNotificationResponse *)response withCompletionHandler:(void (^)(void))completionHandler
{
  NSDictionary *userInfo = response.notification.request.content.userInfo;
  BOOL opened = [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier];
  dispatch_async(dispatch_get_main_queue(), ^{
    if (opened) {
      [self showWindow];
      UmbraticNotificationClicked(userInfo);
    }
    completionHandler();
  });
}

@end
