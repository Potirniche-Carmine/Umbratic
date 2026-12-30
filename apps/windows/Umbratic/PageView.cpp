// A page an agent made, drawn by Edge's WebView2: `html` whole, as packages/app/src/DocumentViews.tsx has it. The page is
// somebody else's, so it gets no origin, no files and nothing kept: it is answered from memory at an address that is
// nowhere, sandboxed, in a private profile. A link opens in the person's browser and never here. The Mac's is
// native/macos/UMPageView.mm.
//
// WinUI 2's own WebView2 control is for UWP windows. Here the page has a window of its own over the island, which keeps
// to the place its element has in the interface; what the interface draws over that place is under the page.
#include "PageView.h"
#include "UmbraticModule.h"
#include <cmath>
#include <cwctype>
#include <map>
#include <utility>
#include <shcore.h>
#include <shlwapi.h>
#include <winrt/Microsoft.Web.WebView2.Core.h>
#include <winrt/Windows.Storage.Streams.h>

#pragma comment(lib, "shcore.lib")

using namespace winrt;
using namespace Microsoft::ReactNative;
using namespace Microsoft::Web::WebView2::Core;
using namespace Windows::UI::Xaml;

namespace umbratic::windows {
static constexpr wchar_t PAGE_ADDRESS[] = L"https://page.invalid/";
static constexpr wchar_t PAGE_HEADERS[] =
  L"Content-Type: text/html; charset=utf-8\r\n"
  L"Content-Security-Policy: sandbox allow-scripts allow-forms allow-modals allow-popups\r\n"
  L"Referrer-Policy: no-referrer\r\n"
  L"Cache-Control: no-store";

static bool HasScheme(hstring const& address, std::initializer_list<std::wstring_view> schemes) {
  std::wstring_view text{address};
  auto colon = text.find(L':');
  if (colon == std::wstring_view::npos) return false;
  std::wstring scheme{text.substr(0, colon)};
  for (auto& letter : scheme) letter = static_cast<wchar_t>(towlower(letter));
  return std::find(schemes.begin(), schemes.end(), std::wstring_view{scheme}) != schemes.end();
}

static void OpenOutside(hstring const& address) {
  if (HasScheme(address, {L"http", L"https", L"mailto"})) ShellExecuteW(mainWindow, L"open", address.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
}

static HWND NewPageWindow() {
  static ATOM const kind = [] {
    WNDCLASSW made{};
    made.lpfnWndProc = DefWindowProcW;
    made.hInstance = GetModuleHandleW(nullptr);
    made.lpszClassName = L"UmbraticPage";
    return RegisterClassW(&made);
  }();
  if (!kind || !mainWindow) return nullptr;
  return CreateWindowExW(0, L"UmbraticPage", L"", WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0, 0, 0, mainWindow, nullptr, GetModuleHandleW(nullptr), nullptr);
}

static std::wstring g_envFolder;
static CoreWebView2Environment g_cachedEnv{nullptr};
static Windows::Foundation::IAsyncOperation<CoreWebView2Environment> g_pendingEnv{nullptr};
static event_token g_envExitedToken{};

static Windows::Foundation::IAsyncOperation<CoreWebView2Environment> GetSharedEnvironment(std::wstring const& folder) {
  if (g_cachedEnv && g_envFolder == folder) {
    co_return g_cachedEnv;
  }
  if (g_pendingEnv && g_envFolder == folder) {
    co_return co_await g_pendingEnv;
  }
  if (g_cachedEnv && g_envExitedToken.value) {
    try { g_cachedEnv.BrowserProcessExited(g_envExitedToken); } catch (...) {}
    g_envExitedToken = {};
  }
  g_envFolder = folder;
  g_cachedEnv = nullptr;
  auto op = CoreWebView2Environment::CreateWithOptionsAsync(L"", folder.c_str(), CoreWebView2EnvironmentOptions{});
  g_pendingEnv = op;
  try {
    auto env = co_await op;
    if (g_pendingEnv == op) {
      g_pendingEnv = nullptr;
      g_cachedEnv = env;
      g_envExitedToken = env.BrowserProcessExited([folder](auto&&, auto&&) {
        if (g_envFolder == folder) {
          g_cachedEnv = nullptr;
          g_envExitedToken = {};
        }
      });
    }
    co_return env;
  } catch (...) {
    if (g_pendingEnv == op) g_pendingEnv = nullptr;
    throw;
  }
}

// One page, held by the handlers of the element whose place it takes. Used by the window's thread alone.
struct Page : std::enable_shared_from_this<Page> {
  weak_ref<FrameworkElement> element;
  std::string html;

  ~Page() { Close(); }

  void Show(std::string text) {
    if (text == html) return;
    html = std::move(text);
    try { if (controller) controller.CoreWebView2().Navigate(PAGE_ADDRESS); } catch (...) {}
  }

  fire_and_forget Open() {
    [[maybe_unused]] auto const self = shared_from_this();
    if (window) co_return;
    window = NewPageWindow();
    if (!window) co_return;
    // Taken off the screen, or put on it again, while the browser starts: that start is over.
    auto const mine = window;
    try {
      auto folder = std::filesystem::path(to_hstring(DataDirectory()).c_str()) / L"web";
      auto environment = co_await GetSharedEnvironment(folder.wstring());
      if (window != mine) co_return;
      auto options = environment.CreateCoreWebView2ControllerOptions();
      options.IsInPrivateModeEnabled(true);
      auto parent = CoreWebView2ControllerWindowReference::CreateFromWindowHandle(reinterpret_cast<uint64_t>(mine));
      auto made = co_await environment.CreateCoreWebView2ControllerAsync(parent, options);
      if (window != mine) { made.Close(); co_return; }
      controller = made;
      Prepare(environment);
      placed = {};
      Place();
      ShowWindow(window, SW_SHOWNA);
      controller.CoreWebView2().Navigate(PAGE_ADDRESS);
    } catch (...) {
      if (window == mine) Close();
    }
  }

  // Keeps the page's window over its element, in the window's own pixels.
  void Place() {
    auto view = element.get();
    if (!controller || !view) return;
    try {
      auto root = view.XamlRoot();
      double scale = root ? root.RasterizationScale() : GetDpiForWindow(mainWindow) / 96.0;
      auto box = view.TransformToVisual(nullptr).TransformBounds({0, 0, static_cast<float>(view.ActualWidth()), static_cast<float>(view.ActualHeight())});
      RECT next{std::lround(box.X * scale), std::lround(box.Y * scale), std::lround((box.X + box.Width) * scale), std::lround((box.Y + box.Height) * scale)};
      if (EqualRect(&next, &placed)) return;
      placed = next;
      auto width = next.right - next.left, height = next.bottom - next.top;
      SetWindowPos(window, HWND_TOP, next.left, next.top, width, height, SWP_NOACTIVATE);
      controller.Bounds({0, 0, static_cast<float>(width), static_cast<float>(height)});
    } catch (...) {}
  }

  // Its scripts and sounds end at once, and the keyboard goes back to the interface if the page had it.
  void Close() {
    if (!window) return;
    bool focused = IsChild(window, GetFocus());
    try { if (controller) controller.Close(); } catch (...) {}
    controller = nullptr;
    DestroyWindow(std::exchange(window, nullptr));
    if (focused && mainWindow) SetFocus(mainWindow);
  }

 private:
  HWND window{};
  RECT placed{};
  CoreWebView2Controller controller{nullptr};

  // The handlers hold the page weakly: it owns the controller that holds them.
  void Prepare(CoreWebView2Environment const& environment) {
    auto core = controller.CoreWebView2();
    auto settings = core.Settings();
    settings.AreHostObjectsAllowed(false);
    settings.IsWebMessageEnabled(false);
    settings.AreDevToolsEnabled(false);
    settings.AreBrowserAcceleratorKeysEnabled(false);
    settings.IsStatusBarEnabled(false);

    core.AddWebResourceRequestedFilter(hstring{PAGE_ADDRESS} + L"*", CoreWebView2WebResourceContext::All);
    core.WebResourceRequested([weak = weak_from_this(), environment](auto&&, CoreWebView2WebResourceRequestedEventArgs const& asked) {
      auto self = weak.lock();
      if (!self) return;
      try {
        Windows::Storage::Streams::IRandomAccessStream body{nullptr};
        auto const address = asked.Request().Uri();
        if (std::wstring_view{address} == PAGE_ADDRESS) {
          com_ptr<IStream> bytes;
          bytes.attach(SHCreateMemStream(reinterpret_cast<BYTE const*>(self->html.data()), static_cast<UINT>(self->html.size())));
          if (!bytes) return;
          check_hresult(CreateRandomAccessStreamOverStream(bytes.get(), BSOS_DEFAULT, guid_of<Windows::Storage::Streams::IRandomAccessStream>(), put_abi(body)));
          asked.Response(environment.CreateWebResourceResponse(body, 200, L"OK", PAGE_HEADERS));
        } else {
          asked.Response(environment.CreateWebResourceResponse(body, 404, L"Not Found", L""));
        }
      } catch (...) {}
    });
    core.NavigationStarting([](auto&&, CoreWebView2NavigationStartingEventArgs const& going) {
      std::wstring const address{PAGE_ADDRESS};
      auto to = going.Uri();
      std::wstring_view const text{to};
      // The page itself, and a place within it. It never goes elsewhere by itself.
      if (text == address || text.starts_with(address + L"#")) return;
      going.Cancel(true);
      if (going.IsUserInitiated()) OpenOutside(to);
    });
    core.FrameNavigationStarting([](auto&&, CoreWebView2NavigationStartingEventArgs const& going) {
      if (!HasScheme(going.Uri(), {L"http", L"https", L"about", L"data", L"blob"})) going.Cancel(true);
    });
    core.NewWindowRequested([](auto&&, CoreWebView2NewWindowRequestedEventArgs const& asked) {
      asked.Handled(true);
      if (asked.IsUserInitiated()) OpenOutside(asked.Uri());
    });
    core.PermissionRequested([](auto&&, CoreWebView2PermissionRequestedEventArgs const& asked) { asked.State(CoreWebView2PermissionState::Deny); });
    core.DownloadStarting([](auto&&, CoreWebView2DownloadStartingEventArgs const& asked) { asked.Cancel(true); });
    // Escape closes the file the page is in, also while the page has the keyboard: `HandleShortcut` takes it from here.
    controller.AcceleratorKeyPressed([](auto&&, CoreWebView2AcceleratorKeyPressedEventArgs const& pressed) {
      if (pressed.VirtualKey() != VK_ESCAPE || pressed.KeyEventKind() != CoreWebView2KeyEventKind::KeyDown) return;
      pressed.Handled(true);
      PostMessageW(mainWindow, WM_KEYDOWN, VK_ESCAPE, pressed.KeyEventLParam());
    });
  }
};

struct PageViewManager : implements<PageViewManager, IViewManager, IViewManagerWithNativeProperties> {
  hstring Name() const noexcept { return L"UmbraticPage"; }

  FrameworkElement CreateView() {
    Controls::Border view;
    auto page = std::make_shared<Page>();
    page->element = make_weak(view.as<FrameworkElement>());
    std::erase_if(pages, [](auto const& kept) { return kept.second.expired(); });
    pages[get_abi(view.as<Windows::Foundation::IUnknown>())] = page;
    view.Loaded([page](auto&&, auto&&) { page->Open(); });
    view.Unloaded([page](auto&&, auto&&) { page->Close(); });
    view.LayoutUpdated([page](auto&&, auto&&) { page->Place(); });
    return view;
  }

  Windows::Foundation::Collections::IMapView<hstring, ViewManagerPropertyType> NativeProps() const {
    auto props = single_threaded_map<hstring, ViewManagerPropertyType>();
    props.Insert(L"html", ViewManagerPropertyType::String);
    return props.GetView();
  }

  void UpdateProperties(FrameworkElement const& view, IJSValueReader const& reader) {
    auto changed = JSValueObject::ReadFrom(reader);
    auto found = pages.find(get_abi(view.as<Windows::Foundation::IUnknown>()));
    auto page = found == pages.end() ? nullptr : found->second.lock();
    auto html = changed.find("html");
    if (page && html != changed.end()) page->Show(html->second.IsNull() ? std::string{} : html->second.AsString());
  }

 private:
  std::map<void*, std::weak_ptr<Page>> pages;
};

void AddPageView(IReactPackageBuilder const& builder) noexcept {
  // Windows 11 has the runtime, and most of Windows 10. Without it an HTML file shows its source, as before.
  try {
    if (CoreWebView2Environment::GetAvailableBrowserVersionString().empty()) return;
    builder.AddViewManager(L"UmbraticPage", [] { return make<PageViewManager>(); });
  } catch (...) {}
}
}
