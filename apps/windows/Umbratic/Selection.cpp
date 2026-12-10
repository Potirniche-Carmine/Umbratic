#include "pch.h"
#include "Selection.h"
#include "UmbraticModule.h"
#include <unordered_map>
#include <winrt/Windows.Devices.Input.h>
#include <winrt/Windows.UI.Xaml.Controls.Primitives.h>
#include <winrt/Windows.UI.Xaml.Documents.h>
#include <winrt/Windows.UI.Xaml.Interop.h>

using namespace winrt;
using namespace Windows::UI::Xaml;
using namespace Windows::UI::Xaml::Controls;
using namespace Windows::UI::Xaml::Documents;
using namespace Windows::UI::Xaml::Input;
using namespace Windows::UI::Xaml::Media;
using Windows::Foundation::Point;
using Windows::Foundation::Rect;

/**
 * A selectable Text is a TextBlock, which selects within itself and drops what it selected when another takes the
 * keyboard. So a drag that leaves the block it began in is drawn here from then on, in that block and every other of
 * the same scroll view, with TextHighlighters, which a block shows whether or not it has the keyboard. The block keeps
 * the pointer until the release, as in any drag of its own, and what it goes on selecting within itself is emptied at
 * every move. A TextBlock cannot say which letter is at a point, so that is searched for by the letters' rectangles.
 */
