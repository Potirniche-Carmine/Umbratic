#import <AppKit/AppKit.h>

// A selection that goes on from one text into the next.
//
// React Native gives each selectable <Text> a text view of its own, and AppKit keeps a selection inside the text view
// it began in. A reply is many of them: a run of paragraphs, each item of a list, each cell of a table, each code
// block. So a drag that began in one stopped at its edge, and a reply could be copied a piece at a time only.
//
// Here the drag is followed by hand. The text it began in keeps a selection of AppKit's own; the texts it goes on
// into, in the same scroll view, are marked in the selection's colour; and Copy takes all of it, in reading order.

NS_ASSUME_NONNULL_BEGIN

/// Follows a drag that began in `textView` with `down`, until the button is let go.
void UMTextSelectionTrack(NSTextView *textView, NSEvent *down);

/// Selects from the character `at` of `texts[anchor]` to the `point`, in the window's coordinates. `texts` are in
/// reading order (`UMTextSelectionTexts`).
void UMTextSelectionSelect(NSArray<NSTextView *> *texts, NSUInteger anchor, NSUInteger at, NSPoint point);

/// The selectable texts of the scroll view `textView` is in, in reading order; `textView` alone when it is in none.
NSArray<NSTextView *> *UMTextSelectionTexts(NSTextView *textView);

/// Whether `textView` is part of a selection that goes over more than one text.
BOOL UMTextSelectionSpans(NSTextView *textView);

/// All that is selected, in reading order: texts on one line a space apart, the others each on a line.
NSString *UMTextSelectionText(void);

/// Nothing is selected any more, in any text.
void UMTextSelectionReset(void);

/// Marks `textView` again after its text was set anew, which takes the marking off.
void UMTextSelectionRestore(NSTextView *textView);

/// The menu a right click on such a selection opens: Copy, for all of it.
NSMenu *UMTextSelectionMenu(NSTextView *textView);

/// Has text views of `textViewClass` copy the whole selection, and offer Copy while they are part of one.
void UMTextSelectionInstall(Class textViewClass);

NS_ASSUME_NONNULL_END
