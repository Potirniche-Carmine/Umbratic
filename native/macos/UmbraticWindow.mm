#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <React/RCTBridgeModule.h>
#import <React/RCTEventEmitter.h>
#import <React/RCTView.h>
#import <ServiceManagement/ServiceManagement.h>
#import <UserNotifications/UserNotifications.h>
#import <objc/runtime.h>

#import "UMUpdateSupport.h"

#include <dlfcn.h>
#include <unistd.h>

@interface RCTView (UmbraticMouseIsolation)
@end

@implementation RCTView (UmbraticMouseIsolation)

// React Native handles clicks on RCTView (and non-selectable text / SVG children inside it) through RCTTouchHandler
// rather than NSResponder. Leaving NSView's default mouseDown:/rightMouseDown: in place lets AppKit forward unhandled
// clicks through overlapping sibling views (such as a Portal popover or backdrop) into an obscured NSTextView (the
// composer) or selectable RCTTextView (chat messages), whose modal tracking loop consumes mouseUp and forces
// RCTTouchHandler to cancel the press. Native inputs (RCTUITextView, RCTUITextField), selectable text (RCTTextView),
// and scrollbars (NSScroller) do not inherit from RCTView and continue to handle their own mouse events directly.
- (void)mouseDown:(NSEvent *)event
{
  (void)event;
}

- (void)rightMouseDown:(NSEvent *)event
{
  (void)event;
}

@end

@interface RCTView (UmbraticShadowColor)
@end

@implementation RCTView (UmbraticShadowColor)

static char UmbraticShadowColorKey;

+ (void)load
{
  method_exchangeImplementations(class_getInstanceMethod(self, @selector(setShadowColor:)),
                                 class_getInstanceMethod(self, @selector(umbratic_setShadowColor:)));
}

// RCTView keeps the shadow colour it is given without retaining it, and the colour React Native converts a style's
// shadowColor into is freed once the current autorelease pool drains. The next change to that view's shadow opacity,
// radius or offset then has RCTView read the freed colour, and the app crashes. Each view holds its colour for as
// long as it uses it.
- (void)umbratic_setShadowColor:(CGColorRef)shadowColor
{
  objc_setAssociatedObject(self, &UmbraticShadowColorKey, (__bridge id)shadowColor, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  [self umbratic_setShadowColor:shadowColor];
}

@end

@interface RCTView (UmbraticHover)
@end

@implementation RCTView (UmbraticHover)

+ (void)load
{
  method_exchangeImplementations(class_getInstanceMethod(self, @selector(updateTrackingAreas)),
                                 class_getInstanceMethod(self, @selector(umbratic_updateTrackingAreas)));
}

// RCTView replaces its tracking area when its size changes, as a member's row does when its × appears. AppKit says
// nothing of a pointer that left before the new area was in place, so the view would stay hovered: it is told here.
- (void)umbratic_updateTrackingAreas
{
  [self umbratic_updateTrackingAreas];
  if (!self.onMouseLeave || !self.window) return;
  static Ivar hovered;
  static dispatch_once_t once;
  dispatch_once(&once, ^{ hovered = class_getInstanceVariable(RCTView.class, "_hasMouseOver"); });
  if (!hovered) return;
  BOOL *over = (BOOL *)((uint8_t *)(__bridge void *)self + ivar_getOffset(hovered));
  if (!*over) return;
  NSPoint inWindow = self.window.mouseLocationOutsideOfEventStream;
  if (NSPointInRect([self convertPoint:inWindow fromView:nil], self.bounds)) return;
  *over = NO;
  self.onMouseLeave(@{@"screenX": @(inWindow.x), @"screenY": @(inWindow.y)});
}

@end

// Process-lifetime sleep prevention state (accessed on the main queue).
static IOPMAssertionID UmbraticSleepAssertion = kIOPMNullAssertionID;
static id UmbraticSleepActivity = nil;
static NSString *UmbraticLidSentinelPath = nil;
static BOOL UmbraticLidBusy = NO;
static BOOL UmbraticTerminateAcked = NO;
// A notification clicked before the interface listened (the click opened the app): told once it listens.
static NSDictionary *UmbraticPendingNotificationClick = nil;
static BOOL UmbraticNotificationClickHeard = NO;

// macos/Umbratic-macOS/AppDelegate.mm: starts the engine again on the interface's Try again.
void UmbraticRestartEngine(void (^completion)(NSDictionary *engine));

@class UmbraticWindow;
static __weak UmbraticWindow *UmbraticActiveWindowModule = nil;

@interface UmbraticMenuActionTarget : NSObject
@property (nonatomic, copy) NSString *chosenId;
- (void)choose:(NSMenuItem *)sender;
@end

@implementation UmbraticMenuActionTarget
- (void)choose:(NSMenuItem *)sender
{
  if ([sender.representedObject isKindOfClass:NSString.class]) {
    self.chosenId = (NSString *)sender.representedObject;
  }
}
@end

static NSString *UmbraticDataRoot(void)
{
  return UMResolvedDataRoot();
}

static NSString *UmbraticShellQuote(NSString *value)
{
  return [NSString stringWithFormat:@"'%@'", [value stringByReplacingOccurrencesOfString:@"'" withString:@"'\\''"]];
}

// Keeps the Mac and its screen on for as long as Umbratic is open, agents at work or not: an assertion against the
// display's idle sleep holds off the system's idle sleep with it.
static void UmbraticApplyKeepAwake(BOOL awake)
{
  if (awake) {
    if (UmbraticSleepAssertion == kIOPMNullAssertionID) {
      IOPMAssertionCreateWithName(
        kIOPMAssertionTypePreventUserIdleDisplaySleep,
        kIOPMAssertionLevelOn,
        CFSTR("Umbratic is open"),
        &UmbraticSleepAssertion
      );
    }
    if (!UmbraticSleepActivity) {
      UmbraticSleepActivity = [NSProcessInfo.processInfo
        beginActivityWithOptions:(NSActivityIdleDisplaySleepDisabled | NSActivityIdleSystemSleepDisabled | NSActivityAutomaticTerminationDisabled | NSActivitySuddenTerminationDisabled)
        reason:@"Umbratic keep awake"];
    }
  } else {
    if (UmbraticSleepAssertion != kIOPMNullAssertionID) {
      IOPMAssertionRelease(UmbraticSleepAssertion);
      UmbraticSleepAssertion = kIOPMNullAssertionID;
    }
    if (UmbraticSleepActivity) {
      [NSProcessInfo.processInfo endActivity:UmbraticSleepActivity];
      UmbraticSleepActivity = nil;
    }
  }
}

static void UmbraticStopLidWatchdog(void)
{
  if (UmbraticLidSentinelPath) {
    [NSFileManager.defaultManager removeItemAtPath:UmbraticLidSentinelPath error:nil];
    UmbraticLidSentinelPath = nil;
  }
}

// Called from AppDelegate applicationWillTerminate: so sleep is always restored immediately on quit.
void UmbraticReleaseKeepAwake(void)
{
  UmbraticStopLidWatchdog();
  UmbraticApplyKeepAwake(NO);
}

// The window's own color: white in light appearance, #1C1C1E in dark. A dynamic color, so the
// window follows the system when the appearance is "system". The app delegate uses it too.
NSColor *UmbraticWindowBackground(void)
{
  static NSColor *color;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    color = [NSColor colorWithName:@"UmbraticWindowBackground" dynamicProvider:^NSColor *(NSAppearance *appearance) {
      BOOL dark = [[appearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]] isEqualToString:NSAppearanceNameDarkAqua];
      return dark ? [NSColor colorWithSRGBRed:0x1C / 255.0 green:0x1C / 255.0 blue:0x1E / 255.0 alpha:1] : NSColor.whiteColor;
    }];
  });
  return color;
}

