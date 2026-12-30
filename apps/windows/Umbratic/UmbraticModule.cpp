#include "pch.h"
#include "UmbraticModule.h"
#include "PageView.h"
#include "UmbraticVersion.h"
#include "../../../native/shared/UpdateRelease.h"
#include <fstream>
#include <bcrypt.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <wincodec.h>
#include <cwctype>
#include <appmodel.h>
#include <winrt/Windows.ApplicationModel.h>
#include <winrt/Windows.Data.Xml.Dom.h>
#include <winrt/Windows.UI.Notifications.h>

using namespace winrt;
using namespace Microsoft::ReactNative;

namespace umbratic::windows {
HWND mainWindow{};
static ReactContext windowContext;
static std::vector<std::string> shortcuts;
static bool recordingShortcut{};
static std::vector<std::string> typingShortcuts;
static std::atomic<bool> terminateAcked{false};

static std::vector<uint8_t> DecodeBase64(std::string_view input) {
  std::vector<uint8_t> out;
  out.reserve(input.size() * 3 / 4);
  uint32_t buf = 0;
  int bits = 0;
  for (unsigned char ch : input) {
    uint32_t val = 0;
    if (ch >= 'A' && ch <= 'Z') val = ch - 'A';
    else if (ch >= 'a' && ch <= 'z') val = ch - 'a' + 26;
    else if (ch >= '0' && ch <= '9') val = ch - '0' + 52;
    else if (ch == '+') val = 62;
    else if (ch == '/') val = 63;
    else continue;
    buf = (buf << 6) | val;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push_back(static_cast<uint8_t>((buf >> bits) & 0xFF));
    }
  }
  return out;
}

