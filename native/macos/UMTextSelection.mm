#import "UMTextSelection.h"

#import <objc/message.h>
#import <objc/runtime.h>

// The text the drag began in: its part of the selection is AppKit's own, so it is the first responder Copy goes to.
static __weak NSTextView *UMAnchor = nil;
// The texts the selection goes on into, each with its range (`UMRangeKey`).
static NSHashTable<NSTextView *> *UMMarked = nil;
static char UMRangeKey;
// Whether the selection is being changed here, and not by anything else.
static BOOL UMChanging = NO;

static void UMUnmarkAll(void);

static NSRange UMMarkedRange(NSTextView *textView)
{
  NSValue *kept = objc_getAssociatedObject(textView, &UMRangeKey);
  return kept ? kept.rangeValue : NSMakeRange(0, 0);
}

static void UMDraw(NSTextView *textView, NSRange range)
{
  NSLayoutManager *layout = textView.layoutManager;
  NSUInteger length = textView.textStorage.length;
  [layout removeTemporaryAttribute:NSBackgroundColorAttributeName forCharacterRange:NSMakeRange(0, length)];
  range = NSIntersectionRange(range, NSMakeRange(0, length));
  if (range.length) {
    NSColor *colour = textView.selectedTextAttributes[NSBackgroundColorAttributeName] ?: NSColor.selectedTextBackgroundColor;
    [layout addTemporaryAttribute:NSBackgroundColorAttributeName value:colour forCharacterRange:range];
  }
}