// What the window adds to React Native, ported from Relua's module:
// - setDragRegion: the interface draws its own title bar and reports the empty stretch of it, in window points
//   from the window's top-left (as measureInWindow gives them). A press there drags the window; a double-click
//   does what the person chose in System Settings (zoom by default). setDragRegion(0, 0, 0, 0) clears it.
// - configureShortcuts and the UmbraticShortcut event: the keys the interface handles itself.
// - setAppearance: system, light or dark.
@interface UmbraticWindow : RCTEventEmitter <RCTBridgeModule>
@end

@implementation UmbraticWindow {
  id _dragMonitor;
  NSRect _dragRegion;
  id _keyMonitor;
  id _cursorMonitor;
  id _resignKeyObserver;
  id _becomeKeyObserver;
  id _closeObserver;
  BOOL _observing;
  NSCursor *_lockedCursor;
  BOOL _cursorReassertPending;
  NSSet<NSString *> *_shortcuts;
  NSSet<NSString *> *_typingShortcuts;
  BOOL _recordShortcut;
  id _dictationStartObserver;
  id _dictationEndObserver;
  id _textEditObserver;
  id _textChangeObserver;
  BOOL _dictating;
  __weak NSTextView *_unreportedTextView;
}

RCT_EXPORT_MODULE(UmbraticWindow)

+ (BOOL)requiresMainQueueSetup { return NO; }

// Every method touches AppKit.
- (dispatch_queue_t)methodQueue { return dispatch_get_main_queue(); }

- (NSArray<NSString *> *)supportedEvents { return @[@"UmbraticShortcut", @"UmbraticWindowState", @"UmbraticWillTerminate", @"UmbraticNotificationClick", @"UmbraticDictation", @"UmbraticEngineStopped"]; }

- (instancetype)init
{
  if ((self = [super init])) {
    UmbraticActiveWindowModule = self;
    UmbraticNotificationClickHeard = NO;
    [self startWatchingDictation];
  }
  return self;
}

- (void)notifyWillTerminate
{
  if (!_observing) {
    UmbraticTerminateAcked = YES;
    return;
  }
  UmbraticTerminateAcked = NO;
  [self sendEventWithName:@"UmbraticWillTerminate" body:@{}];
}

RCT_EXPORT_METHOD(ackTerminate)
{
  UmbraticTerminateAcked = YES;
}

#pragma mark - Dragging

RCT_EXPORT_METHOD(setDragRegion:(double)x y:(double)y width:(double)width height:(double)height)
{
  _dragRegion = NSMakeRect(x, y, MAX(0, width), MAX(0, height));
  if (width <= 0 || height <= 0) {
    [self removeDragMonitor];
    return;
  }
  // Keep a single persistent monitor and update _dragRegion in place so resize/layout never churns NSEvent monitors.
  if (_dragMonitor) return;
  __weak UmbraticWindow *weakSelf = self;
  _dragMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *event) {
    UmbraticWindow *strongSelf = weakSelf;
    NSWindow *window = event.window;
    if (!strongSelf || !window || window != NSApp.mainWindow || (window.styleMask & NSWindowStyleMaskFullScreen)) return event;
    NSView *content = window.contentView;
    NSPoint point = [content convertPoint:event.locationInWindow fromView:nil];
    if (!content.isFlipped) point.y = NSHeight(content.bounds) - point.y;
    if (!NSPointInRect(point, strongSelf->_dragRegion)) return event;
    if (event.clickCount == 2) {
      NSString *action = [NSUserDefaults.standardUserDefaults stringForKey:@"AppleActionOnDoubleClick"];
      // Run zoom/minimize on the next main-queue turn so AppKit finishes mouse-down delivery before animating the window.
      dispatch_async(dispatch_get_main_queue(), ^{
        if ([action isEqualToString:@"Minimize"]) [window miniaturize:nil];
        else if (![action isEqualToString:@"None"]) [window zoom:nil];
      });
    } else if (event.clickCount == 1) {
      [window performWindowDragWithEvent:event];
    }
    return nil;
  }];
}

- (void)removeDragMonitor
{
  if (_dragMonitor) {
    [NSEvent removeMonitor:_dragMonitor];
    _dragMonitor = nil;
  }
}

#pragma mark - Shortcuts