static std::string EncodeBase64(std::vector<uint8_t> const& bytes) {
  static constexpr char table[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  std::string out;
  out.reserve((bytes.size() + 2) / 3 * 4);
  for (size_t i = 0; i < bytes.size(); i += 3) {
    uint32_t chunk = static_cast<uint32_t>(bytes[i]) << 16;
    if (i + 1 < bytes.size()) chunk |= static_cast<uint32_t>(bytes[i + 1]) << 8;
    if (i + 2 < bytes.size()) chunk |= bytes[i + 2];
    out.push_back(table[(chunk >> 18) & 63]);
    out.push_back(table[(chunk >> 12) & 63]);
    out.push_back(i + 1 < bytes.size() ? table[(chunk >> 6) & 63] : '=');
    out.push_back(i + 2 < bytes.size() ? table[chunk & 63] : '=');
  }
  return out;
}

static std::string PercentDecode(std::string_view input) {
  std::string out;
  out.reserve(input.size());
  auto hex = [](char c) -> int {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
  };
  for (size_t i = 0; i < input.size(); ++i) {
    if (input[i] == '%' && i + 2 < input.size()) {
      int hi = hex(input[i + 1]), lo = hex(input[i + 2]);
      if (hi >= 0 && lo >= 0) {
        out.push_back(static_cast<char>((hi << 4) | lo));
        i += 2;
        continue;
      }
    }
    out.push_back(input[i]);
  }
  return out;
}

// Below, with the other WIC code.
static bool ClipboardPicture(std::vector<uint8_t> const& bytes, HGLOBAL& png, HGLOBAL& dib);

static bool ReadImageSource(std::string const& uriOrPath, std::vector<uint8_t>& outBytes, std::string& outExt) {
  outBytes.clear();
  outExt = "png";
  if (uriOrPath.empty()) return false;
  if (uriOrPath.rfind("data:", 0) == 0) {
    auto comma = uriOrPath.find(',');
    if (comma == std::string::npos) return false;
    auto header = uriOrPath.substr(0, comma);
    std::string lower = header;
    std::transform(lower.begin(), lower.end(), lower.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    if (lower.find("image/jpeg") != std::string::npos || lower.find("image/jpg") != std::string::npos) outExt = "jpg";
    else if (lower.find("image/webp") != std::string::npos) outExt = "webp";
    else if (lower.find("image/gif") != std::string::npos) outExt = "gif";
    else outExt = "png";
    std::string_view payload(uriOrPath.data() + comma + 1, uriOrPath.size() - comma - 1);
    if (lower.find(";base64") != std::string::npos) {
      outBytes = DecodeBase64(payload);
    } else {
      auto decoded = PercentDecode(payload);
      outBytes.assign(decoded.begin(), decoded.end());
    }
    return !outBytes.empty();
  }
  std::string path = uriOrPath;
  if (path.rfind("file:///", 0) == 0) path = PercentDecode(path.substr(8));
  else if (path.rfind("file://", 0) == 0) path = PercentDecode(path.substr(7));
  auto fsPath = std::filesystem::path(to_hstring(path).c_str());
  std::ifstream file(fsPath, std::ios::binary);
  if (!file) return false;
  outBytes.assign(std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>());
  auto ext = fsPath.extension().string();
  if (!ext.empty() && ext[0] == '.') ext.erase(0, 1);
  if (!ext.empty()) outExt = ext;
  return !outBytes.empty();
}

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

// Matches crates/umbratic-engine/src/main.rs: UMBRATIC_HOME when set, else umbratic-root.txt beside
// the executable, else %APPDATA%\Umbratic-Dev in Debug builds or %APPDATA%\Umbratic in Release builds.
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
#ifdef _DEBUG
  if (path.empty()) path = (RoamingAppData() / L"Umbratic-Dev").wstring();
#else
  if (path.empty()) path = (RoamingAppData() / L"Umbratic").wstring();
#endif
  auto root = std::filesystem::path(path);
  if (!root.is_absolute()) throw std::runtime_error("UMBRATIC_HOME must be an absolute path.");
  std::filesystem::create_directories(root);
  return to_string(root.wstring());
}

// Scopes the single-instance mutex to the data folder so dev/test runs (`Umbratic-Dev` or a custom
// `UMBRATIC_HOME`) can run alongside the installed production Umbratic app without colliding.
std::wstring SingleInstanceMutexName() {
  try {
    auto normalize = [](std::filesystem::path const& path) {
      auto text = path.lexically_normal().wstring();
      for (auto& ch : text) ch = static_cast<wchar_t>(std::towlower(ch));
      while (text.size() > 3 && (text.back() == L'\\' || text.back() == L'/')) text.pop_back();
      return text;
    };
    auto current = normalize(std::filesystem::path(to_hstring(DataDirectory()).c_str()));
    auto production = normalize(RoamingAppData() / L"Umbratic");
    if (current != production) {
      uint64_t hash = 14695981039346656037ULL;
      for (wchar_t ch : current) {
        hash ^= static_cast<uint64_t>(ch);
        hash *= 1099511628211ULL;
      }
      wchar_t suffix[32]{};
      swprintf_s(suffix, L"%016llx", static_cast<unsigned long long>(hash));
      return std::wstring(L"Local\\Umbratic.Desktop.") + suffix;
    }
  } catch (...) {}
  return L"Local\\Umbratic.Desktop";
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

// Win+H opens voice typing, and closes it again while it is open.
static void PressVoiceTypingKeys() {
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
}

void UmbraticWindowModule::StartDictation() noexcept {
  context.UIDispatcher().Post([]() { PressVoiceTypingKeys(); });
}

void UmbraticWindowModule::StopDictation() noexcept {
  context.UIDispatcher().Post([]() { PressVoiceTypingKeys(); });
}

void UmbraticWindowModule::SetKeepAwake(bool awake) noexcept {
  // The computer and its screen stay on for as long as Umbratic is open, agents at work or not.
  context.UIDispatcher().Post([awake]() {
    SetThreadExecutionState(awake ? (ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) : ES_CONTINUOUS);
  });
}

void UmbraticWindowModule::ShowContextMenu(JSValueArray items, ReactPromise<JSValue> promise) noexcept {
  struct Entry { bool separator; std::string id; std::wstring label; bool disabled; };
  std::vector<Entry> entries;
  for (auto const& raw : items) {
    if (raw.Type() != JSValueType::Object) continue;
    auto const& obj = raw.AsObject();
    if (auto it = obj.find("separator"); it != obj.end() && it->second.Type() == JSValueType::Boolean && it->second.AsBoolean()) {
      entries.push_back({true, {}, {}, false});
      continue;
    }
    auto idIt = obj.find("id");
    auto labelIt = obj.find("label");
    if (idIt == obj.end() || labelIt == obj.end() || idIt->second.Type() != JSValueType::String || labelIt->second.Type() != JSValueType::String) continue;
    bool disabled = false;
    if (auto disIt = obj.find("disabled"); disIt != obj.end() && disIt->second.Type() == JSValueType::Boolean) disabled = disIt->second.AsBoolean();
    entries.push_back({false, idIt->second.AsString(), std::wstring(to_hstring(labelIt->second.AsString())), disabled});
  }
  context.UIDispatcher().Post([entries = std::move(entries), promise]() mutable {
    if (!mainWindow || entries.empty()) {
      promise.Resolve(JSValue::Null.Copy());
      return;
    }
    HMENU menu = CreatePopupMenu();
    if (!menu) {
      promise.Resolve(JSValue::Null.Copy());
      return;
    }
    std::vector<std::string> ids;
    for (auto const& entry : entries) {
      if (entry.separator) {
        AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
      } else {
        ids.push_back(entry.id);
        UINT cmd = static_cast<UINT>(ids.size());
        AppendMenuW(menu, MF_STRING | (entry.disabled ? MF_GRAYED : 0), cmd, entry.label.c_str());
      }
    }
    POINT pt{};
    GetCursorPos(&pt);
    SetForegroundWindow(mainWindow);
    UINT chosen = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, mainWindow, nullptr);
    DestroyMenu(menu);
    if (chosen >= 1 && chosen <= ids.size()) {
      promise.Resolve(JSValue(ids[chosen - 1]));
    } else {
      promise.Resolve(JSValue::Null.Copy());
    }
  });
}

void UmbraticWindowModule::CopyImage(std::string uriOrPath, ReactPromise<bool> promise) noexcept {
  std::vector<uint8_t> bytes;
  std::string ext;
  if (!ReadImageSource(uriOrPath, bytes, ext)) {
    promise.Resolve(false);
    return;
  }
  context.UIDispatcher().Post([bytes = std::move(bytes), promise]() {
    // Made before the clipboard is emptied, so a picture that cannot be read leaves what was copied in place.
    HGLOBAL png{}, dib{};
    if (!ClipboardPicture(bytes, png, dib)) {
      promise.Resolve(false);
      return;
    }
    bool pngTaken = false, dibTaken = false;
    if (OpenClipboard(mainWindow)) {
      if (EmptyClipboard()) {
        pngTaken = SetClipboardData(RegisterClipboardFormatW(L"PNG"), png) != nullptr;
        dibTaken = SetClipboardData(CF_DIBV5, dib) != nullptr;
      }
      CloseClipboard();
    }
    // The clipboard owns what it took; the rest is still ours to free.
    if (!pngTaken) GlobalFree(png);
    if (!dibTaken) GlobalFree(dib);
    promise.Resolve(pngTaken && dibTaken);
  });
}

void UmbraticWindowModule::SaveImage(std::string uriOrPath, std::string suggestedName, ReactPromise<bool> promise) noexcept {
  std::vector<uint8_t> bytes;
  std::string ext;
  if (!ReadImageSource(uriOrPath, bytes, ext)) {
    promise.Resolve(false);
    return;
  }
  context.UIDispatcher().Post([bytes = std::move(bytes), ext = std::move(ext), suggestedName = std::move(suggestedName), promise]() {
    com_ptr<IFileSaveDialog> dialog;
    if (FAILED(CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dialog)))) {
      promise.Resolve(false);
      return;
    }
    std::string fileName = suggestedName.empty() ? ("image." + ext) : suggestedName;
    dialog->SetFileName(to_hstring(fileName).c_str());
    dialog->SetDefaultExtension(to_hstring(ext).c_str());
    if (FAILED(dialog->Show(mainWindow))) {
      promise.Resolve(false);
      return;
    }
    com_ptr<IShellItem> item;
    if (FAILED(dialog->GetResult(item.put()))) {
      promise.Resolve(false);
      return;
    }
    PWSTR rawPath{};
    if (FAILED(item->GetDisplayName(SIGDN_FILESYSPATH, &rawPath)) || !rawPath) {
      promise.Resolve(false);
      return;
    }
    std::filesystem::path target(rawPath);
    CoTaskMemFree(rawPath);
    std::ofstream out(target, std::ios::binary | std::ios::trunc);
    if (!out) {
      promise.Resolve(false);
      return;
    }
    out.write(reinterpret_cast<char const*>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
    promise.Resolve(out.good());
  });
}

