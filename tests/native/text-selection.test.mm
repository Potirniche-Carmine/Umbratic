// A selection that goes on from one text into the next (native/macos/UMTextSelection.mm), tried on text views laid out
// as a reply is: a paragraph, a list of two items each with its mark, a caption that is not for selecting, a paragraph.
#define UM_TEXT_SELECTION_ALONE
#include "../../native/macos/UMTextSelection.mm"
#include <cassert>

// Stands in for the text view React Native draws a <Text> with.
@interface UMTestText : NSTextView
@end
@implementation UMTestText
@end

@interface UMTestDocument : NSView
@end
@implementation UMTestDocument
- (BOOL)isFlipped { return YES; }
@end

static NSTextView *text(NSView *into, NSString *words, NSRect frame, BOOL selectable)
{
  NSTextView *view = [[UMTestText alloc] initWithFrame:frame];
  view.string = words;
  view.editable = NO;
  view.selectable = selectable;
  view.textContainerInset = NSZeroSize;
  view.textContainer.lineFragmentPadding = 0;
  [into addSubview:view];
  return view;
}

// Just inside the left edge of a character, in the window's coordinates.
static NSPoint at(NSTextView *view, NSUInteger character)
{
  NSRange glyphs = [view.layoutManager glyphRangeForCharacterRange:NSMakeRange(character, 1) actualCharacterRange:NULL];
  NSRect box = [view.layoutManager boundingRectForGlyphRange:glyphs inTextContainer:view.textContainer];
  return [view convertPoint:NSMakePoint(NSMinX(box) + 1, NSMidY(box)) toView:nil];
}

static BOOL drawn(NSTextView *view, NSUInteger character)
{
  return [view.layoutManager temporaryAttribute:NSBackgroundColorAttributeName atCharacterIndex:character effectiveRange:NULL] != nil;
}

static BOOL offersCopy(NSTextView *view)
{
  NSMenuItem *copy = [[NSMenuItem alloc] initWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@""];
  return [view validateUserInterfaceItem:copy];
}

static NSEvent *mouse(NSEventType type, NSPoint point, NSWindow *window)
{
  return [NSEvent mouseEventWithType:type location:point modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
                        windowNumber:window.windowNumber context:nil eventNumber:0 clickCount:1 pressure:1];
}