// Chords are named as the interface names them: "Mod" for Command, then "Alt" and "Shift", then the key
// ("Mod+Shift+K", "Mod+,", "Enter", "ArrowUp", "Space"). A chord the interface has not asked for, and any
// chord but Escape while a text field has the focus, goes on to AppKit, so the Edit menu's keys keep working
// in text. While recording, every key is sent. Typing shortcuts reach the interface from a text field too,
// with the field's text, which may be newer than its last change event.
- (void)startObserving
{
  _observing = YES;
  UmbraticActiveWindowModule = self;
  __weak UmbraticWindow *weakSelf = self;
  if (!_resignKeyObserver) {
    _resignKeyObserver = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidResignKeyNotification
                                                                         object:nil
                                                                          queue:NSOperationQueue.mainQueue
                                                                     usingBlock:^(NSNotification *note) {
      UmbraticWindow *strongSelf = weakSelf;
      if (!strongSelf || !strongSelf->_observing) return;
      if (note.object == NSApp.mainWindow) {
        [strongSelf sendEventWithName:@"UmbraticWindowState" body:@{@"active": @NO}];
      }
    }];
  }
  if (!_becomeKeyObserver) {
    _becomeKeyObserver = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidBecomeKeyNotification
                                                                         object:nil
                                                                          queue:NSOperationQueue.mainQueue
                                                                     usingBlock:^(NSNotification *note) {
      UmbraticWindow *strongSelf = weakSelf;
      if (!strongSelf || !strongSelf->_observing) return;
      if (note.object == NSApp.mainWindow) {
        [strongSelf sendEventWithName:@"UmbraticWindowState" body:@{@"active": @YES}];
      }
    }];
  }
  if (!_closeObserver) {
    // Closing the window leaves Umbratic running in the background: the person is no longer looking at it.
    _closeObserver = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification
                                                                     object:nil
                                                                      queue:NSOperationQueue.mainQueue
                                                                 usingBlock:^(NSNotification *note) {
      UmbraticWindow *strongSelf = weakSelf;
      if (!strongSelf || !strongSelf->_observing) return;
      if (note.object == NSApp.mainWindow) {
        [strongSelf sendEventWithName:@"UmbraticWindowState" body:@{@"active": @NO}];
      }
    }];
  }
  if (_keyMonitor) return;
  _keyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
    UmbraticWindow *strongSelf = weakSelf;
    if (!strongSelf || !NSApp.isActive || event.window != NSApp.keyWindow || event.modifierFlags & NSEventModifierFlagControl) return event;
    NSString *key = @{@123:@"ArrowLeft", @124:@"ArrowRight", @125:@"ArrowDown", @126:@"ArrowUp", @116:@"PageUp", @121:@"PageDown", @49:@"Space", @36:@"Enter", @76:@"Enter", @51:@"Backspace", @117:@"Delete", @115:@"Home", @119:@"End", @53:@"Escape", @48:@"Tab"}[@(event.keyCode)];
    if (!key) key = [event charactersByApplyingModifiers:0].uppercaseString;
    if (!key.length || [key isEqual:@"Tab"]) return event;
    NSMutableArray *parts = [NSMutableArray new];
    if (event.modifierFlags & NSEventModifierFlagCommand) [parts addObject:@"Mod"];
    if (event.modifierFlags & NSEventModifierFlagOption) [parts addObject:@"Alt"];
    if (event.modifierFlags & NSEventModifierFlagShift) [parts addObject:@"Shift"];
    [parts addObject:key];
    NSString *chord = [parts componentsJoinedByString:@"+"];
    NSResponder *responder = event.window.firstResponder;
    BOOL editing = [responder isKindOfClass:NSTextView.class] || [responder isKindOfClass:NSTextField.class];
    // An open input method composition owns Return until it is committed.
    BOOL composing = [responder isKindOfClass:NSTextView.class] && [(NSTextView *)responder hasMarkedText];
    BOOL typing = !strongSelf->_recordShortcut && editing && !composing && [strongSelf->_typingShortcuts containsObject:chord];
    BOOL escape = [chord isEqual:@"Escape"];
    if (!strongSelf->_recordShortcut && !typing && (![strongSelf->_shortcuts containsObject:chord] || (editing && !escape) || (composing && escape))) return event;
    NSMutableDictionary *payload = [@{@"chord": chord, @"repeat": @(event.isARepeat)} mutableCopy];
    if (typing) {
      if ([responder isKindOfClass:NSTextView.class]) payload[@"text"] = [(NSTextView *)responder string];
      else payload[@"text"] = [(NSTextField *)responder stringValue];
    }
    [strongSelf sendEventWithName:@"UmbraticShortcut" body:payload];
    return nil;
  }];
}

- (void)stopObserving
{
  _observing = NO;
  if (_keyMonitor) {
    [NSEvent removeMonitor:_keyMonitor];
    _keyMonitor = nil;
  }
  if (_resignKeyObserver) {
    [NSNotificationCenter.defaultCenter removeObserver:_resignKeyObserver];
    _resignKeyObserver = nil;
  }
  if (_becomeKeyObserver) {
    [NSNotificationCenter.defaultCenter removeObserver:_becomeKeyObserver];
    _becomeKeyObserver = nil;
  }
  if (_closeObserver) {
    [NSNotificationCenter.defaultCenter removeObserver:_closeObserver];
    _closeObserver = nil;
  }
}

RCT_EXPORT_METHOD(configureShortcuts:(NSArray<NSString *> *)chords recording:(BOOL)recording typingShortcuts:(NSArray<NSString *> *)typingShortcuts)
{
  _shortcuts = [NSSet setWithArray:chords ?: @[]];
  _recordShortcut = recording;
  _typingShortcuts = [NSSet setWithArray:typingShortcuts ?: @[]];
}

#pragma mark - Appearance