// Only a folder: nothing this is handed can run a program.
void UmbraticWindowModule::OpenFolder(std::string path) noexcept {
  context.UIDispatcher().Post([path = std::move(path)]() {
    std::filesystem::path folder(to_hstring(path).c_str());
    std::error_code missing;
    if (!std::filesystem::is_directory(folder, missing)) return;
    ShellExecuteW(mainWindow, L"open", folder.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
  });
}

void UmbraticWindowModule::AckTerminate() noexcept {
  terminateAcked.store(true);
}

static std::filesystem::path ExecutablePath() {
  std::wstring executable(32768, L'\0');
  auto length = GetModuleFileNameW(nullptr, executable.data(), static_cast<DWORD>(executable.size()));
  if (length == 0 || length >= executable.size()) return {};
  executable.resize(length);
  return executable;
}

// Installed as an MSIX package (a development registration): the package names the app to Windows itself.
static bool Packaged() {
  UINT32 length = 0;
  return GetCurrentPackageFullName(&length, nullptr) != APPMODEL_ERROR_NO_PACKAGE;
}

// How Windows knows the app a toast is from. Outside a package it is registered for the user, with the name and
// picture the toast shows; no Start menu shortcut is needed.
static constexpr wchar_t AppUserModelId[] = L"Umbratic.Desktop";

static Windows::UI::Notifications::ToastNotifier Notifier() {
  using Windows::UI::Notifications::ToastNotificationManager;
  if (Packaged()) return ToastNotificationManager::CreateToastNotifier();
  static bool registered = false;
  if (!registered) {
    HKEY key{};
    auto path = std::wstring(L"Software\\Classes\\AppUserModelId\\") + AppUserModelId;
    if (RegCreateKeyExW(HKEY_CURRENT_USER, path.c_str(), 0, nullptr, 0, KEY_SET_VALUE, nullptr, &key, nullptr) == ERROR_SUCCESS) {
      auto setText = [key](wchar_t const* name, std::wstring const& value) {
        RegSetValueExW(key, name, 0, REG_SZ, reinterpret_cast<BYTE const*>(value.c_str()), static_cast<DWORD>((value.size() + 1) * sizeof(wchar_t)));
      };
      setText(L"DisplayName", L"Umbratic");
      // The package's own logo, beside the folder the executable is in.
      auto logo = ExecutablePath().parent_path().parent_path() / L"Images" / L"Square44x44Logo.scale-200.png";
      std::error_code missing;
      if (std::filesystem::is_regular_file(logo, missing)) setText(L"IconUri", logo.wstring());
      RegCloseKey(key);
      registered = true;
    }
  }
  return ToastNotificationManager::CreateToastNotifier(AppUserModelId);
}

static std::string Field(JSValueObject const& object, char const* name) {
  auto it = object.find(name);
  return it != object.end() && it->second.Type() == JSValueType::String ? it->second.AsString() : std::string{};
}

void UmbraticWindowModule::Notify(JSValueObject notice) noexcept {
  auto title = Field(notice, "title"), body = Field(notice, "body"), channelId = Field(notice, "channelId"),
       taskId = Field(notice, "taskId"), computer = Field(notice, "computer");
  // Silent only when Settings › Notifications › Notification sound is off.
  auto sound = notice.find("sound");
  bool silent = sound != notice.end() && sound->second.Type() == JSValueType::Boolean && !sound->second.AsBoolean();
  context.UIDispatcher().Post([title = std::move(title), body = std::move(body), channelId = std::move(channelId), taskId = std::move(taskId), computer = std::move(computer), silent]() {
    try {
      using namespace Windows::UI::Notifications;
      Windows::Data::Xml::Dom::XmlDocument xml;
      xml.LoadXml(silent
        ? L"<toast><visual><binding template=\"ToastGeneric\"><text/><text/></binding></visual><audio silent=\"true\"/></toast>"
        : L"<toast><visual><binding template=\"ToastGeneric\"><text/><text/></binding></visual></toast>");
      auto texts = xml.GetElementsByTagName(L"text");
      texts.Item(0).AppendChild(xml.CreateTextNode(to_hstring(title.empty() ? std::string("Umbratic") : title)));
      texts.Item(1).AppendChild(xml.CreateTextNode(to_hstring(body)));
      ToastNotification toast{xml};
      // A click while Umbratic runs opens the window on the channel, task or environment. Raised on a thread of the system's.
      toast.Activated([channelId, taskId, computer](ToastNotification const&, Windows::Foundation::IInspectable const&) {
        if (!windowContext.Handle()) return;
        windowContext.UIDispatcher().Post([channelId, taskId, computer]() {
          OpenWindow();
          JSValueObject target;
          if (!channelId.empty()) target["channelId"] = channelId;
          if (!taskId.empty()) target["taskId"] = taskId;
          if (!computer.empty()) target["computer"] = computer;
          windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticNotificationClick", std::move(target));
        });
      });
      Notifier().Show(toast);
    } catch (...) {}
  });
}

// Launch at login is the Run value of the signed-in user, naming this executable. A package would need a StartupTask
// instead; there the switch is not offered.
static constexpr wchar_t RunKey[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
static constexpr wchar_t RunValue[] = L"Umbratic";

static std::wstring LaunchCommand() {
  auto executable = ExecutablePath();
  return executable.empty() ? std::wstring{} : L"\"" + executable.wstring() + L"\"";
}

void UmbraticWindowModule::GetLaunchAtLogin(ReactPromise<JSValue> promise) noexcept {
  auto command = LaunchCommand();
  if (Packaged() || command.empty()) {
    promise.Resolve(JSValue::Null.Copy());
    return;
  }
  std::wstring value(32768, L'\0');
  DWORD size = static_cast<DWORD>(value.size() * sizeof(wchar_t));
  bool on = RegGetValueW(HKEY_CURRENT_USER, RunKey, RunValue, RRF_RT_REG_SZ, nullptr, value.data(), &size) == ERROR_SUCCESS &&
    _wcsicmp(value.c_str(), command.c_str()) == 0;
  promise.Resolve(JSValue(on));
}

void UmbraticWindowModule::SetLaunchAtLogin(bool on, ReactPromise<bool> promise) noexcept {
  auto command = LaunchCommand();
  if (Packaged() || command.empty()) {
    promise.Reject("Launch at login is not available for this installation.");
    return;
  }
  LSTATUS result = on
    ? RegSetKeyValueW(HKEY_CURRENT_USER, RunKey, RunValue, REG_SZ, command.c_str(), static_cast<DWORD>((command.size() + 1) * sizeof(wchar_t)))
    : RegDeleteKeyValueW(HKEY_CURRENT_USER, RunKey, RunValue);
  // Turning off what was never on is done already.
  if (result != ERROR_SUCCESS && (on || result != ERROR_FILE_NOT_FOUND)) {
    promise.Reject(on ? "Could not have Umbratic open at login." : "Could not stop Umbratic opening at login.");
    return;
  }
  promise.Resolve(on);
}

void UmbraticWindowModule::RestartEngineMethod(ReactPromise<JSValue> promise) noexcept {
  context.UIDispatcher().Post([promise]() mutable {
    RestartEngine([promise](std::string url, std::string key, std::string theme) mutable {
      if (url.empty() || key.empty()) promise.Resolve(JSValue::Null.Copy());
      else promise.Resolve(JSValueObject{{"url", url}, {"key", key}, {"theme", theme}});
    });
  });
}

void NotifyEngineStopped() {
  if (windowContext.Handle()) windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticEngineStopped", JSValueObject{});
}

void NotifyWindowState(bool maximized) {
  if (windowContext.Handle()) {
    windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticWindowState", JSValueObject{{"maximized", maximized}});
  }
}

void NotifyWindowActive(bool active) {
  if (windowContext.Handle()) {
    windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticWindowState", JSValueObject{{"active", active}});
  }
}

void NotifyWillTerminate() {
  if (!windowContext.Handle()) return;
  terminateAcked.store(false);
  windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticWillTerminate", JSValueObject{});
  auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(300);
  MSG msg{};
  while (!terminateAcked.load() && std::chrono::steady_clock::now() < deadline) {
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }
    if (!terminateAcked.load()) Sleep(10);
  }
}

static bool TextFocused(Windows::UI::Xaml::XamlRoot const& root) {
  auto focus = Windows::UI::Xaml::Input::FocusManager::GetFocusedElement(root);
  return focus && (focus.try_as<Windows::UI::Xaml::Controls::TextBox>() ||
    focus.try_as<Windows::UI::Xaml::Controls::RichEditBox>() ||
    focus.try_as<Windows::UI::Xaml::Controls::PasswordBox>());
}

// How many of `size` bytes are the PNG: the clipboard hands over a block that can be longer than the file in it.
static size_t PngLength(uint8_t const* bytes, size_t size) {
  static constexpr uint8_t signature[] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'};
  if (size < sizeof(signature) || memcmp(bytes, signature, sizeof(signature)) != 0) return 0;
  size_t at = sizeof(signature);
  while (at + 12 <= size) {
    size_t length = (static_cast<size_t>(bytes[at]) << 24) | (static_cast<size_t>(bytes[at + 1]) << 16) | (static_cast<size_t>(bytes[at + 2]) << 8) | bytes[at + 3];
    bool last = memcmp(bytes + at + 4, "IEND", 4) == 0;
    if (length > size - at - 12) return 0;
    at += length + 12;
    if (last) return at;
  }
  return 0;
}

// A picture WIC holds as a PNG file's bytes; empty when it cannot be encoded.
static std::vector<uint8_t> EncodePng(IWICImagingFactory* factory, IWICBitmapSource* source) {
  std::vector<uint8_t> out;
  com_ptr<IStream> stream;
  stream.attach(SHCreateMemStream(nullptr, 0));
  com_ptr<IWICBitmapEncoder> encoder;
  com_ptr<IWICBitmapFrameEncode> frame;
  if (!stream) return out;
  if (FAILED(factory->CreateEncoder(GUID_ContainerFormatPng, nullptr, encoder.put())) || FAILED(encoder->Initialize(stream.get(), WICBitmapEncoderNoCache))) return out;
  if (FAILED(encoder->CreateNewFrame(frame.put(), nullptr)) || FAILED(frame->Initialize(nullptr))) return out;
  if (FAILED(frame->WriteSource(source, nullptr)) || FAILED(frame->Commit()) || FAILED(encoder->Commit())) return out;
  STATSTG stat{};
  LARGE_INTEGER start{};
  if (FAILED(stream->Stat(&stat, STATFLAG_NONAME)) || !stat.cbSize.QuadPart || FAILED(stream->Seek(start, STREAM_SEEK_SET, nullptr))) return out;
  out.resize(static_cast<size_t>(stat.cbSize.QuadPart));
  ULONG read{};
  if (FAILED(stream->Read(out.data(), static_cast<ULONG>(out.size()), &read)) || read != out.size()) out.clear();
  return out;
}

// A bitmap of the clipboard as a PNG file's bytes: what a screenshot is there as.
static std::vector<uint8_t> PngFromBitmap(HBITMAP bitmap) {
  com_ptr<IWICImagingFactory> factory;
  com_ptr<IWICBitmap> source;
  if (!bitmap || FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory)))) return {};
  if (FAILED(factory->CreateBitmapFromHBITMAP(bitmap, nullptr, WICBitmapIgnoreAlpha, source.put()))) return {};
  return EncodePng(factory.get(), source.get());
}

