#include "pch.h"
#include "UmbraticModule.h"
#include "UmbraticVersion.h"
#include "../../../native/shared/UpdateRelease.h"
#include <fstream>
#include <shlobj.h>
#include <winrt/Windows.ApplicationModel.h>

using namespace winrt;
using namespace Microsoft::ReactNative;

namespace umbratic::windows {
HWND mainWindow{};
static ReactContext windowContext;
static std::vector<std::string> shortcuts;
static bool recordingShortcut{};
static std::vector<std::string> typingShortcuts;

static std::wstring Environment(wchar_t const* key) {
  auto size = GetEnvironmentVariableW(key, nullptr, 0);
  if (!size) return {};
  std::wstring value(size, L'\0');
  value.resize(GetEnvironmentVariableW(key, value.data(), size));
  return value;
}

std::filesystem::path LocalAppData() {
  PWSTR raw{};
  auto result = SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_DEFAULT, nullptr, &raw);
  std::filesystem::path folder(SUCCEEDED(result) && raw ? raw : L"");
  CoTaskMemFree(raw);
  if (folder.empty()) throw std::runtime_error("The local application data folder is unavailable.");
  return folder;
}

static std::filesystem::path RoamingAppData() {
  PWSTR raw{};
  auto result = SHGetKnownFolderPath(FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, nullptr, &raw);
  std::filesystem::path folder(SUCCEEDED(result) && raw ? raw : L"");
  CoTaskMemFree(raw);
  if (folder.empty()) throw std::runtime_error("The application data folder is unavailable. Set UMBRATIC_HOME to a writable absolute directory.");
  return folder;
}

// Matches crates/umbratic-engine/src/main.rs: UMBRATIC_HOME when set, else %APPDATA%\Umbratic.
std::string DataDirectory() {
  auto path = Environment(L"UMBRATIC_HOME");
  if (path.empty()) {
    std::wstring executable(32768, L'\0');
    auto length = GetModuleFileNameW(nullptr, executable.data(), static_cast<DWORD>(executable.size()));
    if (length > 0 && length < executable.size()) {
      executable.resize(length);
      std::ifstream marker(std::filesystem::path(executable).parent_path() / L"umbratic-root.txt", std::ios::binary);
      if (marker) {
        std::string saved((std::istreambuf_iterator<char>(marker)), std::istreambuf_iterator<char>());
        while (!saved.empty() && (saved.back() == '\r' || saved.back() == '\n' || saved.back() == ' ')) saved.pop_back();
        path = to_hstring(saved).c_str();
      }
    }
  }
  if (path.empty()) path = (RoamingAppData() / L"Umbratic").wstring();
  auto root = std::filesystem::path(path);
  if (!root.is_absolute()) throw std::runtime_error("UMBRATIC_HOME must be an absolute path.");
  std::filesystem::create_directories(root);
  return to_string(root.wstring());
}

void UmbraticWindowModule::Initialize(ReactContext const& value) noexcept {
  context = value;
  windowContext = value;
}

void UmbraticWindowModule::SetDragRegionMethod(double x, double y, double width, double height) noexcept {
  context.UIDispatcher().Post([x, y, width, height]() { SetDragRegion(x, y, width, height); });
}

void UmbraticWindowModule::SetAppearance(std::string theme) noexcept {
  if (theme != "system" && theme != "light" && theme != "dark") return;
  context.UIDispatcher().Post([theme = std::move(theme)]() {
    try { ApplyAppearance(to_hstring(theme)); } catch (...) {}
  });
}

void UmbraticWindowModule::ConfigureShortcuts(std::vector<std::string> chords, bool recording, std::vector<std::string> typing) noexcept {
  context.UIDispatcher().Post([chords = std::move(chords), recording, typing = std::move(typing)]() {
    shortcuts = chords;
    recordingShortcut = recording;
    typingShortcuts = typing;
  });
}