RCT_EXPORT_METHOD(setAppearance:(NSString *)theme)
{
  if (![@[@"system", @"light", @"dark"] containsObject:theme]) return;
  NSAppearance *appearance = [theme isEqual:@"system"] ? nil : [NSAppearance appearanceNamed:[theme isEqual:@"dark"] ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
  NSApp.appearance = appearance;
  for (NSWindow *window in NSApp.windows) {
    // Only the app's own titled windows: the menu bar item lives in a borderless window of the system's, which
    // keeps the bar's appearance and stays clear behind the icon.
    if (!(window.styleMask & NSWindowStyleMaskTitled)) continue;
    window.appearance = appearance;
    window.backgroundColor = UmbraticWindowBackground();
  }
}

#pragma mark - Cursor

- (void)clearCursorLock
{
  if (_cursorMonitor) {
    [NSEvent removeMonitor:_cursorMonitor];
    _cursorMonitor = nil;
  }
  _lockedCursor = nil;
  _cursorReassertPending = NO;
}

RCT_EXPORT_METHOD(setCursor:(NSString *)kind)
{
  [self clearCursorLock];
  NSCursor *cursor = nil;
  if ([kind isEqualToString:@"col-resize"] || [kind isEqualToString:@"ew-resize"]) {
    if (@available(macOS 15.0, *)) {
      cursor = [NSCursor columnResizeCursor];
    } else {
      cursor = [NSCursor resizeLeftRightCursor];
    }
  } else if ([kind isEqualToString:@"pointer"]) {
    cursor = [NSCursor pointingHandCursor];
  } else if ([kind isEqualToString:@"arrow"]) {
    // Over a menu or a panel that floats over the window: what lies under it does not say what the cursor is.
    cursor = [NSCursor arrowCursor];
  }
  if (!cursor) {
    [[NSCursor arrowCursor] set];
    NSWindow *window = NSApp.mainWindow;
    if (window.contentView) [window invalidateCursorRectsForView:window.contentView];
    return;
  }
  _lockedCursor = cursor;
  [cursor set];
  __weak UmbraticWindow *weakSelf = self;
  _cursorMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:(NSEventMaskLeftMouseDragged | NSEventMaskMouseMoved | NSEventMaskCursorUpdate) handler:^NSEvent *(NSEvent *event) {
    UmbraticWindow *strongSelf = weakSelf;
    if (!strongSelf || !strongSelf->_lockedCursor) return event;
    [strongSelf->_lockedCursor set];
    if (event.type == NSEventTypeCursorUpdate) return nil;
    // A text view sets the text cursor as a move reaches it, wherever the pointer is inside it and whatever covers
    // it: the chat under a menu, the composer under the team. Coalesce to one main-queue re-assert per runloop turn
    // so high-frequency pointer moves do not flood the main queue.
    if (!strongSelf->_cursorReassertPending) {
      strongSelf->_cursorReassertPending = YES;
      dispatch_async(dispatch_get_main_queue(), ^{
        UmbraticWindow *later = weakSelf;
        if (!later) return;
        later->_cursorReassertPending = NO;
        if (later->_lockedCursor) [later->_lockedCursor set];
      });
    }
    return event;
  }];
}

#pragma mark - Dictation

static BOOL IsTextResponder(NSResponder *responder)
{
  return [responder isKindOfClass:NSTextView.class] || [responder isKindOfClass:NSTextField.class];
}

RCT_EXPORT_METHOD(startDictation)
{
  NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
  if (!window) return;
  if (IsTextResponder(window.firstResponder)) {
    [NSApp sendAction:@selector(startDictation:) to:nil from:nil];
    return;
  }
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(50 * NSEC_PER_MSEC)), dispatch_get_main_queue(), ^{
    NSWindow *active = NSApp.keyWindow ?: NSApp.mainWindow;
    if (active && IsTextResponder(active.firstResponder)) {
      [NSApp sendAction:@selector(startDictation:) to:nil from:nil];
    }
  });
}

// Whether Umbratic may hear the microphone; the first time, macOS asks the person. Dictation with a model asks this
// before the engine opens the microphone: the engine is the app's own to the system, and hears silence until allowed.
RCT_EXPORT_METHOD(requestMicrophone:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
    resolve(@(granted));
  }];
}

// The Edit menu's Stop Dictation: AppKit has the action (-[NSApplication stopDictation:]) but does not declare it.
RCT_EXPORT_METHOD(stopDictation)
{
  SEL stop = NSSelectorFromString(@"stopDictation:");
  if ([NSApp respondsToSelector:stop]) [NSApp sendAction:stop to:NSApp from:nil];
}

// AppKit's names for its dictation notifications. They are exported but not declared, so they are looked up, and an
// AppKit without them simply never reports.
static NSString *UmbraticAppKitName(const char *symbol)
{
  NSString *__unsafe_unretained *name = (NSString *__unsafe_unretained *)dlsym(RTLD_DEFAULT, symbol);
  return name ? *name : nil;
}

// Two things the message box needs to know of the system's dictation:
// - When it starts and ends (the person pressed Escape or Done, or it timed out), sent as UmbraticDictation
//   {active}, so the mic button shows what the system is really doing.
// - What it types. Dictation holds the words it is still hearing as marked text, and NSTextView reports marked text
//   to its delegate (React Native) only once it is committed: until then the field's text, height and the draft
//   all stay behind what is on screen. An edit to the focused React Native field that came with no
//   NSTextDidChangeNotification is reported on the next turn, as AppKit reports a commit.
- (void)startWatchingDictation
{
  NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
  __weak UmbraticWindow *weakSelf = self;
  NSString *started = UmbraticAppKitName("_NSTextInputContextDictationDidStartNotification");
  NSString *ended = UmbraticAppKitName("_NSTextInputContextDictationDidEndNotification");
  if (started && ended) {
    _dictationStartObserver = [center addObserverForName:started object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
      UmbraticWindow *strongSelf = weakSelf;
      if (!strongSelf) return;
      strongSelf->_dictating = YES;
      if (strongSelf->_observing) [strongSelf sendEventWithName:@"UmbraticDictation" body:@{@"active": @YES}];
    }];
    _dictationEndObserver = [center addObserverForName:ended object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
      UmbraticWindow *strongSelf = weakSelf;
      if (!strongSelf) return;
      strongSelf->_dictating = NO;
      if (strongSelf->_observing) [strongSelf sendEventWithName:@"UmbraticDictation" body:@{@"active": @NO}];
    }];
  }
  _textEditObserver = [center addObserverForName:NSTextStorageDidProcessEditingNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
    UmbraticWindow *strongSelf = weakSelf;
    NSTextStorage *storage = note.object;
    if (!strongSelf || !NSThread.isMainThread || !(storage.editedMask & NSTextStorageEditedCharacters)) return;
    NSResponder *responder = NSApp.keyWindow.firstResponder;
    if (![responder isKindOfClass:NSTextView.class]) return;
    NSTextView *textView = (NSTextView *)responder;
    if (textView.textStorage != storage || ![NSStringFromClass(textView.class) hasPrefix:@"RCT"]) return;
    BOOL scheduled = strongSelf->_unreportedTextView != nil;
    strongSelf->_unreportedTextView = textView;
    if (scheduled) return;
    // Not while AppKit is still processing the edit: on the next turn, by when a typed or committed change has
    // been reported and cleared this.
    dispatch_async(dispatch_get_main_queue(), ^{
      UmbraticWindow *later = weakSelf;
      if (!later) return;
      NSTextView *unreported = later->_unreportedTextView;
      later->_unreportedTextView = nil;
      // Text set by the interface itself is not reported back to it; only what is being dictated or composed is.
      if (!unreported || !(unreported.hasMarkedText || later->_dictating)) return;
      [NSNotificationCenter.defaultCenter postNotificationName:NSTextDidChangeNotification object:unreported];
    });
  }];
  _textChangeObserver = [center addObserverForName:NSTextDidChangeNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
    UmbraticWindow *strongSelf = weakSelf;
    if (strongSelf && NSThread.isMainThread && note.object == strongSelf->_unreportedTextView) strongSelf->_unreportedTextView = nil;
  }];
}