// A memory block the clipboard can take, holding these bytes.
static HGLOBAL GlobalCopy(void const* bytes, size_t size) {
  HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, size);
  if (!memory) return nullptr;
  void* target = GlobalLock(memory);
  if (!target) {
    GlobalFree(memory);
    return nullptr;
  }
  memcpy(target, bytes, size);
  GlobalUnlock(memory);
  return memory;
}

// An image file of any kind WIC reads (the first picture of an animation) in the two forms other apps paste: a real
// PNG, and a 32-bit bitmap for those that know no PNG. False when it cannot be decoded; on true the caller owns both.
static bool ClipboardPicture(std::vector<uint8_t> const& bytes, HGLOBAL& png, HGLOBAL& dib) {
  if (bytes.empty() || bytes.size() > 0x7FFFFFFF) return false;
  com_ptr<IStream> stream;
  stream.attach(SHCreateMemStream(bytes.data(), static_cast<UINT>(bytes.size())));
  com_ptr<IWICImagingFactory> factory;
  com_ptr<IWICBitmapDecoder> decoder;
  com_ptr<IWICBitmapFrameDecode> frame;
  com_ptr<IWICFormatConverter> converter;
  if (!stream || FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory)))) return false;
  if (FAILED(factory->CreateDecoderFromStream(stream.get(), nullptr, WICDecodeMetadataCacheOnDemand, decoder.put()))) return false;
  if (FAILED(decoder->GetFrame(0, frame.put())) || FAILED(factory->CreateFormatConverter(converter.put()))) return false;
  if (FAILED(converter->Initialize(frame.get(), GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, nullptr, 0.0, WICBitmapPaletteTypeCustom))) return false;
  UINT width{}, height{};
  if (FAILED(converter->GetSize(&width, &height)) || !width || !height) return false;
  uint64_t stride = static_cast<uint64_t>(width) * 4;
  if (stride > 0x7FFFFFFF || height > 0x7FFFFFFF / stride) return false;
  size_t size = static_cast<size_t>(stride * height);
  std::vector<uint8_t> pixels(size);
  if (FAILED(converter->CopyPixels(nullptr, static_cast<UINT>(stride), static_cast<UINT>(size), pixels.data()))) return false;

  // A file that already is a PNG goes over as it is.
  std::vector<uint8_t> encoded;
  size_t length = PngLength(bytes.data(), bytes.size());
  if (!length) {
    encoded = EncodePng(factory.get(), converter.get());
    if (encoded.empty()) return false;
  }

  // CF_DIBV5: its header, then the rows from the bottom one up.
  BITMAPV5HEADER header{};
  header.bV5Size = sizeof(header);
  header.bV5Width = static_cast<LONG>(width);
  header.bV5Height = static_cast<LONG>(height);
  header.bV5Planes = 1;
  header.bV5BitCount = 32;
  header.bV5Compression = BI_RGB;
  header.bV5SizeImage = static_cast<DWORD>(size);
  header.bV5RedMask = 0x00FF0000;
  header.bV5GreenMask = 0x0000FF00;
  header.bV5BlueMask = 0x000000FF;
  header.bV5AlphaMask = 0xFF000000;
  header.bV5CSType = LCS_sRGB;
  header.bV5Intent = LCS_GM_IMAGES;
  std::vector<uint8_t> packed(sizeof(header) + size);
  memcpy(packed.data(), &header, sizeof(header));
  size_t row = static_cast<size_t>(stride);
  for (UINT line = 0; line < height; ++line) {
    memcpy(packed.data() + sizeof(header) + static_cast<size_t>(height - 1 - line) * row, pixels.data() + static_cast<size_t>(line) * row, row);
  }

  png = length ? GlobalCopy(bytes.data(), length) : GlobalCopy(encoded.data(), encoded.size());
  dib = GlobalCopy(packed.data(), packed.size());
  if (png && dib) return true;
  if (png) GlobalFree(png);
  if (dib) GlobalFree(dib);
  png = dib = nullptr;
  return false;
}