namespace umbratic::windows {
namespace {

// The letters of a text block that lie in one Run: where they start, and which letter of the block the first is.
struct Piece {
  TextPointer start{nullptr};
  int32_t at{};
  int32_t length{};
};

// A selectable text block of the scroll view, in reading order.
struct Block {
  TextBlock text{nullptr};
  Rect own{};  // Its place in the scroll view's content.
  Rect box{};  // Where the pointer counts as beside it: the view around it when that holds nothing else, as a table's cell.
  std::vector<Piece> pieces;
  int32_t length{-1};
};

// The part of a block that is selected, and the menu the block had before a right click on it offered Copy.
struct Mark {
  TextBlock text{nullptr};
  TextHighlighter highlighter{nullptr};
  int32_t start{};
  int32_t length{};
  bool offered{};
  Primitives::FlyoutBase menu{nullptr};
};

struct Caret {
  size_t block{};
  int32_t at{};
};

UIElement surface{nullptr};
Brush ground{nullptr};
Brush letters{nullptr};
MenuFlyout copyMenu{nullptr};
Windows::Foundation::IInspectable pressedHandler, movedHandler, releasedHandler;
DispatcherTimer scroller{nullptr};

// The press a drag may come of: the block it landed in and where. `selected` is whether the block has selected
// anything of its own since, `repeated` whether the press was a double click's second, whose word is then read into
// `originStart` and `originEnd`, and `leaving` is set from when the pointer leaves the block until the block has.
TextBlock origin{nullptr};
TextBlock::SelectionChanged_revoker originSelection;
uint32_t pointerId{};
Point originPoint{};
TextPointer originStart{nullptr};
TextPointer originEnd{nullptr};
bool selected{};
bool repeated{};
bool leaving{};
bool forcing{};
DWORD pressedAt{};
Point pressedWhere{};

// The scroll view the selection is in, and its blocks as last measured.
ScrollViewer scope{nullptr};
std::vector<Block> blocks;
double measuredWidth{};
double measuredHeight{};

// A drag that has left the block it began in: where the pointer is in the scroll view, and where the drag began.
bool dragging{};
ScrollViewer::ViewChanged_revoker viewChanged;
Point pointer{};
size_t anchor{};
int32_t anchorStart{};
int32_t anchorEnd{};

std::vector<Mark> marks;

// One key for a block however it was reached.
void* Key(TextBlock const& text) {
  return get_abi(text.as<Windows::Foundation::IUnknown>());
}

ScrollViewer ScrollOf(DependencyObject node) {
  for (node = VisualTreeHelper::GetParent(node); node; node = VisualTreeHelper::GetParent(node)) {
    if (auto view = node.try_as<ScrollViewer>()) return view;
  }
  return nullptr;
}

UIElement Content() {
  auto content = scope.Content().try_as<UIElement>();
  return content ? content : scope.as<UIElement>();
}

Rect Bounds(FrameworkElement const& element, UIElement const& content) {
  return element.TransformToVisual(content).TransformBounds({0, 0, static_cast<float>(element.ActualWidth()), static_cast<float>(element.ActualHeight())});
}

void Collect(DependencyObject const& node, UIElement const& content) {
  auto count = VisualTreeHelper::GetChildrenCount(node);
  for (int32_t index = 0; index < count; ++index) {
    auto child = VisualTreeHelper::GetChild(node, index);
    auto element = child.try_as<UIElement>();
    if (!element || element.Visibility() != Visibility::Visible) continue;
    if (auto text = child.try_as<TextBlock>()) {
      if (!text.IsTextSelectionEnabled() || text.ActualHeight() <= 0) continue;
      Block block;
      block.text = text;
      block.own = Bounds(text, content);
      auto around = count == 1 ? node.try_as<FrameworkElement>() : nullptr;
      block.box = around ? Bounds(around, content) : block.own;
      blocks.push_back(std::move(block));
    } else if (!child.try_as<ScrollViewer>()) {
      Collect(child, content);
    }
  }
}

void Measure() {
  blocks.clear();
  Collect(scope, Content());
  measuredWidth = scope.ExtentWidth();
  measuredHeight = scope.ExtentHeight();
}

void Read(InlineCollection const& inlines, Block& block) {
  for (auto const& item : inlines) {
    if (auto run = item.try_as<Run>()) {
      auto length = static_cast<int32_t>(run.Text().size());
      if (length) block.pieces.push_back({run.ContentStart(), block.length, length});
      block.length += length;
    } else if (auto span = item.try_as<Span>()) {
      Read(span.Inlines(), block);
    }
  }
}

// How many letters the block has, and where each of its runs lies.
int32_t Read(Block& block) {
  if (block.length < 0) {
    block.length = 0;
    Read(block.text.Inlines(), block);
  }
  return block.length;
}

// The place before letter `index` of the block, or after its last letter.
TextPointer At(Block const& block, int32_t index) {
  auto next = std::upper_bound(block.pieces.begin(), block.pieces.end(), index, [](int32_t value, Piece const& piece) { return value < piece.at; });
  if (next == block.pieces.begin()) return nullptr;
  auto const& piece = *std::prev(next);
  return piece.start.GetPositionAtOffset(std::min(index - piece.at, piece.length), LogicalDirection::Forward);
}

Rect RectAt(Block const& block, int32_t index) {
  auto place = At(block, index);
  return place ? place.GetCharacterRect(LogicalDirection::Forward) : Rect{};
}

// The letter a place of the block's own selection stands before.
int32_t LetterOf(Block const& block, TextPointer const& place) {
  auto offset = place.Offset();
  auto next = std::partition_point(block.pieces.begin(), block.pieces.end(), [offset](Piece const& piece) { return piece.start.Offset() <= offset; });
  if (next == block.pieces.begin()) return 0;
  auto const& piece = *std::prev(next);
  return piece.at + std::min(offset - piece.start.Offset(), piece.length);
}

// The letter nearest a point of the block: lines lie one under the other and a line's letters side by side, so the
// line and then the letter are each found by halving.
int32_t LetterAt(Block const& block, Point point) {
  if (block.pieces.empty()) return 0;
  int32_t low = 0, high = block.length;
  while (low < high) {
    auto middle = (low + high) / 2;
    auto rect = RectAt(block, middle);
    if (rect.Y + rect.Height > point.Y) high = middle;
    else low = middle + 1;
  }
  auto first = low;
  auto line = RectAt(block, first);
  high = block.length;
  while (low < high) {
    auto middle = (low + high + 1) / 2;
    if (RectAt(block, middle).Y < line.Y + line.Height / 2) low = middle;
    else high = middle - 1;
  }
  auto last = low;
  low = first;
  high = last + 1;
  while (low < high) {
    auto middle = (low + high) / 2;
    if (RectAt(block, middle).X >= point.X) high = middle;
    else low = middle + 1;
  }
  // Past the line's last letter is after it: the line's break is selected with it.
  if (low > last) return std::min(last + 1, block.length);
  if (low > first && point.X - RectAt(block, low - 1).X < RectAt(block, low).X - point.X) return low - 1;
  return low;
}

// Where in the text a point of the scroll view is: in the block it is on or beside, else at the end of the last block
// above it.
Caret CaretAt(Point where) {
  where.X = std::clamp(where.X, 0.f, std::max(0.f, static_cast<float>(scope.ActualWidth()) - 1));
  where.Y = std::clamp(where.Y, 0.f, std::max(0.f, static_cast<float>(scope.ActualHeight()) - 1));
  auto point = scope.TransformToVisual(Content()).TransformPoint(where);
  size_t found = blocks.size();
  float nearest = std::numeric_limits<float>::max();
  for (size_t index = 0; index < blocks.size(); ++index) {
    auto const& box = blocks[index].box;
    if (point.Y < box.Y || point.Y >= box.Y + box.Height) continue;
    auto away = point.X < box.X ? box.X - point.X : point.X > box.X + box.Width ? point.X - box.X - box.Width : 0;
    if (away < nearest) { nearest = away; found = index; }
  }
  if (found == blocks.size()) {
    for (size_t index = 0; index < blocks.size(); ++index) {
      if (blocks[index].box.Y <= point.Y) found = index;
    }
    if (found == blocks.size()) return {0, 0};
    return {found, Read(blocks[found])};
  }
  auto& block = blocks[found];
  Read(block);
  if (point.Y < block.own.Y) return {found, 0};
  if (point.Y >= block.own.Y + block.own.Height) return {found, block.length};
  return {found, LetterAt(block, {std::clamp(point.X - block.own.X, 0.f, block.own.Width), point.Y - block.own.Y})};
}

void Unmark(Mark const& mark) {
  auto highlighters = mark.text.TextHighlighters();
  uint32_t index{};
  if (highlighters.IndexOf(mark.highlighter, index)) highlighters.RemoveAt(index);
  if (!mark.offered) return;
  if (mark.menu) mark.text.ContextFlyout(mark.menu);
  else mark.text.ClearValue(UIElement::ContextFlyoutProperty());
}

// Draws `next` as what is selected, leaving alone every block whose part is the same as before.
void Show(std::vector<Mark>& next) {
  std::unordered_map<void*, size_t> wanted;
  for (size_t index = 0; index < next.size(); ++index) wanted[Key(next[index].text)] = index;
  for (auto const& mark : marks) {
    auto same = wanted.find(Key(mark.text));
    if (same != wanted.end() && next[same->second].start == mark.start && next[same->second].length == mark.length) {
      next[same->second].highlighter = mark.highlighter;
    } else {
      Unmark(mark);
    }
  }
  for (auto& mark : next) {
    if (mark.highlighter) continue;
    mark.highlighter = TextHighlighter{};
    mark.highlighter.Background(ground);
    mark.highlighter.Foreground(letters);
    mark.highlighter.Ranges().Append({mark.start, mark.length});
    mark.text.TextHighlighters().Append(mark.highlighter);
  }
  marks = std::move(next);
}

void Clear() {
  for (auto const& mark : marks) {
    try { Unmark(mark); } catch (...) {}
  }
  marks.clear();
  blocks.clear();
  if (!dragging) scope = nullptr;
}

// A block's own menu knows only the block's own selection, so a right click on what is selected offers this one.
void Offer() {
  for (auto& mark : marks) {
    mark.menu = mark.text.ContextFlyout();
    mark.text.ContextFlyout(copyMenu);
    mark.offered = true;
  }
}

// Ends what the block that was pressed has selected within itself.
void Empty() {
  auto start = origin.SelectionStart(), end = origin.SelectionEnd();
  if (start && end && start.Offset() != end.Offset()) origin.Select(origin.ContentStart(), origin.ContentStart());
}

void Finish() {
  if ((dragging || leaving) && origin) {
    try { Empty(); } catch (...) {}
  }
  originSelection.revoke();
  origin = nullptr;
  originStart = nullptr;
  originEnd = nullptr;
  leaving = false;
  if (!dragging) return;
  dragging = false;
  viewChanged.revoke();
  if (scroller) scroller.Stop();
  Offer();
}

void Reset() {
  try { Finish(); } catch (...) {}
  Clear();
}

bool FindAnchor() {
  for (size_t index = 0; index < blocks.size(); ++index) {
    if (blocks[index].text == origin) { anchor = index; return true; }
  }
  return false;
}

// Selects from where the drag began to where the pointer is now.
void Extend() {
  if (scope.ExtentWidth() != measuredWidth || scope.ExtentHeight() != measuredHeight) {
    Measure();
    if (!FindAnchor()) { Reset(); return; }
  }
  auto focus = CaretAt(pointer);
  Caret from{anchor, anchorStart}, to{focus};
  if (focus.block == anchor) {
    from.at = std::min(anchorStart, focus.at);
    to.at = std::max(anchorEnd, focus.at);
  } else if (focus.block < anchor) {
    from = focus;
    to = {anchor, anchorEnd};
  }
  std::vector<Mark> next;
  for (auto index = from.block; index <= to.block && index < blocks.size(); ++index) {
    auto start = index == from.block ? from.at : 0;
    auto end = index == to.block ? to.at : Read(blocks[index]);
    if (end > start) next.push_back({blocks[index].text, nullptr, start, end - start});
  }
  Show(next);
}

// Measures the scroll view and finds where in it the drag began.
bool Anchor() {
  Measure();
  if (!FindAnchor()) return false;
  auto& block = blocks[anchor];
  Read(block);
  anchorStart = anchorEnd = LetterAt(block, originPoint);
  // A double click's word, which the drag then grows from.
  if (originStart && originEnd) {
    auto start = LetterOf(block, originStart), end = LetterOf(block, originEnd);
    if (start <= anchorStart && anchorStart <= end) { anchorStart = start; anchorEnd = end; }
  }
  return true;
}

// From here on the drag is drawn here.
void Take() {
  leaving = false;
  dragging = true;
  Empty();
  viewChanged = scope.ViewChanged(auto_revoke, [](auto const&, auto const&) {
    try { if (dragging) Extend(); } catch (...) { Reset(); }
  });
  scroller.Start();
  Extend();
}

// The pointer has left the block it pressed. At the release the block's press handlers take a press that selected
// nothing in the block for a click, on a link too, and what the block selects is emptied here from now on. So a block
// that has selected nothing yet is first made to select the letter beside where the drag began, and the drag is drawn
// here once the block has said so.
void Leave() {
  if (!Anchor()) { Finish(); return; }
  auto const& block = blocks[anchor];
  if (!selected && block.length > 0) {
    auto focus = CaretAt(pointer);
    auto onward = focus.block > anchor || (focus.block == anchor && focus.at >= anchorEnd);
    auto letter = onward ? std::min(anchorEnd, block.length - 1) : std::max(anchorStart - 1, 0);
    auto start = At(block, letter), end = At(block, letter + 1);
    if (start && end) {
      leaving = true;
      forcing = true;
      origin.Select(start, end);
      forcing = false;
      if (!selected) return;
    }
  }
  Take();
}

void OwnSelectionChanged() {
  if (!origin) return;
  auto start = origin.SelectionStart(), end = origin.SelectionEnd();
  if (start && end && start.Offset() != end.Offset()) selected = true;
  if (leaving && selected && !forcing) Take();
}

bool Marked(TextBlock const& text) {
  return std::any_of(marks.begin(), marks.end(), [&text](Mark const& mark) { return mark.text == text; });
}

bool OnScrollBar(DependencyObject node) {
  for (; node && node != surface; node = VisualTreeHelper::GetParent(node)) {
    if (node.try_as<Primitives::ScrollBar>()) return true;
    if (node.try_as<ScrollViewer>()) return false;
  }
  return false;
}

void Pressed(PointerRoutedEventArgs const& args) {
  if (dragging) return;
  auto text = args.OriginalSource().try_as<TextBlock>();
  auto buttons = args.GetCurrentPoint(surface).Properties();
  // A click anywhere clears what is selected, but for scrolling by the scroll bar and a right click on it.
  if (OnScrollBar(args.OriginalSource().try_as<DependencyObject>())) return;
  if (text && buttons.IsRightButtonPressed() && Marked(text)) return;
  Clear();
  Finish();
  if (!text || !text.IsTextSelectionEnabled() || !buttons.IsLeftButtonPressed()) return;
  if (args.Pointer().PointerDeviceType() != Windows::Devices::Input::PointerDeviceType::Mouse) return;
  auto view = ScrollOf(text);
  if (!view) return;
  auto now = GetTickCount();
  auto where = args.GetCurrentPoint(surface).Position();
  repeated = now - pressedAt <= GetDoubleClickTime() && std::abs(where.X - pressedWhere.X) <= 4 && std::abs(where.Y - pressedWhere.Y) <= 4;
  pressedAt = now;
  pressedWhere = where;
  origin = text;
  scope = view;
  pointerId = args.Pointer().PointerId();
  originPoint = args.GetCurrentPoint(text).Position();
  originStart = nullptr;
  originEnd = nullptr;
  selected = false;
  leaving = false;
  originSelection = text.SelectionChanged(auto_revoke, [](auto const&, auto const&) {
    try { OwnSelectionChanged(); } catch (...) { Reset(); }
  });
}

void Moved(PointerRoutedEventArgs const& args) {
  if (args.Pointer().PointerId() != pointerId) return;
  if (dragging) {
    auto now = args.GetCurrentPoint(scope);
    if (!now.Properties().IsLeftButtonPressed()) { Finish(); return; }
    Empty();
    pointer = now.Position();
    Extend();
    return;
  }
  if (!origin) return;
  auto point = args.GetCurrentPoint(origin);
  if (!point.Properties().IsLeftButtonPressed()) { Finish(); return; }
  // The word a double click selected, which the block has selected by the time the pointer first moves.
  if (repeated && !originStart) {
    originStart = origin.SelectionStart();
    originEnd = origin.SelectionEnd();
  }
  auto at = point.Position();
  pointer = args.GetCurrentPoint(scope).Position();
  // While the pointer is on the block it pressed, where that block shows, the block selects within itself.
  if (leaving || (at.X >= 0 && at.Y >= 0 && at.X < origin.ActualWidth() && at.Y < origin.ActualHeight()
    && pointer.X >= 0 && pointer.Y >= 0 && pointer.X < scope.ActualWidth() && pointer.Y < scope.ActualHeight())) return;
  Leave();
}

// Past the scroll view's upper or lower edge the drag scrolls on, faster the further past it is.
void Scroll() {
  if (!dragging) return;
  auto height = static_cast<float>(scope.ActualHeight());
  auto past = pointer.Y < 0 ? pointer.Y : pointer.Y > height ? pointer.Y - height : 0;
  if (past == 0) return;
  auto step = std::clamp(past * 0.25f, -40.f, 40.f);
  scope.ChangeView(nullptr, scope.VerticalOffset() + (past < 0 ? std::min(step, -2.f) : std::max(step, 2.f)), nullptr, true);
}

// What is selected, block by block in reading order. A block that has left the page, or whose text was drawn again and
// so lost its mark, is no longer part of it.
std::wstring Selected() {
  std::wstring out;
  if (!scope || marks.empty()) return out;
  bool shown = false;
  for (DependencyObject node = scope; node && !shown; node = VisualTreeHelper::GetParent(node)) shown = node == surface;
  if (!shown) return out;
  Measure();
  std::unordered_map<void*, size_t> marked;
  for (size_t index = 0; index < marks.size(); ++index) marked[Key(marks[index].text)] = index;
  bool first = true;
  for (auto const& block : blocks) {
    auto found = marked.find(Key(block.text));
    if (found == marked.end()) continue;
    auto const& mark = marks[found->second];
    uint32_t index{};
    if (!block.text.TextHighlighters().IndexOf(mark.highlighter, index)) continue;
    auto text = block.text.Text();
    std::wstring_view all{text};
    if (static_cast<size_t>(mark.start) >= all.size()) continue;
    if (!first) out += L"\n";
    first = false;
    out += all.substr(mark.start, mark.length);
  }
  // Line ends as Windows writes them.
  std::wstring lines;
  lines.reserve(out.size() + out.size() / 16);
  for (size_t index = 0; index < out.size(); ++index) {
    if (out[index] == L'\r') { if (index + 1 < out.size() && out[index + 1] == L'\n') ++index; lines += L"\r\n"; }
    else if (out[index] == L'\n') lines += L"\r\n";
    else lines += out[index];
  }
  return lines;
}

bool Copy() {
  std::wstring text;
  try { text = Selected(); } catch (...) { return false; }
  if (text.empty() || !OpenClipboard(mainWindow)) return false;
  EmptyClipboard();
  auto bytes = (text.size() + 1) * sizeof(wchar_t);
  if (HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, bytes)) {
    if (auto target = GlobalLock(memory)) {
      memcpy(target, text.c_str(), bytes);
      GlobalUnlock(memory);
      if (!SetClipboardData(CF_UNICODETEXT, memory)) GlobalFree(memory);
    } else {
      GlobalFree(memory);
    }
  }
  CloseClipboard();
  return true;
}

template <typename Handler>
Windows::Foundation::IInspectable Guarded(Handler handler) {
  return box_value(PointerEventHandler{[handler](auto const&, PointerRoutedEventArgs const& args) {
    try { handler(args); } catch (...) { Reset(); }
  }});
}
}

