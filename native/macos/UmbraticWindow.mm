#import <AppKit/AppKit.h>
#import <React/RCTBridgeModule.h>
#import <React/RCTEventEmitter.h>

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
  NSCursor *_lockedCursor;
  NSSet<NSString *> *_shortcuts;
  NSSet<NSString *> *_typingShortcuts;
  BOOL _recordShortcut;
}

RCT_EXPORT_MODULE(UmbraticWindow)

+ (BOOL)requiresMainQueueSetup { return NO; }

// Every method touches AppKit.
- (dispatch_queue_t)methodQueue { return dispatch_get_main_queue(); }

- (NSArray<NSString *> *)supportedEvents { return @[@"UmbraticShortcut"]; }

#pragma mark - Dragging

RCT_EXPORT_METHOD(setDragRegion:(double)x y:(double)y width:(double)width height:(double)height)
{
  _dragRegion = NSMakeRect(x, y, MAX(0, width), MAX(0, height));
  [self removeDragMonitor];
  if (width <= 0 || height <= 0) return;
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
      if ([action isEqualToString:@"Minimize"]) [window miniaturize:nil];
      else if (![action isEqualToString:@"None"]) [window zoom:nil];
    } else {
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
  if (_keyMonitor) return;
  __weak UmbraticWindow *weakSelf = self;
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
  if (_keyMonitor) {
    [NSEvent removeMonitor:_keyMonitor];
    _keyMonitor = nil;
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
    // it: the chat under a menu, the composer under the team. Ours is set again once the move has been handled.
    dispatch_async(dispatch_get_main_queue(), ^{
      UmbraticWindow *later = weakSelf;
      if (later && later->_lockedCursor) [later->_lockedCursor set];
    });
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

#pragma mark - Lifetime

// A reload creates a new module; the old one's monitors must not outlive it.
- (void)invalidate
{
  if (NSThread.isMainThread) {
    [self removeDragMonitor];
    [self stopObserving];
    [self clearCursorLock];
  } else {
    dispatch_async(dispatch_get_main_queue(), ^{
      [self removeDragMonitor];
      [self stopObserving];
      [self clearCursorLock];
    });
  }
  [super invalidate];
}

@end