// The images on the clipboard, each as the message box attaches one: a picture as a PNG in a data URL, and an image
// file copied in File Explorer by its path.
static JSValueArray ClipboardImages() {
  JSValueArray images;
  if (!OpenClipboard(mainWindow)) return images;
  std::vector<uint8_t> png;
  UINT pngFormat = RegisterClipboardFormatW(L"PNG");
  if (HANDLE data = IsClipboardFormatAvailable(pngFormat) ? GetClipboardData(pngFormat) : nullptr) {
    if (auto const* bytes = static_cast<uint8_t const*>(GlobalLock(data))) {
      png.assign(bytes, bytes + PngLength(bytes, GlobalSize(data)));
      GlobalUnlock(data);
    }
  }
  if (png.empty() && IsClipboardFormatAvailable(CF_BITMAP)) png = PngFromBitmap(static_cast<HBITMAP>(GetClipboardData(CF_BITMAP)));
  if (!png.empty()) {
    images.push_back(JSValueObject{{"uri", "data:image/png;base64," + EncodeBase64(png)}, {"mediaType", "image/png"}});
  } else if (auto drop = static_cast<HDROP>(IsClipboardFormatAvailable(CF_HDROP) ? GetClipboardData(CF_HDROP) : nullptr)) {
    UINT count = DragQueryFileW(drop, 0xFFFFFFFF, nullptr, 0);
    for (UINT index = 0; index < count; ++index) {
      std::wstring path(DragQueryFileW(drop, index, nullptr, 0), L'\0');
      DragQueryFileW(drop, index, path.data(), static_cast<UINT>(path.size() + 1));
      auto extension = std::filesystem::path(path).extension().wstring();
      std::transform(extension.begin(), extension.end(), extension.begin(), [](wchar_t c) { return static_cast<wchar_t>(towlower(c)); });
      if (extension == L".png" || extension == L".jpg" || extension == L".jpeg" || extension == L".gif" || extension == L".webp") {
        images.push_back(JSValueObject{{"uri", to_string(path)}});
      }
    }
  }
  CloseClipboard();
  return images;
}