- (void)stopWatchingDictation
{
  NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
  for (id observer in @[_dictationStartObserver ?: NSNull.null, _dictationEndObserver ?: NSNull.null,
                        _textEditObserver ?: NSNull.null, _textChangeObserver ?: NSNull.null]) {
    if (observer != NSNull.null) [center removeObserver:observer];
  }
  _dictationStartObserver = _dictationEndObserver = _textEditObserver = _textChangeObserver = nil;
  _unreportedTextView = nil;
}

#pragma mark - Text Editing

static void UmbraticScrollTextViewCaret(NSTextView *textView)
{
  if (!textView) return;
  NSLayoutManager *lm = textView.layoutManager;
  NSTextContainer *tc = textView.textContainer;
  if (lm && tc) {
    [lm ensureLayoutForTextContainer:tc];
  }
  if (textView.enclosingScrollView) {
    [textView.enclosingScrollView layoutSubtreeIfNeeded];
  }
  NSRange sel = textView.selectedRange;
  NSUInteger len = textView.string.length;
  if (sel.location == NSNotFound || sel.location > len) {
    sel = NSMakeRange(len, 0);
  }
  // When the caret sits right after a trailing newline, AppKit's extra empty line sits in extraLineFragmentRect
  // and scrollRangeToVisible: on the zero-length range at `len` can leave it scrolled just out of sight.
  if (lm && tc && sel.location == len && len > 0 && [textView.string characterAtIndex:len - 1] == '\n') {
    NSRect extra = lm.extraLineFragmentRect;
    if (!NSIsEmptyRect(extra)) {
      NSPoint origin = textView.textContainerOrigin;
      extra.origin.x += origin.x;
      extra.origin.y += origin.y;
      extra.size.height += 4;
      [textView scrollRectToVisible:extra];
      return;
    }
  }
  if (lm && tc && len > 0) {
    NSUInteger charIdx = sel.location < len ? sel.location : len - 1;
    NSRange glyphRange = [lm glyphRangeForCharacterRange:NSMakeRange(charIdx, 1) actualCharacterRange:nil];
    if (glyphRange.length > 0) {
      NSRect rect = [lm boundingRectForGlyphRange:glyphRange inTextContainer:tc];
      NSPoint origin = textView.textContainerOrigin;
      rect.origin.x += origin.x;
      rect.origin.y += origin.y;
      rect.size.height += 4;
      [textView scrollRectToVisible:rect];
      return;
    }
  }
  [textView scrollRangeToVisible:sel];
}

RCT_EXPORT_METHOD(scrollCaretIntoView)
{
  dispatch_async(dispatch_get_main_queue(), ^{
    NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
    if (!window || ![window.firstResponder isKindOfClass:NSTextView.class]) return;
    NSTextView *textView = (NSTextView *)window.firstResponder;
    UmbraticScrollTextViewCaret(textView);
    // Re-check once after Yoga finishes committing any multiline TextInput height growth.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(35 * NSEC_PER_MSEC)), dispatch_get_main_queue(), ^{
      NSWindow *active = NSApp.keyWindow ?: NSApp.mainWindow;
      if (!active || active.firstResponder != textView) return;
      UmbraticScrollTextViewCaret(textView);
    });
  });
}

#pragma mark - Context Menu

RCT_EXPORT_METHOD(showContextMenu:(NSArray<NSDictionary *> *)items resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  dispatch_async(dispatch_get_main_queue(), ^{
    NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
    NSView *view = window.contentView;
    if (!window || !view || !items.count) {
      resolve(NSNull.null);
      return;
    }
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
    menu.autoenablesItems = NO;
    UmbraticMenuActionTarget *target = [UmbraticMenuActionTarget new];
    for (id raw in items) {
      if (![raw isKindOfClass:NSDictionary.class]) continue;
      NSDictionary *entry = (NSDictionary *)raw;
      if ([entry[@"separator"] boolValue]) {
        [menu addItem:NSMenuItem.separatorItem];
        continue;
      }
      NSString *itemId = [entry[@"id"] isKindOfClass:NSString.class] ? (NSString *)entry[@"id"] : nil;
      NSString *label = [entry[@"label"] isKindOfClass:NSString.class] ? (NSString *)entry[@"label"] : nil;
      if (!itemId.length || !label.length) continue;
      NSMenuItem *menuItem = [[NSMenuItem alloc] initWithTitle:label action:@selector(choose:) keyEquivalent:@""];
      menuItem.target = target;
      menuItem.representedObject = itemId;
      menuItem.enabled = ![entry[@"disabled"] boolValue];
      if ([entry[@"destructive"] boolValue] && menuItem.enabled) {
        menuItem.attributedTitle = [[NSAttributedString alloc] initWithString:label attributes:@{
          NSFontAttributeName: [NSFont menuFontOfSize:0],
          NSForegroundColorAttributeName: NSColor.systemRedColor,
        }];
      }
      [menu addItem:menuItem];
    }
    if (!menu.itemArray.count) {
      resolve(NSNull.null);
      return;
    }
    [self clearCursorLock];
    NSPoint screenPoint = NSEvent.mouseLocation;
    NSPoint windowPoint = [window convertPointFromScreen:screenPoint];
    NSPoint viewPoint = [view convertPoint:windowPoint fromView:nil];
    [menu popUpMenuPositioningItem:nil atLocation:viewPoint inView:view];
    resolve(target.chosenId ?: (id)NSNull.null);
  });
}