static void UMMark(NSTextView *textView, NSRange range)
{
  if (!UMMarked) {
    UMMarked = [NSHashTable weakObjectsHashTable];
    // What the first text has selected is changed or let go by something else, a click in the message box say: the
    // rest goes with it.
    [NSNotificationCenter.defaultCenter addObserverForName:NSTextViewDidChangeSelectionNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
      if (!UMChanging && note.object == UMAnchor) UMUnmarkAll();
    }];
  }
  BOOL marked = [UMMarked containsObject:textView];
  if (!range.length) {
    if (!marked) return;
    [UMMarked removeObject:textView];
    objc_setAssociatedObject(textView, &UMRangeKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    UMDraw(textView, range);
    return;
  }
  if (marked && NSEqualRanges(UMMarkedRange(textView), range)) return;
  [UMMarked addObject:textView];
  objc_setAssociatedObject(textView, &UMRangeKey, [NSValue valueWithRange:range], OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  UMDraw(textView, range);
}

static void UMUnmarkAll(void)
{
  for (NSTextView *textView in UMMarked.allObjects) UMMark(textView, NSMakeRange(0, 0));
}

// Whether any text is marked. A weak table still counts the ones that are gone, so the ones that are left are asked.
static BOOL UMAnyMarked(void)
{
  return UMMarked.allObjects.count > 0;
}

// Where a text is, in its window.
static NSRect UMFrame(NSTextView *textView)
{
  return [textView convertRect:textView.bounds toView:nil];
}

// Whether two texts stand on one line: the mark of a list item and its words, the cells of a table's row. They do
// when the shorter is beside the taller for more than half its height.
static BOOL UMOneLine(NSRect a, NSRect b)
{
  CGFloat shared = MIN(NSMaxY(a), NSMaxY(b)) - MAX(NSMinY(a), NSMinY(b));
  return shared > MIN(NSHeight(a), NSHeight(b)) / 2;
}

// Reading order: from the top down, and along a line from the left.
static NSComparisonResult UMReadingOrder(NSTextView *one, NSTextView *other)
{
  NSRect a = UMFrame(one), b = UMFrame(other);
  if (UMOneLine(a, b)) {
    if (NSMinX(a) != NSMinX(b)) return NSMinX(a) < NSMinX(b) ? NSOrderedAscending : NSOrderedDescending;
  }
  if (NSMaxY(a) != NSMaxY(b)) return NSMaxY(a) > NSMaxY(b) ? NSOrderedAscending : NSOrderedDescending;
  return NSOrderedSame;
}

static void UMCollect(NSView *view, NSMutableArray<NSTextView *> *into)
{
  if (view.hidden) return;
  if ([view isKindOfClass:NSTextView.class]) {
    NSTextView *textView = (NSTextView *)view;
    if (textView.selectable && !textView.editable) [into addObject:textView];
    return;
  }
  for (NSView *child in view.subviews) UMCollect(child, into);
}

// What scrolls `textView`: the document of the outermost scroll view it is in, the chat's and not one inside it.
static NSView *UMDocument(NSTextView *textView)
{
  NSScrollView *scroll = textView.enclosingScrollView;
  while (scroll.enclosingScrollView) scroll = scroll.enclosingScrollView;
  return scroll.documentView;
}

NSArray<NSTextView *> *UMTextSelectionTexts(NSTextView *textView)
{
  NSMutableArray<NSTextView *> *texts = [NSMutableArray array];
  // A text that nothing scrolls keeps its selection to itself: beside it are the window's own words, not a reply's.
  NSView *document = UMDocument(textView);
  if (document) UMCollect(document, texts);
  if (![texts containsObject:textView]) [texts addObject:textView];
  [texts sortUsingComparator:^NSComparisonResult(NSTextView *one, NSTextView *other) { return UMReadingOrder(one, other); }];
  return texts;
}

static NSUInteger UMIndexAt(NSTextView *textView, NSPoint point)
{
  NSUInteger index = [textView characterIndexForInsertionAtPoint:[textView convertPoint:point fromView:nil]];
  return MIN(index, textView.textStorage.length);
}

void UMTextSelectionSelect(NSArray<NSTextView *> *texts, NSUInteger anchor, NSUInteger at, NSPoint point)
{
  if (anchor >= texts.count) return;
  if (UMAnchor != texts[anchor]) {
    UMTextSelectionReset();
    UMAnchor = texts[anchor];
  }
  // Where the selection ends: in the text under the pointer, or after the last text the pointer is past, which is
  // one above it or to its left on its line.
  NSUInteger focus = 0, to = 0;
  BOOL found = NO;
  for (NSUInteger index = 0; index < texts.count && !found; index++) {
    if (texts[index].window && NSPointInRect(point, UMFrame(texts[index]))) {
      focus = index;
      to = UMIndexAt(texts[index], point);
      found = YES;
    }
  }
  if (!found) {
    for (NSUInteger index = 0; index < texts.count; index++) {
      if (!texts[index].window) continue;
      NSRect frame = UMFrame(texts[index]);
      if (point.y < NSMinY(frame) || (point.y <= NSMaxY(frame) && point.x > NSMaxX(frame))) {
        focus = index;
        to = texts[index].textStorage.length;
      }
    }
  }
  BOOL forward = focus > anchor || (focus == anchor && to >= at);
  NSUInteger first = forward ? anchor : focus, from = forward ? at : to;
  NSUInteger last = forward ? focus : anchor, upto = forward ? to : at;
  UMChanging = YES;
  for (NSUInteger index = 0; index < texts.count; index++) {
    NSTextView *textView = texts[index];
    NSUInteger length = textView.textStorage.length;
    NSRange range = NSMakeRange(0, 0);
    if (index >= first && index <= last) {
      NSUInteger start = MIN(index == first ? from : 0, length);
      NSUInteger end = MIN(index == last ? upto : length, length);
      if (end > start) range = NSMakeRange(start, end - start);
    }
    if (index == anchor) {
      UMMark(textView, NSMakeRange(0, 0));
      if (!range.length) range = NSMakeRange(MIN(at, length), 0);
      if (!NSEqualRanges(textView.selectedRange, range)) textView.selectedRange = range;
    } else {
      UMMark(textView, range);
    }
  }
  UMChanging = NO;
}

void UMTextSelectionTrack(NSTextView *textView, NSEvent *down)
{
  NSWindow *window = textView.window;
  if (!window) return;
  UMTextSelectionReset();
  NSArray<NSTextView *> *texts = UMTextSelectionTexts(textView);
  NSUInteger anchor = [texts indexOfObjectIdenticalTo:textView];
  NSUInteger at = UMIndexAt(textView, down.locationInWindow);
  NSView *document = UMDocument(textView) ?: textView;
  NSEvent *dragged = nil;
  while (textView.window == window) {
    // A pointer held past the edge of what shows scrolls on while it does not move, so the wait for it is short.
    NSEvent *event = [window nextEventMatchingMask:NSEventMaskLeftMouseDragged | NSEventMaskLeftMouseUp
                                         untilDate:[NSDate dateWithTimeIntervalSinceNow:0.05]
                                            inMode:NSEventTrackingRunLoopMode
                                           dequeue:YES];
    if (event.type == NSEventTypeLeftMouseUp) break;
    if (event) dragged = event;
    if (!dragged) continue;
    BOOL scrolled = [document autoscroll:dragged];
    if (event || scrolled) UMTextSelectionSelect(texts, anchor, at, dragged.locationInWindow);
  }
}

BOOL UMTextSelectionSpans(NSTextView *textView)
{
  return UMAnyMarked() && (textView == UMAnchor || [UMMarked containsObject:textView]);
}

NSString *UMTextSelectionText(void)
{
  NSMutableArray<NSTextView *> *texts = [NSMutableArray array];
  NSTextView *anchor = UMAnchor;
  for (NSTextView *textView in UMMarked.allObjects) {
    if (textView.window && textView != anchor) [texts addObject:textView];
  }
  if (anchor.window) [texts addObject:anchor];
  [texts sortUsingComparator:^NSComparisonResult(NSTextView *one, NSTextView *other) { return UMReadingOrder(one, other); }];
  NSMutableString *all = [NSMutableString string];
  NSTextView *before = nil;
  for (NSTextView *textView in texts) {
    NSRange range = textView == anchor ? textView.selectedRange : UMMarkedRange(textView);
    if (range.location == NSNotFound) continue;
    range = NSIntersectionRange(range, NSMakeRange(0, textView.textStorage.length));
    if (!range.length) continue;
    if (before) {
      [all appendString:UMOneLine(UMFrame(before), UMFrame(textView)) ? @" " : @"\n"];
    }
    [all appendString:[textView.textStorage.string substringWithRange:range]];
    before = textView;
  }
  return all;
}

void UMTextSelectionReset(void)
{
  UMUnmarkAll();
  NSTextView *anchor = UMAnchor;
  UMChanging = YES;
  if (anchor.selectedRange.length) anchor.selectedRange = NSMakeRange(anchor.selectedRange.location, 0);
  UMChanging = NO;
}

void UMTextSelectionRestore(NSTextView *textView)
{
  if ([UMMarked containsObject:textView]) UMDraw(textView, UMMarkedRange(textView));
}

#pragma mark - Copy

// The class these were added to, whose own superclass does what they do not.
static Class UMInstalled = Nil;

static void UMCopy(NSTextView *self, SEL _cmd, id sender)
{
  if (UMTextSelectionSpans(self)) {
    NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
    [pasteboard clearContents];
    [pasteboard setString:UMTextSelectionText() forType:NSPasteboardTypeString];
    return;
  }
  struct objc_super above = {self, class_getSuperclass(UMInstalled)};
  ((void (*)(struct objc_super *, SEL, id))objc_msgSendSuper)(&above, _cmd, sender);
}

// A text with nothing selected of its own still offers Copy while the selection goes through it.
static BOOL UMValidate(NSTextView *self, SEL _cmd, id item)
{
  if ([item respondsToSelector:@selector(action)] && [item action] == @selector(copy:) && UMTextSelectionSpans(self)) return YES;
  struct objc_super above = {self, class_getSuperclass(UMInstalled)};
  return ((BOOL (*)(struct objc_super *, SEL, id))objc_msgSendSuper)(&above, _cmd, item);
}

NSMenu *UMTextSelectionMenu(NSTextView *textView)
{
  NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
  NSMenuItem *copy = [menu addItemWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@""];
  copy.target = textView;
  return menu;
}

void UMTextSelectionInstall(Class textViewClass)
{
  if (!textViewClass || UMInstalled) return;
  UMInstalled = textViewClass;
  class_addMethod(textViewClass, @selector(copy:), (IMP)UMCopy, "v@:@");
  for (NSString *name in @[@"validateUserInterfaceItem:", @"validateMenuItem:"]) {
    SEL asked = NSSelectorFromString(name);
    if ([class_getSuperclass(textViewClass) instancesRespondToSelector:asked]) class_addMethod(textViewClass, asked, (IMP)UMValidate, "c@:@");
  }
}

#pragma mark - React Native

#ifndef UM_TEXT_SELECTION_ALONE

#import <React/RCTTextView.h>
#import <React/RCTTouchHandler.h>

@interface RCTTextView (UmbraticSelection)
@end

@implementation RCTTextView (UmbraticSelection)

+ (void)load
{
  method_exchangeImplementations(class_getInstanceMethod(self, @selector(mouseDown:)),
                                 class_getInstanceMethod(self, @selector(umbratic_mouseDown:)));
  method_exchangeImplementations(class_getInstanceMethod(self, @selector(rightMouseDown:)),
                                 class_getInstanceMethod(self, @selector(umbratic_rightMouseDown:)));
  method_exchangeImplementations(class_getInstanceMethod(self, @selector(setTextStorage:contentFrame:descendantViews:)),
                                 class_getInstanceMethod(self, @selector(umbratic_setTextStorage:contentFrame:descendantViews:)));
  // The text view React Native draws a <Text> with, which its header does not name.
  UMTextSelectionInstall(NSClassFromString(@"RCTUnfocusableTextView"));
}

- (NSTextView *)umbratic_textView
{
  for (NSView *view in self.subviews) {
    if ([view isKindOfClass:NSTextView.class]) return (NSTextView *)view;
  }
  return nil;
}

// React Native hands a drag to the text view, whose own loop selects within it and no further. A drag is followed
// here instead (`UMTextSelectionTrack`); a click, and a double or triple click, stay React Native's.
- (void)umbratic_mouseDown:(NSEvent *)event
{
  NSTextView *textView = [self umbratic_textView];
  if (!self.selectable || !textView) {
    [self umbratic_mouseDown:event];
    return;
  }
  // A press on any text starts over.
  UMTextSelectionReset();
  BOOL drags = NO;
  if (event.clickCount == 1) {
    NSEvent *next = [self.window nextEventMatchingMask:NSEventMaskLeftMouseUp | NSEventMaskLeftMouseDragged
                                             untilDate:NSDate.distantFuture
                                                inMode:NSEventTrackingRunLoopMode
                                               dequeue:NO];
    drags = next.type == NSEventTypeLeftMouseDragged;
  }
  if (!drags) {
    [self umbratic_mouseDown:event];
    return;
  }
  NSView *contentView = self.window.contentView;
  NSPoint point = [contentView.superview convertPoint:event.locationInWindow fromView:nil];
  if ([contentView hitTest:point] != self) return;
  [[RCTTouchHandler touchHandlerForView:self] cancelTouchWithEvent:event];
  [self.window makeFirstResponder:textView];
  UMTextSelectionTrack(textView, event);
}

// A right click on a text view selects the word under it and lets the rest go. On a selection that goes over more
// than one text it offers Copy for all of it instead.
- (void)umbratic_rightMouseDown:(NSEvent *)event
{
  NSTextView *textView = [self umbratic_textView];
  if (!self.selectable || !textView || !UMTextSelectionSpans(textView)) {
    [self umbratic_rightMouseDown:event];
    return;
  }
  [[RCTTouchHandler touchHandlerForView:self] cancelTouchWithEvent:event];
  [NSMenu popUpContextMenu:UMTextSelectionMenu(textView) withEvent:event forView:self];
}

- (void)umbratic_setTextStorage:(NSTextStorage *)textStorage contentFrame:(CGRect)contentFrame descendantViews:(NSArray<NSView *> *)descendantViews
{
  [self umbratic_setTextStorage:textStorage contentFrame:contentFrame descendantViews:descendantViews];
  NSTextView *textView = [self umbratic_textView];
  if (textView) UMTextSelectionRestore(textView);
}

@end

#endif