// Ctrl+V or Shift+Insert in a text field with a picture on the clipboard and no text: the field would paste nothing,
// so the picture goes to the interface, which attaches it to the message being written.
bool HandlePaste(MSG const& message) {
  if (message.message != WM_KEYDOWN) return false;
  bool control = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
  bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
  bool paste = (message.wParam == 'V' && control && !shift) || (message.wParam == VK_INSERT && shift && !control);
  if (!paste || (GetKeyState(VK_MENU) & 0x8000)) return false;
  if (GetAncestor(message.hwnd, GA_ROOT) != mainWindow || GetForegroundWindow() != mainWindow || !windowContext.Handle()) return false;
  if (IsClipboardFormatAvailable(CF_UNICODETEXT) || IsClipboardFormatAvailable(CF_TEXT)) return false;
  if (!IsClipboardFormatAvailable(RegisterClipboardFormatW(L"PNG")) && !IsClipboardFormatAvailable(CF_BITMAP) && !IsClipboardFormatAvailable(CF_HDROP)) return false;
  auto root = XamlUIService::GetXamlRoot(windowContext.Properties().Handle());
  if (!root || !TextFocused(root)) return false;
  // A key held down pastes once.
  if (message.lParam & (1LL << 30)) return true;
  auto images = ClipboardImages();
  if (images.empty()) return false;
  windowContext.EmitJSEvent(L"RCTDeviceEventEmitter", L"UmbraticPaste", JSValueObject{{"images", std::move(images)}});
  return true;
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
    case VK_OEM_5: key = "\\"; break;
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
  bool editing = TextFocused(root);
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

JSValue UmbraticRandomModule::Bytes(double count) noexcept {
  if (!(count >= 1 && count <= 4096)) return nullptr;
  std::vector<uint8_t> bytes(static_cast<size_t>(count));
  if (BCryptGenRandom(nullptr, bytes.data(), static_cast<ULONG>(bytes.size()), BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0) return nullptr;
  std::string text = EncodeBase64(bytes);
  while (!text.empty() && text.back() == '=') text.pop_back();
  std::replace(text.begin(), text.end(), '+', '-');
  std::replace(text.begin(), text.end(), '/', '_');
  return JSValue{std::move(text)};
}

void PackageProvider::CreatePackage(IReactPackageBuilder const& builder) noexcept {
  AddAttributedModules(builder);
  AddPageView(builder);
}
}