#pragma mark - Images

static NSString *UmbraticDetectImageExt(NSData *data)
{
  if (data.length < 4) return nil;
  const uint8_t *b = (const uint8_t *)data.bytes;
  if (data.length >= 8 && b[0] == 0x89 && b[1] == 0x50 && b[2] == 0x4E && b[3] == 0x47) return @"png";
  if (b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF) return @"jpg";
  if (b[0] == 'G' && b[1] == 'I' && b[2] == 'F' && b[3] == '8') return @"gif";
  if (data.length >= 12 && b[0] == 'R' && b[1] == 'I' && b[2] == 'F' && b[3] == 'F' && b[8] == 'W' && b[9] == 'E' && b[10] == 'B' && b[11] == 'P') return @"webp";
  if ((b[0] == 'I' && b[1] == 'I' && b[2] == 0x2A && b[3] == 0x00) || (b[0] == 'M' && b[1] == 'M' && b[2] == 0x00 && b[3] == 0x2A)) return @"tiff";
  if (b[0] == 'B' && b[1] == 'M') return @"bmp";
  return nil;
}

static NSData *UmbraticReadImageSource(NSString *uriOrPath, NSString **outExt)
{
  if (!uriOrPath.length) return nil;
  NSData *data = nil;
  NSString *hintExt = nil;
  if ([uriOrPath hasPrefix:@"data:"]) {
    NSRange comma = [uriOrPath rangeOfString:@","];
    if (comma.location == NSNotFound) return nil;
    NSString *header = [uriOrPath substringToIndex:comma.location].lowercaseString;
    NSString *payload = [uriOrPath substringFromIndex:comma.location + 1];
    if ([header containsString:@"image/jpeg"] || [header containsString:@"image/jpg"]) hintExt = @"jpg";
    else if ([header containsString:@"image/webp"]) hintExt = @"webp";
    else if ([header containsString:@"image/gif"]) hintExt = @"gif";
    else if ([header containsString:@"image/tiff"] || [header containsString:@"image/tif"]) hintExt = @"tiff";
    else if ([header containsString:@"image/bmp"]) hintExt = @"bmp";
    else hintExt = @"png";
    if ([header containsString:@";base64"]) {
      data = [[NSData alloc] initWithBase64EncodedString:payload options:NSDataBase64DecodingIgnoreUnknownCharacters];
    } else {
      NSString *decoded = [payload stringByRemovingPercentEncoding];
      data = [decoded dataUsingEncoding:NSUTF8StringEncoding];
    }
  } else {
    NSString *path = uriOrPath;
    if ([uriOrPath hasPrefix:@"file://"]) {
      NSString *raw = [uriOrPath substringFromIndex:7];
      NSString *decoded = [raw stringByRemovingPercentEncoding] ?: raw;
      if ([NSFileManager.defaultManager fileExistsAtPath:decoded]) {
        path = decoded;
      } else {
        NSURL *url = [NSURL URLWithString:uriOrPath];
        if (url.isFileURL && url.path.length) path = url.path;
        else path = decoded;
      }
    }
    NSString *ext = path.pathExtension.lowercaseString;
    hintExt = ext.length ? ext : @"png";
    data = [NSData dataWithContentsOfFile:path];
  }
  if (outExt) {
    *outExt = UmbraticDetectImageExt(data) ?: (hintExt.length ? hintExt : @"png");
  }
  return data;
}

static NSData *UmbraticConvertToPNG(NSImage *image)
{
  NSData *tiffData = image.TIFFRepresentation;
  if (!tiffData.length) return nil;
  NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:tiffData];
  return [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
}

RCT_EXPORT_METHOD(copyImage:(NSString *)uriOrPath resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  NSString *ext = nil;
  NSData *data = UmbraticReadImageSource(uriOrPath, &ext);
  if (!data.length) {
    reject(@"not_found", @"Could not read the image.", nil);
    return;
  }
  NSImage *image = [[NSImage alloc] initWithData:data];
  if (!image) {
    reject(@"invalid_image", @"Could not decode the image.", nil);
    return;
  }
  NSData *pngData = [ext isEqualToString:@"png"] ? data : UmbraticConvertToPNG(image);
  NSData *tiffData = image.TIFFRepresentation;
  NSPasteboard *pb = NSPasteboard.generalPasteboard;
  [pb clearContents];
  NSPasteboardItem *item = [NSPasteboardItem new];
  if (pngData.length) [item setData:pngData forType:NSPasteboardTypePNG];
  if (tiffData.length) [item setData:tiffData forType:NSPasteboardTypeTIFF];
  BOOL ok = [pb writeObjects:@[item]];
  if (!ok) {
    ok = [pb writeObjects:@[image]];
  }
  resolve(@(ok));
}