void UmbraticWindowModule::WindowCommand(std::string name) noexcept {
  context.UIDispatcher().Post([name = std::move(name)]() {
    if (!mainWindow) return;
    if (name == "minimize") ShowWindow(mainWindow, SW_MINIMIZE);
    else if (name == "maximize") ShowWindow(mainWindow, IsZoomed(mainWindow) ? SW_RESTORE : SW_MAXIMIZE);
    else if (name == "close") PostMessageW(mainWindow, WM_CLOSE, 0, 0);
  });
}

void UmbraticWindowModule::SetCursor(std::string kind) noexcept {
  context.UIDispatcher().Post([kind = std::move(kind)]() {
    SetCursorKind(kind);
  });
}

void UmbraticWindowModule::WindowReady() noexcept {
  context.UIDispatcher().Post([]() {
    RevealWindow();
  });
}

void UmbraticWindowModule::StartDictation() noexcept {
  context.UIDispatcher().Post([]() {
    if (!mainWindow || GetForegroundWindow() != mainWindow) return;
    INPUT inputs[4]{};
    inputs[0].type = INPUT_KEYBOARD;
    inputs[0].ki.wVk = VK_LWIN;
    inputs[1].type = INPUT_KEYBOARD;
    inputs[1].ki.wVk = 'H';
    inputs[2].type = INPUT_KEYBOARD;
    inputs[2].ki.wVk = 'H';
    inputs[2].ki.dwFlags = KEYEVENTF_KEYUP;
    inputs[3].type = INPUT_KEYBOARD;
    inputs[3].ki.wVk = VK_LWIN;
    inputs[3].ki.dwFlags = KEYEVENTF_KEYUP;
    SendInput(static_cast<UINT>(sizeof(inputs) / sizeof(inputs[0])), inputs, sizeof(INPUT));
  });
}

void UmbraticWindowModule::SetKeepAwake(bool awake) noexcept {
  context.UIDispatcher().Post([awake]() {
    SetThreadExecutionState(awake ? (ES_CONTINUOUS | ES_SYSTEM_REQUIRED) : ES_CONTINUOUS);
  });
}

void NotifyWindowState(bool maximized) {
  if (windowContext.Handle()) {
    windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticWindowState", JSValueObject{{"maximized", maximized}});
  }
}

void NotifyWindowActive() {
  if (windowContext.Handle()) {
    windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticWindowState", JSValueObject{{"active", true}});
  }
}

bool HandleShortcut(MSG const& message) {
  if (message.message != WM_KEYDOWN && message.message != WM_SYSKEYDOWN) return false;
  if (GetAncestor(message.hwnd, GA_ROOT) != mainWindow || GetForegroundWindow() != mainWindow) return false;
  std::string key;
  switch (message.wParam) {
    case VK_LEFT: key = "ArrowLeft"; break;
    case VK_RIGHT: key = "ArrowRight"; break;
    case VK_UP: key = "ArrowUp"; break;
    case VK_DOWN: key = "ArrowDown"; break;
    case VK_SPACE: key = "Space"; break;
    case VK_RETURN: key = "Enter"; break;
    case VK_BACK: key = "Backspace"; break;
    case VK_DELETE: key = "Delete"; break;
    case VK_HOME: key = "Home"; break;
    case VK_END: key = "End"; break;
    case VK_PRIOR: key = "PageUp"; break;
    case VK_NEXT: key = "PageDown"; break;
    case VK_ESCAPE: key = "Escape"; break;
    case VK_TAB: return false;
    case VK_OEM_COMMA: key = ","; break;
    case VK_OEM_PERIOD: key = "."; break;
    case VK_OEM_1: key = ";"; break;
    case VK_OEM_2: key = "/"; break;
    case VK_OEM_4: key = "["; break;
    case VK_OEM_6: key = "]"; break;
    case VK_OEM_7: key = "'"; break;
    case VK_OEM_MINUS: key = "-"; break;
    case VK_OEM_PLUS: key = "="; break;
    default:
      if (message.wParam >= 'A' && message.wParam <= 'Z') key = static_cast<char>(message.wParam);
      else if (message.wParam >= '0' && message.wParam <= '9') key = static_cast<char>(message.wParam);
      else return false;
  }
  bool control = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
  bool alt = (GetKeyState(VK_MENU) & 0x8000) != 0;
  // Ignore Windows key combos and AltGr (Ctrl + Right Alt) used for typing international characters.
  if ((GetKeyState(VK_LWIN) & 0x8000) || (GetKeyState(VK_RWIN) & 0x8000) || (control && (GetKeyState(VK_RMENU) & 0x8000))) return false;
  std::string chord = control ? "Mod+" : "";
  if (alt) chord += "Alt+";
  if (GetKeyState(VK_SHIFT) & 0x8000) chord += "Shift+";
  chord += key;
  if (!windowContext.Handle()) return false;
  auto root = XamlUIService::GetXamlRoot(windowContext.Properties().Handle());
  if (!root) return false;
  auto focus = Windows::UI::Xaml::Input::FocusManager::GetFocusedElement(root);
  bool editing = focus && (focus.try_as<Windows::UI::Xaml::Controls::TextBox>() ||
    focus.try_as<Windows::UI::Xaml::Controls::RichEditBox>() ||
    focus.try_as<Windows::UI::Xaml::Controls::PasswordBox>());
  bool typing = !recordingShortcut && editing && std::find(typingShortcuts.begin(), typingShortcuts.end(), chord) != typingShortcuts.end();
  if (!recordingShortcut && !typing && (std::find(shortcuts.begin(), shortcuts.end(), chord) == shortcuts.end() || (editing && chord != "Escape"))) {
    return false;
  }
  JSValueObject payload{{"chord", chord}, {"repeat", (message.lParam & (1LL << 30)) != 0}};
  windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticShortcut", std::move(payload));
  return true;
}

