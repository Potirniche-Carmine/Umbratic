#import <AppKit/AppKit.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <React/RCTBridgeModule.h>
#import <React/RCTEventEmitter.h>

#import "UMUpdateSupport.h"

#include <unistd.h>

// Process-lifetime sleep prevention state (accessed on the main queue).
static IOPMAssertionID UmbraticSleepAssertion = kIOPMNullAssertionID;
static id UmbraticSleepActivity = nil;
static NSString *UmbraticLidSentinelPath = nil;
static BOOL UmbraticLidBusy = NO;

static NSString *UmbraticDataRoot(void)
{
  NSString *home = NSProcessInfo.processInfo.environment[@"UMBRATIC_HOME"];
  return home.length ? home.stringByExpandingTildeInPath : UMDefaultDataRoot();
}

static NSString *UmbraticShellQuote(NSString *value)
{
  return [NSString stringWithFormat:@"'%@'", [value stringByReplacingOccurrencesOfString:@"'" withString:@"'\\''"]];
}

static void UmbraticApplyKeepAwake(BOOL awake)
{
  if (awake) {
    if (UmbraticSleepAssertion == kIOPMNullAssertionID) {
      IOPMAssertionCreateWithName(
        kIOPMAssertionTypePreventUserIdleSystemSleep,
        kIOPMAssertionLevelOn,
        CFSTR("Umbratic is open"),
        &UmbraticSleepAssertion
      );
    }
    if (!UmbraticSleepActivity) {
      UmbraticSleepActivity = [NSProcessInfo.processInfo
        beginActivityWithOptions:(NSActivityIdleSystemSleepDisabled | NSActivityAutomaticTerminationDisabled | NSActivitySuddenTerminationDisabled)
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
  NSCursor *_lockedCursor;
  BOOL _cursorReassertPending;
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

#pragma mark - Images

static NSData *UmbraticReadImageSource(NSString *uriOrPath, NSString **outExt)
{
  if (!uriOrPath.length) return nil;
  if ([uriOrPath hasPrefix:@"data:"]) {
    NSRange comma = [uriOrPath rangeOfString:@","];
    if (comma.location == NSNotFound) return nil;
    NSString *header = [uriOrPath substringToIndex:comma.location].lowercaseString;
    NSString *payload = [uriOrPath substringFromIndex:comma.location + 1];
    if (outExt) {
      if ([header containsString:@"image/jpeg"] || [header containsString:@"image/jpg"]) *outExt = @"jpg";
      else if ([header containsString:@"image/webp"]) *outExt = @"webp";
      else if ([header containsString:@"image/gif"]) *outExt = @"gif";
      else *outExt = @"png";
    }
    if ([header containsString:@";base64"]) {
      return [[NSData alloc] initWithBase64EncodedString:payload options:NSDataBase64DecodingIgnoreUnknownCharacters];
    }
    NSString *decoded = [payload stringByRemovingPercentEncoding];
    return [decoded dataUsingEncoding:NSUTF8StringEncoding];
  }
  NSString *path = uriOrPath;
  if ([uriOrPath hasPrefix:@"file://"]) {
    NSURL *url = [NSURL URLWithString:uriOrPath];
    if (url.isFileURL && url.path.length) {
      path = url.path;
    } else {
      path = [[uriOrPath substringFromIndex:7] stringByRemovingPercentEncoding] ?: [uriOrPath substringFromIndex:7];
    }
  }
  if (outExt) {
    NSString *ext = path.pathExtension.lowercaseString;
    *outExt = ext.length ? ext : @"png";
  }
  return [NSData dataWithContentsOfFile:path];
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
  NSData *pngData = [ext isEqualToString:@"png"] ? data : nil;
  NSData *tiffData = image.TIFFRepresentation;
  if (!pngData && tiffData.length) {
    NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:tiffData];
    pngData = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
  }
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
  NSSavePanel *panel = [NSSavePanel savePanel];
  panel.canCreateDirectories = YES;
  NSString *trimmed = [suggestedName stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  if (trimmed.length) {
    panel.nameFieldStringValue = trimmed.pathExtension.length ? trimmed : [trimmed stringByAppendingPathExtension:ext ?: @"png"];
  } else {
    panel.nameFieldStringValue = [@"image" stringByAppendingPathExtension:ext ?: @"png"];
  }
  void (^finish)(NSModalResponse) = ^(NSModalResponse response) {
    if (response != NSModalResponseOK || !panel.URL) {
      resolve(@(NO));
      return;
    }
    NSError *err = nil;
    if ([data writeToURL:panel.URL options:NSDataWritingAtomic error:&err]) {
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