int main()
{
  @autoreleasepool {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    // Never shown: it is there for the views to be in.
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 400, 300) styleMask:NSWindowStyleMaskBorderless
                                                     backing:NSBackingStoreBuffered defer:YES];
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 400, 300)];
    NSView *document = [[UMTestDocument alloc] initWithFrame:NSMakeRect(0, 0, 400, 300)];
    scroll.documentView = document;
    window.contentView = scroll;

    NSTextView *first = text(document, @"First paragraph.", NSMakeRect(10, 10, 300, 20), YES);
    NSTextView *markOne = text(document, @"1.", NSMakeRect(10, 40, 20, 20), YES);
    NSTextView *one = text(document, @"Step one", NSMakeRect(40, 40, 270, 20), YES);
    // A mark a point lower than its words still reads before them.
    NSTextView *markTwo = text(document, @"2.", NSMakeRect(10, 66, 20, 20), YES);
    NSTextView *two = text(document, @"Step two", NSMakeRect(40, 65, 270, 20), YES);
    text(document, @"Not for copying", NSMakeRect(10, 95, 300, 20), NO);
    NSTextView *last = text(document, @"Last paragraph.", NSMakeRect(10, 125, 300, 20), YES);
    UMTextSelectionInstall(UMTestText.class);

    NSArray<NSTextView *> *texts = UMTextSelectionTexts(one);
    assert([texts isEqualToArray:(@[first, markOne, one, markTwo, two, last])]);

    // Down from the middle of the paragraph into the second item.
    UMTextSelectionSelect(texts, 0, 6, at(two, 4));
    assert(NSEqualRanges(first.selectedRange, NSMakeRange(6, 10)));
    assert([UMTextSelectionText() isEqualToString:@"paragraph.\n1. Step one\n2. Step"]);
    assert(UMTextSelectionSpans(first) && UMTextSelectionSpans(one) && UMTextSelectionSpans(two) && !UMTextSelectionSpans(last));
    assert(drawn(one, 0) && drawn(two, 3) && !drawn(two, 4) && !drawn(first, 6) && !drawn(last, 0));
    // A text with no selection of its own offers Copy while the selection goes through it.
    assert(offersCopy(first) && offersCopy(one) && !offersCopy(last));

    // Back up again: what the pointer left is let go.
    UMTextSelectionSelect(texts, 0, 6, at(one, 4));
    assert([UMTextSelectionText() isEqualToString:@"paragraph.\n1. Step"]);
    assert(!drawn(two, 0) && !UMTextSelectionSpans(two));
    UMTextSelectionSelect(texts, 0, 6, at(first, 2));
    assert([UMTextSelectionText() isEqualToString:@"rst "]);
    assert(!UMTextSelectionSpans(first) && !offersCopy(one));

    // Upward, from the last paragraph into the first item.
    UMTextSelectionSelect(texts, 5, 4, at(one, 5));
    assert(first.selectedRange.length == 0);
    assert(NSEqualRanges(last.selectedRange, NSMakeRange(0, 4)));
    assert([UMTextSelectionText() isEqualToString:@"one\n2. Step two\nLast"]);

    // A pointer on no text: past the end of a line is the end of that text, below everything the end of the last,
    // above everything the start of the first, and between two texts the end of the one above.
    NSPoint right = [one convertPoint:NSMakePoint(NSMaxX(one.bounds) + 40, NSMidY(one.bounds)) toView:nil];
    UMTextSelectionSelect(texts, 0, 6, right);
    assert([UMTextSelectionText() isEqualToString:@"paragraph.\n1. Step one"]);
    UMTextSelectionSelect(texts, 0, 6, [document convertPoint:NSMakePoint(200, 290) toView:nil]);
    assert([UMTextSelectionText() isEqualToString:@"paragraph.\n1. Step one\n2. Step two\nLast paragraph."]);
    UMTextSelectionSelect(texts, 5, 4, [document convertPoint:NSMakePoint(200, 2) toView:nil]);
    assert([UMTextSelectionText() isEqualToString:@"First paragraph.\n1. Step one\n2. Step two\nLast"]);
    UMTextSelectionSelect(texts, 5, 4, [document convertPoint:NSMakePoint(200, 35) toView:nil]);
    assert([UMTextSelectionText() isEqualToString:@"1. Step one\n2. Step two\nLast"]);

    // A text set anew, as React Native sets one when its words change, is marked again.
    assert(drawn(one, 0));
    NSTextContainer *container = [[NSTextContainer alloc] initWithSize:one.textContainer.size];
    NSLayoutManager *layout = [NSLayoutManager new];
    [layout addTextContainer:container];
    [one replaceTextContainer:container];
    [one.textStorage setAttributedString:[[NSAttributedString alloc] initWithString:@"Step one"]];
    assert(!drawn(one, 0));
    UMTextSelectionRestore(one);
    assert(drawn(one, 0) && drawn(one, 7));

    // The first text's own selection changed by something else: the rest goes with it.
    last.selectedRange = NSMakeRange(0, 0);
    assert(!UMTextSelectionSpans(last) && !UMTextSelectionSpans(one) && !drawn(one, 0) && !drawn(markTwo, 0));
    assert([UMTextSelectionText() isEqualToString:@""]);

    // Starting over lets all of it go.
    UMTextSelectionSelect(texts, 0, 6, at(two, 4));
    UMTextSelectionReset();
    assert(first.selectedRange.length == 0 && !drawn(one, 0) && !UMTextSelectionSpans(first) && !offersCopy(first));

    // A drag, followed until the button is let go.
    [NSApp postEvent:mouse(NSEventTypeLeftMouseDragged, at(markOne, 1), window) atStart:NO];
    [NSApp postEvent:mouse(NSEventTypeLeftMouseDragged, at(last, 4), window) atStart:NO];
    [NSApp postEvent:mouse(NSEventTypeLeftMouseUp, at(last, 4), window) atStart:NO];
    UMTextSelectionTrack(one, mouse(NSEventTypeLeftMouseDown, at(one, 5), window));
    assert([UMTextSelectionText() isEqualToString:@"one\n2. Step two\nLast"]);
    assert([UMTextSelectionMenu(one).itemArray.firstObject action] == @selector(copy:));
  }
  return 0;
}