static std::string UpdateArchitecture() {
  USHORT process{}, machine{};
  if (!IsWow64Process2(GetCurrentProcess(), &process, &machine)) return {};
  if (machine == IMAGE_FILE_MACHINE_ARM64) return "arm64";
  if (machine == IMAGE_FILE_MACHINE_AMD64) return "x64";
  return {};
}

void UmbraticUpdateModule::Initialize(ReactContext const& value) noexcept {
  context = value;
}

void UmbraticUpdateModule::AppBuild(ReactPromise<JSValue> promise) noexcept {
  try {
    std::string version = UMBRATIC_VERSION;
    try {
      auto installed = Windows::ApplicationModel::Package::Current().Id().Version();
      version = std::to_string(installed.Major) + "." + std::to_string(installed.Minor) + "." + std::to_string(installed.Build);
    } catch (hresult_error const& error) {
      if (error.code() != HRESULT_FROM_WIN32(APPMODEL_ERROR_NO_PACKAGE)) throw;
    }
    auto architecture = UpdateArchitecture();
    if (architecture.empty()) { promise.Reject("Updates are not available for this device."); return; }
    promise.Resolve(JSValueObject{{"version", version}, {"platform", "windows"}, {"architecture", architecture}});
  } catch (...) {
    promise.Reject("The installed version could not be read. Reinstall Umbratic to check for updates.");
  }
}

static fire_and_forget LaunchUpdateRelease(std::string tag, bool download, ReactPromise<void> promise) {
  try {
    auto url = ::umbratic::updates::releaseUrl(tag, "windows", UpdateArchitecture(), download);
    if (url.empty()) { promise.Reject("The update link is invalid. Check for updates again."); co_return; }
    if (co_await Windows::System::Launcher::LaunchUriAsync(Windows::Foundation::Uri(to_hstring(url)))) promise.Resolve();
    else promise.Reject("Could not open your browser. Check your default browser and try again.");
  } catch (...) {
    promise.Reject("Could not open your browser. Check your default browser and try again.");
  }
}

void UmbraticUpdateModule::OpenUpdateRelease(std::string tag, bool download, ReactPromise<void> promise) noexcept {
  context.UIDispatcher().Post([tag = std::move(tag), download, promise]() { LaunchUpdateRelease(tag, download, promise); });
}

void PackageProvider::CreatePackage(IReactPackageBuilder const& builder) noexcept {
  AddAttributedModules(builder);
}
}