RCT_EXPORT_METHOD(saveImage:(NSString *)uriOrPath suggestedName:(NSString *)suggestedName resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  NSString *ext = @"png";
  NSData *data = UmbraticReadImageSource(uriOrPath, &ext);
  if (!data.length) {
    reject(@"not_found", @"Could not read the image.", nil);
    return;
  }
  // Pasted clipboard images on macOS are often TIFF; transcode TIFF/BMP to PNG when saving as `.png` (the default).
  NSString *saveExt = ([ext isEqualToString:@"tiff"] || [ext isEqualToString:@"bmp"]) ? @"png" : ext;
  NSData *payload = data;
  if ([saveExt isEqualToString:@"png"] && ![ext isEqualToString:@"png"]) {
    NSImage *image = [[NSImage alloc] initWithData:data];
    NSData *pngData = image ? UmbraticConvertToPNG(image) : nil;
    if (pngData.length) payload = pngData;
  }
  NSSavePanel *panel = [NSSavePanel savePanel];
  panel.canCreateDirectories = YES;
  NSString *trimmed = [suggestedName stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  if (trimmed.length) {
    panel.nameFieldStringValue = trimmed.pathExtension.length ? trimmed : [trimmed stringByAppendingPathExtension:saveExt ?: @"png"];
  } else {
    panel.nameFieldStringValue = [@"image" stringByAppendingPathExtension:saveExt ?: @"png"];
  }
  void (^finish)(NSModalResponse) = ^(NSModalResponse response) {
    if (response != NSModalResponseOK || !panel.URL) {
      resolve(@(NO));
      return;
    }
    NSError *err = nil;
    if ([payload writeToURL:panel.URL options:NSDataWritingAtomic error:&err]) {
      resolve(@(YES));
    } else {
      reject(@"io", err.localizedDescription ?: @"Could not save the image.", err);
    }
  };
  NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
  if (window) {
    [panel beginSheetModalForWindow:window completionHandler:finish];
  } else {
    [panel beginWithCompletionHandler:finish];
  }
}

#pragma mark - Keep awake

RCT_EXPORT_METHOD(setKeepAwake:(BOOL)awake)
{
  UmbraticApplyKeepAwake(awake);
  if (!awake) {
    UmbraticStopLidWatchdog();
  }
}

RCT_EXPORT_METHOD(getKeepAwakeLidClosed:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  BOOL active = UmbraticLidSentinelPath != nil && [NSFileManager.defaultManager fileExistsAtPath:UmbraticLidSentinelPath];
  if (!active && UmbraticLidSentinelPath) {
    UmbraticLidSentinelPath = nil;
  }
  resolve(@(active));
}

RCT_EXPORT_METHOD(setKeepAwakeLidClosed:(BOOL)enabled resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  if (!enabled) {
    UmbraticStopLidWatchdog();
    resolve(@(NO));
    return;
  }
  if (UmbraticLidSentinelPath && [NSFileManager.defaultManager fileExistsAtPath:UmbraticLidSentinelPath]) {
    resolve(@(YES));
    return;
  }
  if (UmbraticLidBusy) {
    reject(@"busy", @"Already waiting for administrator permission.", nil);
    return;
  }

  NSString *folder = UmbraticDataRoot();
  NSError *dirError = nil;
  if (![NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions: @0700} error:&dirError]) {
    reject(@"io", @"Could not prepare the Umbratic data folder.", dirError);
    return;
  }
  NSString *sentinelPath = [folder stringByAppendingPathComponent:[NSString stringWithFormat:@".awake-lid-%d", (int)getpid()]];
  if (![@"1\n" writeToFile:sentinelPath atomically:YES encoding:NSUTF8StringEncoding error:&dirError]) {
    reject(@"io", @"Could not create the lid-awake watchdog file.", dirError);
    return;
  }
  [NSFileManager.defaultManager setAttributes:@{NSFilePosixPermissions: @0600} ofItemAtPath:sentinelPath error:nil];

  UmbraticLidBusy = YES;
  NSString *quotedSentinel = UmbraticShellQuote(sentinelPath);
  // Uses a detached root watchdog bound to our PID and user-owned sentinel file: deleting the sentinel (turning the
  // switch off or quitting), crashing, or battery dropping to <=15% on battery power restores `pmset -a disablesleep 0`.
  NSString *shellCmd = [NSString stringWithFormat:
    @"/usr/bin/pmset -a disablesleep 1 || exit 1\n"
    @"/usr/bin/nohup /bin/sh -c '"
    @"pid=\"$1\"; sentinel=\"$2\"; "
    @"cleanup() { /usr/bin/pmset -a disablesleep 0 >/dev/null 2>&1; /bin/rm -f \"$sentinel\" >/dev/null 2>&1; }; "
    @"trap cleanup EXIT INT TERM HUP; "
    @"while /bin/kill -0 \"$pid\" 2>/dev/null && [ -f \"$sentinel\" ]; do "
    @"batt=$(/usr/bin/pmset -g batt 2>/dev/null); "
    @"case \"$batt\" in *\"Battery Power\"*) "
    @"pct=$(printf \"%%s\\n\" \"$batt\" | /usr/bin/sed -n \"s/.*[[:space:]]\\\\([0-9][0-9]*\\\\)%%.*/\\\\1/p\" | /usr/bin/head -n 1); "
    @"if [ -n \"$pct\" ] && [ \"$pct\" -le 15 ] 2>/dev/null; then break; fi ;; "
    @"esac; "
    @"/bin/sleep 2; "
    @"done' _ %d %@ >/dev/null 2>&1 </dev/null &",
    (int)getpid(), quotedSentinel];

  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:@"/usr/bin/osascript"];
    task.arguments = @[
      @"-e", @"on run argv",
      @"-e", @"do shell script (item 1 of argv) with administrator privileges",
      @"-e", @"end run",
      @"--", shellCmd,
    ];
    NSPipe *stderrPipe = [NSPipe pipe];
    task.standardOutput = [NSFileHandle fileHandleWithNullDevice];
    task.standardError = stderrPipe;

    NSError *launchError = nil;
    BOOL launched = [task launchAndReturnError:&launchError];
    NSString *stderrText = @"";
    int status = -1;
    if (launched) {
      NSData *errData = [stderrPipe.fileHandleForReading readDataToEndOfFile];
      [task waitUntilExit];
      status = task.terminationStatus;
      if (errData.length) {
        stderrText = [[NSString alloc] initWithData:errData encoding:NSUTF8StringEncoding] ?: @"";
      }
    }

    dispatch_async(dispatch_get_main_queue(), ^{
      UmbraticLidBusy = NO;
      if (launched && status == 0) {
        if (UmbraticSleepAssertion == kIOPMNullAssertionID) {
          // Keep computer awake was turned off while the permission dialog was open: restore immediately.
          [NSFileManager.defaultManager removeItemAtPath:sentinelPath error:nil];
          resolve(@(NO));
          return;
        }
        UmbraticLidSentinelPath = sentinelPath;
        resolve(@(YES));
      } else {
        [NSFileManager.defaultManager removeItemAtPath:sentinelPath error:nil];
        if ([stderrText containsString:@"User canceled"] || [stderrText containsString:@"-128"]) {
          reject(@"cancelled", @"Administrator permission was cancelled.", nil);
        } else {
          reject(@"failed", @"Could not disable lid sleep.", launchError);
        }
      }
    });
  });
}