void AttachSelection(UIElement const& element) {
  surface = element;
  ground = Application::Current().Resources().Lookup(box_value(L"UmbraticSelectionBrush")).as<Brush>();
  letters = SolidColorBrush{Windows::UI::Colors::White()};
  MenuFlyoutItem copy;
  copy.Text(L"Copy");
  copy.Click([](auto const&, auto const&) { Copy(); });
  copyMenu = MenuFlyout{};
  copyMenu.Items().Append(copy);
  // A menu of an island follows Windows' theme unless told the interface's.
  copyMenu.Opening([](auto const&, auto const&) {
    try {
      auto target = copyMenu.Target();
      if (!target) return;
      Style style{xaml_typename<MenuFlyoutPresenter>()};
      style.Setters().Append(Setter{FrameworkElement::RequestedThemeProperty(), box_value(target.ActualTheme())});
      copyMenu.MenuFlyoutPresenterStyle(style);
    } catch (...) {}
  });
  scroller = DispatcherTimer{};
  scroller.Interval(std::chrono::milliseconds(16));
  scroller.Tick([](auto const&, auto const&) {
    try { Scroll(); } catch (...) { Reset(); }
  });
  pressedHandler = Guarded(Pressed);
  movedHandler = Guarded(Moved);
  // The block lets go of the pointer at the release, and it is this its press handlers go by.
  releasedHandler = Guarded([](PointerRoutedEventArgs const& args) {
    if (args.Pointer().PointerId() == pointerId) Finish();
  });
  surface.AddHandler(UIElement::PointerPressedEvent(), pressedHandler, true);
  surface.AddHandler(UIElement::PointerMovedEvent(), movedHandler, true);
  surface.AddHandler(UIElement::PointerReleasedEvent(), releasedHandler, true);
  surface.AddHandler(UIElement::PointerCanceledEvent(), releasedHandler, true);
  surface.AddHandler(UIElement::PointerCaptureLostEvent(), releasedHandler, true);
}