#pragma mark - Notifications

// Asks for permission the first time; macOS remembers the answer and asks no more.
RCT_EXPORT_METHOD(notify:(NSDictionary *)notice)
{
  UNMutableNotificationContent *content = [UNMutableNotificationContent new];
  content.title = [notice[@"title"] isKindOfClass:NSString.class] ? notice[@"title"] : @"Umbratic";
  content.body = [notice[@"body"] isKindOfClass:NSString.class] ? notice[@"body"] : @"";
  // Silent only when Settings › Notifications › Notification sound is off.
  content.sound = [notice[@"sound"] isEqual:@NO] ? nil : UNNotificationSound.defaultSound;
  NSMutableDictionary *target = [NSMutableDictionary new];
  for (NSString *key in @[@"channelId", @"taskId", @"computer"]) {
    if ([notice[key] isKindOfClass:NSString.class]) target[key] = notice[key];
  }
  content.userInfo = target;
  if (target[@"channelId"]) {
    content.threadIdentifier = target[@"computer"]
      ? [NSString stringWithFormat:@"%@/%@", target[@"computer"], target[@"channelId"]]
      : target[@"channelId"];
  }
  UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString content:content trigger:nil];
  UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
  [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound) completionHandler:^(BOOL granted, NSError *error) {
    if (granted) [center addNotificationRequest:request withCompletionHandler:nil];
  }];
}

- (void)tellNotificationClick:(NSDictionary *)target
{
  if (_observing && UmbraticNotificationClickHeard) [self sendEventWithName:@"UmbraticNotificationClick" body:target];
  else UmbraticPendingNotificationClick = target;
}

// The interface's listener for clicks may come after the click that opened the app.
- (void)addListener:(NSString *)eventName
{
  [super addListener:eventName];
  if (![eventName isEqualToString:@"UmbraticNotificationClick"]) return;
  UmbraticNotificationClickHeard = YES;
  if (!UmbraticPendingNotificationClick) return;
  NSDictionary *target = UmbraticPendingNotificationClick;
  UmbraticPendingNotificationClick = nil;
  dispatch_async(dispatch_get_main_queue(), ^{ [self sendEventWithName:@"UmbraticNotificationClick" body:target]; });
}

#pragma mark - Launch at login

// The app itself as a login item (SMAppService, macOS 13 and later): System Settings › General › Login Items lists it.
// The engine's Try again: its address once it answers, or null.
RCT_EXPORT_METHOD(restartEngine:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  UmbraticRestartEngine(^(NSDictionary *engine) { resolve(engine ?: (id)kCFNull); });
}

- (void)tellEngineStopped
{
  if (_observing) [self sendEventWithName:@"UmbraticEngineStopped" body:@{}];
}

RCT_EXPORT_METHOD(getLaunchAtLogin:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  resolve(@(SMAppService.mainAppService.status == SMAppServiceStatusEnabled));
}

RCT_EXPORT_METHOD(setLaunchAtLogin:(BOOL)on resolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  SMAppService *service = SMAppService.mainAppService;
  NSError *error = nil;
  BOOL enabled = service.status == SMAppServiceStatusEnabled;
  if (on && !enabled && ![service registerAndReturnError:&error] && service.status != SMAppServiceStatusRequiresApproval) {
    reject(@"failed", @"Could not add Umbratic to your login items.", error);
    return;
  }
  if (!on && enabled && ![service unregisterAndReturnError:&error]) {
    reject(@"failed", @"Could not remove Umbratic from your login items.", error);
    return;
  }
  // Turned off in System Settings before: only the person can allow it again, there.
  if (on && service.status == SMAppServiceStatusRequiresApproval) [SMAppService openSystemSettingsLoginItems];
  resolve(@(service.status == SMAppServiceStatusEnabled));
}

#pragma mark - Lifetime

// A reload creates a new module; the old one's monitors must not outlive it.
- (void)invalidate
{
  if (NSThread.isMainThread) {
    [self removeDragMonitor];
    [self stopObserving];
    [self clearCursorLock];
    [self stopWatchingDictation];
  } else {
    dispatch_async(dispatch_get_main_queue(), ^{
      [self removeDragMonitor];
      [self stopObserving];
      [self clearCursorLock];
      [self stopWatchingDictation];
    });
  }
  [super invalidate];
}

@end

// Called from AppDelegate when a notification is clicked: the channel or task it is about, for the interface to open.
void UmbraticNotificationClicked(NSDictionary *userInfo)
{
  NSMutableDictionary *target = [NSMutableDictionary new];
  for (NSString *key in @[@"channelId", @"taskId", @"computer"]) {
    if ([userInfo[key] isKindOfClass:NSString.class]) target[key] = userInfo[key];
  }
  UmbraticWindow *module = UmbraticActiveWindowModule;
  if (module) [module tellNotificationClick:target];
  else UmbraticPendingNotificationClick = target;
}

// Called from AppDelegate when the engine kept stopping and is left stopped.
void UmbraticEngineStopped(void)
{
  [UmbraticActiveWindowModule tellEngineStopped];
}

// Called from AppDelegate applicationWillTerminate: so JS flushes any unsaved prompt drafts to SQLite before shutdown.
void UmbraticFlushBeforeTerminate(void)
{
  UmbraticWindow *module = UmbraticActiveWindowModule;
  if (!module) return;
  [module notifyWillTerminate];
  NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.35];
  while (!UmbraticTerminateAcked && [deadline timeIntervalSinceNow] > 0) {
    [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
  }
}