void DetachSelection() {
  if (!surface) return;
  Reset();
  surface.RemoveHandler(UIElement::PointerPressedEvent(), pressedHandler);
  surface.RemoveHandler(UIElement::PointerMovedEvent(), movedHandler);
  surface.RemoveHandler(UIElement::PointerReleasedEvent(), releasedHandler);
  surface.RemoveHandler(UIElement::PointerCanceledEvent(), releasedHandler);
  surface.RemoveHandler(UIElement::PointerCaptureLostEvent(), releasedHandler);
  pressedHandler = movedHandler = releasedHandler = nullptr;
  scroller = nullptr;
  copyMenu = nullptr;
  ground = nullptr;
  letters = nullptr;
  scope = nullptr;
  surface = nullptr;
}

bool HandleCopy(MSG const& message) {
  if (message.message != WM_KEYDOWN || marks.empty() || dragging) return false;
  if (!(GetKeyState(VK_CONTROL) & 0x8000) || (message.wParam != 'C' && message.wParam != VK_INSERT)) return false;
  if ((GetKeyState(VK_SHIFT) & 0x8000) || (GetKeyState(VK_MENU) & 0x8000)) return false;
  if (GetAncestor(message.hwnd, GA_ROOT) != mainWindow || GetForegroundWindow() != mainWindow) return false;
  try {
    // A text field that has the keyboard and a selection of its own copies that.
    auto focus = FocusManager::GetFocusedElement(surface.XamlRoot());
    if (auto field = focus.try_as<TextBox>(); field && field.SelectionLength() > 0) return false;
    if (focus.try_as<RichEditBox>() || focus.try_as<PasswordBox>()) return false;
    return Copy();
  } catch (...) {}
  return false;
}
}
