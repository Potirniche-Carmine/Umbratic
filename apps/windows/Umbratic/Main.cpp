#include "pch.h"
#include "UmbraticModule.h"
#include "Selection.h"
#include "UmbraticVersion.h"
#include "AutolinkedNativeModules.g.h"
#include <cmath>
#include <string>
#include <thread>
#include <future>
#include <fstream>
#include <atomic>
#include <functional>
#include <dwmapi.h>
#include <bcrypt.h>
#include <winrt/Windows.UI.Xaml.Interop.h>
#include <winrt/Windows.UI.Xaml.Markup.h>
#include <winrt/Windows.UI.Xaml.Media.h>
#include <winrt/Microsoft.UI.Xaml.XamlTypeInfo.h>

using namespace winrt;
using namespace Windows::UI::Xaml;
using namespace Windows::UI::Xaml::Hosting;
using namespace Microsoft::ReactNative;

#pragma comment(lib, "bcrypt.lib")

// XAML Islands need the WinUI metadata provider for default control templates.
struct DesktopApplication : ApplicationT<DesktopApplication, Markup::IXamlMetadataProvider> {
  winrt::Microsoft::UI::Xaml::XamlTypeInfo::XamlControlsXamlMetaDataProvider provider;
  Markup::IXamlType GetXamlType(hstring const& name) { return provider.GetXamlType(name); }
  Markup::IXamlType GetXamlType(Windows::UI::Xaml::Interop::TypeName const& type) { return provider.GetXamlType(type); }
  com_array<Markup::XmlnsDefinition> GetXmlnsDefinitions() { return provider.GetXmlnsDefinitions(); }
};

static DesktopWindowXamlSource island{nullptr};
static HWND islandWindow{};
static WNDPROC islandPrevProc{};
static HCURSOR customCursor{};
static HWND resizeWindow{};
static Controls::Grid islandSurface{nullptr};
static FrameworkElement appearanceRoot{nullptr};
static Media::SolidColorBrush selectionBrush{nullptr};
static hstring appearance{L"system"};
static COLORREF surfaceColor = RGB(28, 28, 30);
static bool windowCloaked = false;
static constexpr UINT_PTR REVEAL_TIMER_ID = 1;
static constexpr DWORD UMBRATIC_DWMWA_CLOAK = 13;
static constexpr DWORD UMBRATIC_DWMWA_CAPTION_COLOR = 35;
// Closing the window hides it to the notification area; only Quit (and an update) ends Umbratic.
static bool quitting = false;
// Without an engine there is no team to keep working: closing the window then quits, so opening Umbratic again
// starts the engine again instead of bringing back a window that can only say it did not start.
static std::atomic<bool> engineStarted{false};
static HICON trayIcon{};
static UINT taskbarCreated{};
static constexpr UINT TRAY_MESSAGE = WM_APP + 1;
// Sent by a second launch of Umbratic to the one already running.
static constexpr UINT SHOW_MESSAGE = WM_APP + 2;
// Posted by the thread that watches the engine when its process ends (wParam: its process id), and by a start
// again once it is done (wParam: 1 when the engine answered).
static constexpr UINT ENGINE_ENDED_MESSAGE = WM_APP + 3;
static constexpr UINT ENGINE_RESTARTED_MESSAGE = WM_APP + 4;
static constexpr UINT_PTR RESTART_TIMER_ID = 2;
static constexpr UINT TRAY_OPEN = 1;
static constexpr UINT TRAY_QUIT = 2;

// Engine child process handles. Holding engineInWrite open keeps `umbratic-engine.exe --owned` alive;
// closing it (or crashing) ends the engine cleanly without leaving orphans.
static std::mutex engineMutex;
static HANDLE engineProcess{};
static HANDLE engineInWrite{};
// The key every engine of this launch answers on, chosen here so an engine started again after a crash keeps it, and
// its port: with both, the interface's own reconnect finds the new engine.
static std::string engineKey;
static std::atomic<unsigned> enginePort{0};
// Set by a quit or an update: the engine ends because it was asked to, and is not started again.
static std::atomic<bool> engineStopping{false};
// An engine that stops unexpectedly is started again after 1, 2, 4 … (at most 30) seconds; after this many stops within
// ENGINE_STOP_WINDOW it is left stopped and the interface says so, with Try again. Only the window's thread uses these.
static constexpr size_t ENGINE_RESTARTS = 5;
static constexpr auto ENGINE_STOP_WINDOW = std::chrono::minutes(3);
static std::vector<std::chrono::steady_clock::time_point> engineStops;

struct EngineConnection {
  std::string url;
  std::string key;
  std::string theme{"system"};
  // Why there is no engine, when there is none: also written to <data>\logs\engine-start.log.
  std::wstring error;
};

// How long the engine has to print its address. A normal start takes well under a second; only one-time work
// (replacing an earlier version's data and its worktrees) takes longer, and stopping it part way helps nobody.
static constexpr int ENGINE_TIMEOUT_SECONDS = 30;

// What the engine wrote to its standard error, up to 8 KiB, read for as long as the engine runs.
struct EngineErrors {
  std::mutex mutex;
  std::string text;
  std::promise<void> closed;
};

static std::wstring SystemMessage(DWORD code) {
  wchar_t* raw{};
  DWORD length = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
    nullptr, code, 0, reinterpret_cast<wchar_t*>(&raw), 0, nullptr);
  std::wstring text = length && raw ? std::wstring(raw, length) : std::wstring{};
  if (raw) LocalFree(raw);
  while (!text.empty() && (text.back() == L'\r' || text.back() == L'\n' || text.back() == L' ' || text.back() == L'.')) text.pop_back();
  wchar_t number[32]{};
  swprintf_s(number, L"error %lu", code);
  return text.empty() ? std::wstring(number) : text + L" (" + number + L")";
}

static std::wstring ExitMeaning(DWORD code) {
  switch (code) {
    case 0xC0000135: return L": a DLL it needs is missing (STATUS_DLL_NOT_FOUND, for example VCRUNTIME140.dll)";
    case 0xC000007B: return L": it or a DLL it loads is for another kind of processor (STATUS_INVALID_IMAGE_FORMAT)";
    case 0xC0000142: return L": a DLL it needs could not initialize (STATUS_DLL_INIT_FAILED)";
    case 0xC0000005: return L": it crashed (access violation)";
    case 0xC0000409: return L": it stopped itself after a fatal error (fail-fast)";
    case 101: return L": it panicked";
    default: return L"";
  }
}

// Keeps the reason the engine did not start where the person (or whoever helps them) can find it, and removes it
// again once the engine starts, so a working Umbratic leaves no such file behind.
static void RecordEngineStart(std::filesystem::path const& logs, std::wstring const& error) {
  if (logs.empty()) return;
  std::error_code ignored;
  auto file = logs / L"engine-start.log";
  if (error.empty()) {
    std::filesystem::remove(file, ignored);
    return;
  }
  std::filesystem::create_directories(logs, ignored);
  std::ofstream out(file, std::ios::binary | std::ios::trunc);
  if (!out) return;
  SYSTEMTIME now{};
  GetLocalTime(&now);
  char stamp[64]{};
  sprintf_s(stamp, "%04u-%02u-%02u %02u:%02u:%02u ", now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond);
  out << stamp << "Umbratic " << UMBRATIC_VERSION << ": the engine did not start.\r\n" << to_string(error) << "\r\n";
}

static std::filesystem::path EngineBinaryPath() {
  DWORD size = GetEnvironmentVariableW(L"UMBRATIC_ENGINE", nullptr, 0);
  if (size > 0) {
    std::wstring override(size, L'\0');
    override.resize(GetEnvironmentVariableW(L"UMBRATIC_ENGINE", override.data(), size));
    std::filesystem::path path(override);
    if (std::filesystem::is_regular_file(path)) return path;
  }
  std::wstring executable(32768, L'\0');
  executable.resize(GetModuleFileNameW(nullptr, executable.data(), static_cast<DWORD>(executable.size())));
  // Where the engine should be, whether or not it is there: StartEngine says which file is missing.
  return std::filesystem::path(executable).parent_path() / L"umbratic-engine.exe";
}

static std::string NewEngineKey() {
  unsigned char bytes[32]{};
  if (BCryptGenRandom(nullptr, bytes, sizeof(bytes), BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0) return {};
  static constexpr char digits[] = "0123456789abcdef";
  std::string key;
  for (auto byte : bytes) { key.push_back(digits[byte >> 4]); key.push_back(digits[byte & 15]); }
  return key;
}

// This process's environment with UMBRATIC_ENGINE_KEY added: the key goes to the engine there, which only this user
// can read, and not on its command line, which everyone can.
static std::wstring EngineEnvironment() {
  std::wstring block;
  if (auto strings = GetEnvironmentStringsW()) {
    for (auto entry = strings; *entry; entry += wcslen(entry) + 1) {
      if (_wcsnicmp(entry, L"UMBRATIC_ENGINE_KEY=", 20) == 0) continue;
      block.append(entry);
      block.push_back(L'\0');
    }
    FreeEnvironmentStringsW(strings);
  }
  if (!engineKey.empty()) {
    block.append(L"UMBRATIC_ENGINE_KEY=");
    block.append(to_hstring(engineKey).c_str());
    block.push_back(L'\0');
  }
  block.push_back(L'\0');
  return block;
}

// Starts the engine on `port` (0: any free port). On success it becomes the engine this app holds, watched by a thread
// that tells the window when its process ends.
static EngineConnection StartEngine(unsigned port) {
  // Keep the engine on the same data directory Setup or install.ps1 wrote to umbratic-root.txt.
  std::filesystem::path logs;
  try {
    auto dataDir = umbratic::windows::DataDirectory();
    if (!dataDir.empty()) {
      if (GetEnvironmentVariableW(L"UMBRATIC_HOME", nullptr, 0) == 0) SetEnvironmentVariableW(L"UMBRATIC_HOME", to_hstring(dataDir).c_str());
      logs = std::filesystem::path(to_hstring(dataDir).c_str()) / L"logs";
    }
  } catch (...) {}
  auto failed = [&logs](std::wstring error) {
    RecordEngineStart(logs, error);
    EngineConnection none;
    none.error = std::move(error);
    return none;
  };

  auto path = EngineBinaryPath();
  std::error_code missing;
  if (!std::filesystem::is_regular_file(path, missing)) return failed(L"There is no engine at " + path.wstring() + L". Reinstall Umbratic.");

  SECURITY_ATTRIBUTES inheritable{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
  HANDLE inRead{}, inWrite{}, outRead{}, outWrite{}, errRead{}, errWrite{};
  if (!CreatePipe(&inRead, &inWrite, &inheritable, 0)) return failed(L"Could not make the engine's input: " + SystemMessage(GetLastError()));
  if (!CreatePipe(&outRead, &outWrite, &inheritable, 0)) {
    auto error = GetLastError();
    CloseHandle(inRead); CloseHandle(inWrite);
    return failed(L"Could not make the engine's output: " + SystemMessage(error));
  }
  SetHandleInformation(inWrite, HANDLE_FLAG_INHERIT, 0);
  SetHandleInformation(outRead, HANDLE_FLAG_INHERIT, 0);
  // The engine says why it stopped on its standard error; that is read, and kept for when it does not start.
  if (CreatePipe(&errRead, &errWrite, &inheritable, 0)) {
    SetHandleInformation(errRead, HANDLE_FLAG_INHERIT, 0);
  } else {
    errRead = nullptr;
    errWrite = CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, &inheritable, OPEN_EXISTING, 0, nullptr);
    if (errWrite == INVALID_HANDLE_VALUE) errWrite = nullptr;
  }

  std::wstring command = L"\"" + path.wstring() + L"\" --owned --port " + std::to_wstring(port);
  auto environment = EngineEnvironment();
  STARTUPINFOW startup{};
  startup.cb = sizeof(startup);
  startup.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
  startup.wShowWindow = SW_HIDE;
  startup.hStdInput = inRead;
  startup.hStdOutput = outWrite;
  startup.hStdError = errWrite ? errWrite : outWrite;
  PROCESS_INFORMATION info{};
  BOOL ok = CreateProcessW(path.c_str(), command.data(), nullptr, nullptr, TRUE, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, environment.data(), nullptr, &startup, &info);
  DWORD startError = ok ? 0 : GetLastError();
  CloseHandle(inRead);
  CloseHandle(outWrite);
  if (errWrite) CloseHandle(errWrite);
  if (!ok) {
    CloseHandle(inWrite);
    CloseHandle(outRead);
    if (errRead) CloseHandle(errRead);
    return failed(L"Windows could not start " + path.wstring() + L": " + SystemMessage(startError) + L".");
  }
  CloseHandle(info.hThread);

  // Drain the engine's standard error for as long as it runs, so it can never stall on a full pipe.
  auto errors = std::make_shared<EngineErrors>();
  auto errorsClosed = errors->closed.get_future();
  if (errRead) {
    std::thread([errRead, errors]() {
      char chunk[1024];
      DWORD count{};
      while (ReadFile(errRead, chunk, sizeof(chunk), &count, nullptr) && count > 0) {
        std::lock_guard lock(errors->mutex);
        if (errors->text.size() < 8192) errors->text.append(chunk, (std::min)(static_cast<size_t>(count), 8192 - errors->text.size()));
      }
      CloseHandle(errRead);
      errors->closed.set_value();
    }).detach();
  } else {
    errors->closed.set_value();
  }

  // Read the engine's opening JSON line, waiting while it runs, up to ENGINE_TIMEOUT_SECONDS.
  std::string line;
  auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(ENGINE_TIMEOUT_SECONDS);
  bool foundNewline = false;
  while (std::chrono::steady_clock::now() < deadline && line.size() < 65536) {
    DWORD available{};
    if (!PeekNamedPipe(outRead, nullptr, 0, nullptr, &available, nullptr)) break;
    if (available > 0) {
      char chunk[1024];
      DWORD count{};
      if (!ReadFile(outRead, chunk, std::min<DWORD>(available, sizeof(chunk)), &count, nullptr) || count == 0) break;
      line.append(chunk, count);
      auto nl = line.find('\n');
      if (nl != std::string::npos) {
        line.resize(nl);
        if (!line.empty() && line.back() == '\r') line.pop_back();
        foundNewline = true;
        break;
      }
    } else if (WaitForSingleObject(info.hProcess, 0) != WAIT_TIMEOUT) {
      break;
    } else {
      std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
  }

  auto jsonStringField = [](std::string const& text, std::string const& field) -> std::string {
    std::string needle = "\"" + field + "\"";
    auto pos = text.find(needle);
    if (pos == std::string::npos) return {};
    pos = text.find(':', pos + needle.size());
    if (pos == std::string::npos) return {};
    pos = text.find('"', pos + 1);
    if (pos == std::string::npos) return {};
    std::string value;
    for (++pos; pos < text.size(); ++pos) {
      char ch = text[pos];
      if (ch == '\\' && pos + 1 < text.size()) {
        value.push_back(text[++pos]);
      } else if (ch == '"') {
        return value;
      } else {
        value.push_back(ch);
      }
    }
    return {};
  };

  EngineConnection connection;
  if (foundNewline) {
    auto url = jsonStringField(line, "url");
    auto key = jsonStringField(line, "key");
    auto theme = jsonStringField(line, "theme");
    if (theme != "light" && theme != "dark") theme = "system";
    if (!url.empty() && !key.empty()) connection = {std::move(url), std::move(key), std::move(theme)};
  }

  if (connection.url.empty()) {
    // Its output can close a moment before the process is seen to end; wait that moment unless time ran out.
    bool timedOut = std::chrono::steady_clock::now() >= deadline;
    DWORD exitCode = STILL_ACTIVE;
    bool exited = WaitForSingleObject(info.hProcess, timedOut ? 0 : 1000) == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &exitCode);
    CloseHandle(inWrite);
    CloseHandle(outRead);
    TerminateProcess(info.hProcess, 1);
    WaitForSingleObject(info.hProcess, 2000);
    CloseHandle(info.hProcess);
    // The engine is gone, so its standard error ends; give the reader a moment to take the last of it.
    (void)errorsClosed.wait_for(std::chrono::seconds(2));
    std::string said;
    {
      std::lock_guard lock(errors->mutex);
      said = errors->text;
    }
    while (!said.empty() && (said.back() == '\r' || said.back() == '\n' || said.back() == ' ')) said.pop_back();
    std::wstring error;
    if (exited) {
      wchar_t code[32]{};
      swprintf_s(code, exitCode > 0xFFFF ? L"0x%08lX" : L"%lu", exitCode);
      error = L"The engine stopped with exit code " + std::wstring(code) + ExitMeaning(exitCode) + L".";
    } else if (foundNewline) {
      error = L"The engine's first line was not its address.";
    } else {
      error = L"The engine gave no address within " + std::to_wstring(ENGINE_TIMEOUT_SECONDS) + L" seconds.";
    }
    if (!said.empty()) error += L"\r\nThe engine said: " + std::wstring(to_hstring(said));
    error += L"\r\nEngine: " + path.wstring();
    return failed(std::move(error));
  }
  RecordEngineStart(logs, {});
  auto colon = connection.url.rfind(':');
  if (colon != std::string::npos) enginePort = static_cast<unsigned>(std::strtoul(connection.url.c_str() + colon + 1, nullptr, 10));

  // An engine before this one, if any, goes: its input closes.
  HANDLE oldProcess{}, oldInWrite{};
  {
    std::lock_guard lock(engineMutex);
    oldProcess = engineProcess;
    oldInWrite = engineInWrite;
    engineProcess = info.hProcess;
    engineInWrite = inWrite;
  }
  if (oldInWrite) CloseHandle(oldInWrite);
  if (oldProcess) CloseHandle(oldProcess);
  HANDLE watched{};
  if (DuplicateHandle(GetCurrentProcess(), info.hProcess, GetCurrentProcess(), &watched, SYNCHRONIZE, FALSE, 0)) {
    DWORD id = GetProcessId(info.hProcess);
    std::thread([watched, id]() {
      WaitForSingleObject(watched, INFINITE);
      CloseHandle(watched);
      if (!engineStopping && umbratic::windows::mainWindow) PostMessageW(umbratic::windows::mainWindow, ENGINE_ENDED_MESSAGE, id, 0);
    }).detach();
  }
  // Drain any further stdout in the background so the pipe can never stall the engine.
  std::thread([outRead]() {
    char discard[1024];
    DWORD count{};
    while (ReadFile(outRead, discard, sizeof(discard), &count, nullptr) && count > 0) {}
    CloseHandle(outRead);
  }).detach();
  return connection;
}

static void SignalEngineShutdown() {
  engineStopping = true;
  HANDLE inWrite{};
  {
    std::lock_guard lock(engineMutex);
    inWrite = engineInWrite;
    engineInWrite = nullptr;
  }
  if (inWrite) CloseHandle(inWrite);
}

void umbratic::windows::StopEngine() {
  engineStopping = true;
  HANDLE process{}, inWrite{};
  {
    std::lock_guard lock(engineMutex);
    process = engineProcess;
    inWrite = engineInWrite;
    engineProcess = nullptr;
    engineInWrite = nullptr;
  }
  if (inWrite) CloseHandle(inWrite);
  if (process) {
    if (WaitForSingleObject(process, 5000) == WAIT_TIMEOUT) TerminateProcess(process, 0);
    CloseHandle(process);
  }
}

// Counts a stop, then starts the engine again after a wait that doubles with each recent stop, or, after too many,
// leaves it stopped and tells the interface. On the window's thread.
static void EngineFailed(HWND window) {
  auto now = std::chrono::steady_clock::now();
  engineStops.erase(std::remove_if(engineStops.begin(), engineStops.end(), [now](auto stop) { return now - stop >= ENGINE_STOP_WINDOW; }), engineStops.end());
  engineStops.push_back(now);
  if (engineStops.size() >= ENGINE_RESTARTS) {
    engineStarted = false;
    umbratic::windows::NotifyEngineStopped();
    return;
  }
  UINT wait = (std::min)(30000u, 1000u << (engineStops.size() - 1));
  SetTimer(window, RESTART_TIMER_ID, wait, nullptr);
}

// The interface's Try again, once the engine was left stopped or did not start: on any free port, so a port taken
// meanwhile does not stand in the way; the interface connects to the address it is given. On the window's thread.
void umbratic::windows::RestartEngine(std::function<void(std::string url, std::string key, std::string theme)> done) {
  if (quitting || engineStopping) {
    done({}, {}, {});
    return;
  }
  if (mainWindow) KillTimer(mainWindow, RESTART_TIMER_ID);
  engineStops.clear();
  std::thread([done = std::move(done)]() {
    auto engine = StartEngine(0);
    if (!engine.url.empty()) engineStarted = true;
    done(engine.url, engine.key, engine.theme);
  }).detach();
}

static bool SystemDark() {
  DWORD light = 1, size = sizeof(light);
  RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize", L"AppsUseLightTheme", RRF_RT_REG_DWORD, nullptr, &light, &size);
  return light == 0;
}

static void ApplySurface(bool dark) {
  surfaceColor = dark ? RGB(28, 28, 30) : RGB(255, 255, 255);
  if (selectionBrush) {
    // Faded light blue highlight (opaque enough in light mode so UWP's white selected glyphs remain crisp).
    selectionBrush.Color(dark ? Windows::UI::Color{0x70, 0x62, 0xA8, 0xEE} : Windows::UI::Color{0xD0, 0x5B, 0x9F, 0xE3});
  }
  if (islandSurface) {
    islandSurface.Background(Media::SolidColorBrush{Windows::UI::Color{255, GetRValue(surfaceColor), GetGValue(surfaceColor), GetBValue(surfaceColor)}});
  }
  if (umbratic::windows::mainWindow) {
    DwmSetWindowAttribute(umbratic::windows::mainWindow, DWMWA_BORDER_COLOR, &surfaceColor, sizeof(surfaceColor));
    DwmSetWindowAttribute(umbratic::windows::mainWindow, UMBRATIC_DWMWA_CAPTION_COLOR, &surfaceColor, sizeof(surfaceColor));
    InvalidateRect(umbratic::windows::mainWindow, nullptr, FALSE);
  }
}

void umbratic::windows::RevealWindow() {
  if (!windowCloaked || !mainWindow) return;
  windowCloaked = false;
  KillTimer(mainWindow, REVEAL_TIMER_ID);
  BOOL cloak = FALSE;
  DwmSetWindowAttribute(mainWindow, UMBRATIC_DWMWA_CLOAK, &cloak, sizeof(cloak));
  RedrawWindow(mainWindow, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
}

void umbratic::windows::ApplyAppearance(hstring const& theme) {
  appearance = theme;
  bool dark = theme == L"dark" || (theme == L"system" && SystemDark());
  if (appearanceRoot) {
    appearanceRoot.RequestedTheme(theme == L"dark" ? ElementTheme::Dark : theme == L"light" ? ElementTheme::Light : ElementTheme::Default);
  }
  BOOL darkFlag = dark ? TRUE : FALSE;
  if (mainWindow) DwmSetWindowAttribute(mainWindow, DWMWA_USE_IMMERSIVE_DARK_MODE, &darkFlag, sizeof(darkFlag));
  ApplySurface(dark);
}

static int ResizeBand(HWND window) {
  if (IsZoomed(window) || !(GetWindowLongPtrW(window, GWL_STYLE) & WS_THICKFRAME)) return 0;
  return MulDiv(4, GetDpiForWindow(window), 96);
}

static void PaintSurface(HWND window) {
  PAINTSTRUCT paint{};
  auto context = BeginPaint(window, &paint);
  auto brush = CreateSolidBrush(surfaceColor);
  FillRect(context, &paint.rcPaint, brush);
  DeleteObject(brush);
  EndPaint(window, &paint);
}

static LRESULT CALLBACK ResizeProcedure(HWND window, UINT message, WPARAM wParam, LPARAM lParam) {
  switch (message) {
    case WM_NCHITTEST:
    case WM_NCLBUTTONDOWN:
    case WM_NCLBUTTONDBLCLK:
      return SendMessageW(GetParent(window), message, wParam, lParam);
  }
  return DefWindowProcW(window, message, wParam, lParam);
}

static HWND dragWindow{};
static double dragRegion[4]{};

static LRESULT CALLBACK DragProcedure(HWND window, UINT message, WPARAM wParam, LPARAM lParam) {
  switch (message) {
    case WM_NCHITTEST: return HTCAPTION;
    case WM_NCLBUTTONDOWN:
    case WM_NCLBUTTONDBLCLK: {
      static DWORD lastPress{};
      static POINT lastPoint{};
      auto parent = GetParent(window);
      POINT point{static_cast<short>(LOWORD(lParam)), static_cast<short>(HIWORD(lParam))};
      auto now = GetMessageTime();
      bool second = message == WM_NCLBUTTONDBLCLK ||
        (lastPress && static_cast<DWORD>(now) - lastPress <= GetDoubleClickTime() &&
          std::abs(point.x - lastPoint.x) <= GetSystemMetrics(SM_CXDOUBLECLK) &&
          std::abs(point.y - lastPoint.y) <= GetSystemMetrics(SM_CYDOUBLECLK));
      lastPress = second ? 0 : static_cast<DWORD>(now);
      lastPoint = point;
      if (second) return SendMessageW(parent, WM_SYSCOMMAND, IsZoomed(parent) ? SC_RESTORE : SC_MAXIMIZE, 0);
      return SendMessageW(parent, WM_NCLBUTTONDOWN, HTCAPTION, lParam);
    }
    case WM_NCRBUTTONDOWN:
    case WM_NCRBUTTONUP:
      return SendMessageW(GetParent(window), message, HTCAPTION, lParam);
  }
  return DefWindowProcW(window, message, wParam, lParam);
}

static void LayoutDragRegion(HWND window) {
  if (!dragWindow) return;
  auto scale = GetDpiForWindow(window) / 96.0;
  auto band = ResizeBand(window);
  auto left = static_cast<int>(std::lround(dragRegion[0] * scale));
  auto top = static_cast<int>(std::lround(dragRegion[1] * scale));
  auto bottom = static_cast<int>(std::lround((dragRegion[1] + dragRegion[3]) * scale));
  if (top < band) top = band;
  auto width = static_cast<int>(std::lround(dragRegion[2] * scale));
  auto height = bottom - top;
  if (width <= 0 || height <= 0) { ShowWindow(dragWindow, SW_HIDE); return; }
  SetWindowPos(dragWindow, resizeWindow ? resizeWindow : HWND_TOP, left, top, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
}

void umbratic::windows::SetDragRegion(double x, double y, double width, double height) {
  dragRegion[0] = x; dragRegion[1] = y; dragRegion[2] = width; dragRegion[3] = height;
  if (mainWindow) LayoutDragRegion(mainWindow);
}

static LRESULT CALLBACK IslandProcedure(HWND window, UINT message, WPARAM wParam, LPARAM lParam) {
  if (message == WM_SETCURSOR && customCursor && LOWORD(lParam) == HTCLIENT) {
    ::SetCursor(customCursor);
    return TRUE;
  }
  return islandPrevProc ? CallWindowProcW(islandPrevProc, window, message, wParam, lParam) : DefWindowProcW(window, message, wParam, lParam);
}

void umbratic::windows::SetCursorKind(std::string const& kind) {
  using Windows::UI::Core::CoreCursor;
  using Windows::UI::Core::CoreCursorType;
  CoreCursorType coreType = CoreCursorType::Arrow;
  if (kind == "col-resize" || kind == "ew-resize") {
    customCursor = LoadCursor(nullptr, IDC_SIZEWE);
    coreType = CoreCursorType::SizeWestEast;
  } else if (kind == "pointer") {
    customCursor = LoadCursor(nullptr, IDC_HAND);
    coreType = CoreCursorType::Hand;
  } else {
    customCursor = nullptr;
  }
  try {
    if (auto coreWindow = Windows::UI::Core::CoreWindow::GetForCurrentThread()) {
      coreWindow.PointerCursor(CoreCursor{coreType, 0});
    }
  } catch (...) {}
  if (customCursor) {
    ::SetCursor(customCursor);
    return;
  }
  POINT pt{};
  if (GetCursorPos(&pt)) {
    HWND target = WindowFromPoint(pt);
    if (target && mainWindow && GetAncestor(target, GA_ROOT) == mainWindow) {
      SendMessageW(target, WM_SETCURSOR, reinterpret_cast<WPARAM>(target), MAKELPARAM(HTCLIENT, WM_MOUSEMOVE));
      return;
    }
  }
  ::SetCursor(LoadCursor(nullptr, IDC_ARROW));
}

static void LayoutIsland(HWND window) {
  // Never collapse the XAML Island HWND to 0x0 while minimized: tearing down its swapchain causes a multi-frame
  // black/white flash and full React/XAML re-layout stall when restoring during an active turn.
  if (!islandWindow || IsIconic(window)) return;
  RECT client{};
  GetClientRect(window, &client);
  if (client.right <= 0 || client.bottom <= 0) return;
  auto band = ResizeBand(window);
  SetWindowPos(islandWindow, nullptr, 0, 0, client.right, client.bottom, SWP_NOZORDER);
  if (resizeWindow) {
    auto visibility = band > 0 ? SWP_SHOWWINDOW : SWP_HIDEWINDOW;
    SetWindowPos(resizeWindow, HWND_TOP, 0, 0, client.right, band, SWP_NOACTIVATE | visibility);
  }
  LayoutDragRegion(window);
}

static std::filesystem::path PlacementFile() {
  return std::filesystem::path(to_hstring(umbratic::windows::DataDirectory()).c_str()) / L"window-placement.bin";
}

// The notification area icon. Added again when Explorer restarts.
static void AddTrayIcon(HWND window) {
  if (!trayIcon) {
    trayIcon = static_cast<HICON>(LoadImageW(GetModuleHandleW(nullptr), MAKEINTRESOURCEW(1), IMAGE_ICON,
      GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR));
  }
  NOTIFYICONDATAW data{sizeof(data)};
  data.hWnd = window;
  data.uID = 1;
  data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
  data.uCallbackMessage = TRAY_MESSAGE;
  data.hIcon = trayIcon;
  wcscpy_s(data.szTip, L"Umbratic");
  Shell_NotifyIconW(NIM_ADD, &data);
  data.uVersion = NOTIFYICON_VERSION_4;
  Shell_NotifyIconW(NIM_SETVERSION, &data);
}

static void RemoveTrayIcon(HWND window) {
  NOTIFYICONDATAW data{sizeof(data)};
  data.hWnd = window;
  data.uID = 1;
  Shell_NotifyIconW(NIM_DELETE, &data);
}

static void ShowTrayMenu(HWND window, POINT point) {
  HMENU menu = CreatePopupMenu();
  if (!menu) return;
  AppendMenuW(menu, MF_STRING, TRAY_OPEN, L"Open Umbratic");
  AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
  AppendMenuW(menu, MF_STRING, TRAY_QUIT, L"Quit");
  SetMenuDefaultItem(menu, TRAY_OPEN, FALSE);
  // The menu closes on a click elsewhere only while its window is in front, hidden or not.
  SetForegroundWindow(window);
  UINT chosen = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, point.x, point.y, window, nullptr);
  DestroyMenu(menu);
  PostMessageW(window, WM_NULL, 0, 0);
  if (chosen == TRAY_OPEN) umbratic::windows::OpenWindow();
  else if (chosen == TRAY_QUIT) umbratic::windows::Quit();
}

// Brings the window back from the notification area, the taskbar, or a notification.
void umbratic::windows::OpenWindow() {
  if (!mainWindow) return;
  if (IsIconic(mainWindow)) ShowWindow(mainWindow, SW_RESTORE);
  else if (!IsWindowVisible(mainWindow)) ShowWindow(mainWindow, SW_SHOW);
  SetForegroundWindow(mainWindow);
}

// Ends Umbratic: the window closes for good, and the engine stops after it.
bool umbratic::windows::Quit() {
  quitting = true;
  return mainWindow && PostMessageW(mainWindow, WM_CLOSE, 0, 0);
}

static void SavePlacement(HWND window) {
  WINDOWPLACEMENT placement{sizeof(placement)};
  if (!GetWindowPlacement(window, &placement)) return;
  try {
    std::ofstream file(PlacementFile(), std::ios::binary | std::ios::trunc);
    file.write(reinterpret_cast<char const*>(&placement), sizeof(placement));
  } catch (...) {}
}

// Puts the window where it was when it last closed and returns how to show it, or `show` when there is nothing to restore.
static int RestorePlacement(HWND window, int show) {
  WINDOWPLACEMENT placement{};
  try {
    std::ifstream file(PlacementFile(), std::ios::binary);
    if (!file.read(reinterpret_cast<char*>(&placement), sizeof(placement))) return show;
  } catch (...) { return show; }
  if (placement.length != sizeof(placement)) return show;
  // Skip a spot on a monitor that is no longer there.
  if (!MonitorFromRect(&placement.rcNormalPosition, MONITOR_DEFAULTTONULL)) return show;
  bool maximized = placement.showCmd == SW_SHOWMAXIMIZED || (placement.showCmd == SW_SHOWMINIMIZED && (placement.flags & WPF_RESTORETOMAXIMIZED));
  placement.showCmd = SW_HIDE;
  placement.flags = 0;
  if (!SetWindowPlacement(window, &placement)) return show;
  if (show == SW_SHOWMINIMIZED || show == SW_MINIMIZE || show == SW_SHOWMINNOACTIVE || show == SW_HIDE) return show;
  return maximized ? SW_SHOWMAXIMIZED : SW_SHOWNORMAL;
}

static LRESULT CALLBACK WindowProcedure(HWND window, UINT message, WPARAM wParam, LPARAM lParam) {
  if (taskbarCreated && message == taskbarCreated) {
    AddTrayIcon(window);
    return 0;
  }
  switch (message) {
    case TRAY_MESSAGE:
      // NOTIFYICON_VERSION_4: the event is in the low word of lParam, the pointer's screen position in wParam.
      switch (LOWORD(lParam)) {
        case NIN_SELECT:
        case NIN_KEYSELECT:
          umbratic::windows::OpenWindow();
          break;
        case WM_CONTEXTMENU:
          ShowTrayMenu(window, POINT{static_cast<short>(LOWORD(wParam)), static_cast<short>(HIWORD(wParam))});
          break;
      }
      return 0;
    case SHOW_MESSAGE:
      umbratic::windows::OpenWindow();
      return 0;
    case ENGINE_ENDED_MESSAGE: {
      // The engine that answered ended without being asked to: a crash, a panic, someone ending it.
      HANDLE process{}, inWrite{};
      {
        std::lock_guard lock(engineMutex);
        if (!engineProcess || GetProcessId(engineProcess) != static_cast<DWORD>(wParam)) return 0;
        process = engineProcess;
        inWrite = engineInWrite;
        engineProcess = nullptr;
        engineInWrite = nullptr;
      }
      CloseHandle(process);
      if (inWrite) CloseHandle(inWrite);
      if (!quitting && !engineStopping) EngineFailed(window);
      return 0;
    }
    case ENGINE_RESTARTED_MESSAGE:
      // One that answered is found by the interface's reconnect; one that did not counts as another stop.
      if (!wParam && !quitting && !engineStopping) EngineFailed(window);
      return 0;
    case WM_GETMINMAXINFO: {
      auto& info = *reinterpret_cast<MINMAXINFO*>(lParam);
      auto dpi = GetDpiForWindow(window);
      info.ptMinTrackSize.x = MulDiv(720, dpi, 96);
      info.ptMinTrackSize.y = MulDiv(480, dpi, 96);
      return 0;
    }
    case WM_SIZE:
      if (wParam == SIZE_MINIMIZED) return 0;
      LayoutIsland(window);
      umbratic::windows::NotifyWindowState(wParam == SIZE_MAXIMIZED);
      return 0;
    case WM_TIMER:
      if (wParam == REVEAL_TIMER_ID) {
        umbratic::windows::RevealWindow();
        return 0;
      }
      if (wParam == RESTART_TIMER_ID) {
        KillTimer(window, RESTART_TIMER_ID);
        if (quitting || engineStopping) return 0;
        std::thread([window]() {
          bool answered = !StartEngine(enginePort).url.empty();
          PostMessageW(window, ENGINE_RESTARTED_MESSAGE, answered ? 1 : 0, 0);
        }).detach();
        return 0;
      }
      break;
    case WM_NCCALCSIZE:
      if (wParam) {
        auto& params = *reinterpret_cast<NCCALCSIZE_PARAMS*>(lParam);
        auto top = params.rgrc[0].top;
        DefWindowProcW(window, message, wParam, lParam);
        auto dpi = GetDpiForWindow(window);
        bool framed = (GetWindowLongPtrW(window, GWL_STYLE) & WS_THICKFRAME) != 0;
        params.rgrc[0].top = top + (IsZoomed(window) && framed ? GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) : 0);
        return 0;
      }
      break;
    case WM_NCHITTEST: {
      auto hit = DefWindowProcW(window, message, wParam, lParam);
      if (hit != HTCLIENT) return hit;
      POINT point{static_cast<short>(LOWORD(lParam)), static_cast<short>(HIWORD(lParam))};
      ScreenToClient(window, &point);
      if (point.y >= ResizeBand(window)) return hit;
      RECT client{};
      GetClientRect(window, &client);
      auto corner = MulDiv(16, GetDpiForWindow(window), 96);
      return point.x < corner ? HTTOPLEFT : point.x >= client.right - corner ? HTTOPRIGHT : HTTOP;
    }
    case WM_SETFOCUS:
      if (island && island.Content()) {
        SetFocus(islandWindow);
        island.NavigateFocus(XamlSourceFocusNavigationRequest{XamlSourceFocusNavigationReason::Restore});
        return 0;
      }
      break;
    case WM_ACTIVATE:
      umbratic::windows::NotifyWindowActive(LOWORD(wParam) != WA_INACTIVE);
      break;
    case WM_CLOSE:
      if (IsWindowVisible(window)) SavePlacement(window);
      // The team keeps working with the window closed.
      if (!quitting && engineStarted) {
        ShowWindow(window, SW_HIDE);
        return 0;
      }
      umbratic::windows::NotifyWillTerminate();
      DestroyWindow(window);
      return 0;
    case WM_ENDSESSION:
      // Signing out, or an installer closing Umbratic.
      if (wParam) umbratic::windows::Quit();
      return 0;
    case WM_SETCURSOR:
      if (customCursor && LOWORD(lParam) == HTCLIENT) {
        ::SetCursor(customCursor);
        return TRUE;
      }
      break;
    case WM_ERASEBKGND: return 1;
    case WM_PAINT: PaintSurface(window); return 0;
    case WM_DESTROY:
      RemoveTrayIcon(window);
      PostQuitMessage(0);
      return 0;
    case WM_SETTINGCHANGE:
    case WM_THEMECHANGED:
      umbratic::windows::ApplyAppearance(appearance);
      break;
  }
  return DefWindowProcW(window, message, wParam, lParam);
}

static void RegisterInstalledVersion() {
  HKEY key{};
  if (RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Umbratic.Desktop_is1", 0, KEY_QUERY_VALUE | KEY_SET_VALUE, &key) != ERROR_SUCCESS) return;
  wchar_t location[MAX_PATH * 2]{}, executable[MAX_PATH * 2]{}, shown[64]{};
  DWORD size = sizeof(location) - sizeof(wchar_t);
  auto length = GetModuleFileNameW(nullptr, executable, static_cast<DWORD>(std::size(executable)));
  if (RegGetValueW(key, nullptr, L"InstallLocation", RRF_RT_REG_SZ, nullptr, location, &size) == ERROR_SUCCESS && length > 0 && length < std::size(executable)) {
    auto folder = wcslen(location);
    if (folder > 0 && _wcsnicmp(executable, location, folder) == 0) {
      std::wstring version;
      for (const char* digit = UMBRATIC_VERSION; *digit; ++digit) version.push_back(static_cast<wchar_t>(*digit));
      size = sizeof(shown) - sizeof(wchar_t);
      if (RegGetValueW(key, nullptr, L"DisplayVersion", RRF_RT_REG_SZ, nullptr, shown, &size) != ERROR_SUCCESS || version != shown) {
        RegSetValueExW(key, L"DisplayVersion", 0, REG_SZ, reinterpret_cast<const BYTE*>(version.c_str()), static_cast<DWORD>((version.size() + 1) * sizeof(wchar_t)));
        wchar_t* rest{};
        DWORD major = wcstoul(version.c_str(), &rest, 10), minor = rest && *rest == L'.' ? wcstoul(rest + 1, nullptr, 10) : 0;
        for (auto name : {L"MajorVersion", L"VersionMajor"}) RegSetValueExW(key, name, 0, REG_DWORD, reinterpret_cast<const BYTE*>(&major), sizeof(major));
        for (auto name : {L"MinorVersion", L"VersionMinor"}) RegSetValueExW(key, name, 0, REG_DWORD, reinterpret_cast<const BYTE*>(&minor), sizeof(minor));
      }
    }
  }
  RegCloseKey(key);
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR, int show) {
  init_apartment(apartment_type::single_threaded);
  // One Umbratic per data folder: opening production Umbratic again brings back its window, while dev/test
  // builds (`Umbratic-Dev` or custom `UMBRATIC_HOME`) run alongside it on their own mutex.
  auto mutexName = umbratic::windows::SingleInstanceMutexName();
  HANDLE single = CreateMutexW(nullptr, FALSE, mutexName.c_str());
  if (single && GetLastError() == ERROR_ALREADY_EXISTS) {
    if (mutexName == L"Local\\Umbratic.Desktop") {
      if (HWND running = FindWindowW(L"UmbraticWindow", nullptr)) {
        DWORD process{};
        GetWindowThreadProcessId(running, &process);
        AllowSetForegroundWindow(process);
        PostMessageW(running, SHOW_MESSAGE, 0, 0);
      }
    }
    return 0;
  }
  RegisterInstalledVersion();
  try {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    engineKey = NewEngineKey();
    // Start the engine in parallel with XAML Islands and window initialization.
    auto engineFuture = std::async(std::launch::async, StartEngine, 0u);

    Windows::System::DispatcherQueueController dispatcher{nullptr};
    if (!Windows::System::DispatcherQueue::GetForCurrentThread()) {
      DispatcherQueueOptions options{sizeof(DispatcherQueueOptions), DQTYPE_THREAD_CURRENT, DQTAT_COM_STA};
      check_hresult(CreateDispatcherQueueController(options, reinterpret_cast<ABI::Windows::System::IDispatcherQueueController**>(put_abi(dispatcher))));
    }
    auto xamlApplication = make<DesktopApplication>();
    auto manager = WindowsXamlManager::InitializeForCurrentThread();
    Application::Current().Resources().MergedDictionaries().Append(winrt::Microsoft::UI::Xaml::Controls::XamlControlsResources{});
    Style edges{xaml_typename<Controls::Grid>()};
    edges.Setters().Append(Setter{Controls::Grid::BackgroundSizingProperty(), box_value(Controls::BackgroundSizing::OuterBorderEdge)});
    Application::Current().Resources().Insert(box_value(xaml_typename<Controls::Grid>()), edges);
    // Replace Windows' system accent highlight (which can be yellow/olive) with Umbratic's faded light blue.
    selectionBrush = Media::SolidColorBrush{Windows::UI::Color{0x70, 0x62, 0xA8, 0xEE}};
    Application::Current().Resources().Insert(box_value(L"UmbraticSelectionBrush"), selectionBrush);
    Application::Current().Resources().Insert(box_value(L"TextControlSelectionHighlightColor"), selectionBrush);
    Application::Current().Resources().Insert(box_value(L"TextSelectionHighlightColorThemeBrush"), selectionBrush);
    Style textBlockStyle{xaml_typename<Controls::TextBlock>()};
    textBlockStyle.Setters().Append(Setter{Controls::TextBlock::SelectionHighlightColorProperty(), selectionBrush});
    Application::Current().Resources().Insert(box_value(xaml_typename<Controls::TextBlock>()), textBlockStyle);
    Style richTextBlockStyle{xaml_typename<Controls::RichTextBlock>()};
    richTextBlockStyle.Setters().Append(Setter{Controls::RichTextBlock::SelectionHighlightColorProperty(), selectionBrush});
    Application::Current().Resources().Insert(box_value(xaml_typename<Controls::RichTextBlock>()), richTextBlockStyle);
    // Strip WinUI's default TextBox border, hover fill, focus underline, min-height and clear button so React Native
    // controls input framing, padding and vertical alignment uniformly across macOS and Windows.
    auto textBoxStyle = Markup::XamlReader::Load(LR"(
      <Style xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
             xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
             TargetType="TextBox">
        <Setter Property="MinWidth" Value="0" />
        <Setter Property="MinHeight" Value="0" />
        <Setter Property="Background" Value="Transparent" />
        <Setter Property="BorderBrush" Value="Transparent" />
        <Setter Property="BorderThickness" Value="0" />
        <Setter Property="Padding" Value="0" />
        <Setter Property="Foreground" Value="{ThemeResource TextControlForeground}" />
        <Setter Property="SelectionHighlightColor" Value="{StaticResource UmbraticSelectionBrush}" />
        <Setter Property="FontFamily" Value="{ThemeResource ContentControlThemeFontFamily}" />
        <Setter Property="ScrollViewer.HorizontalScrollMode" Value="Auto" />
        <Setter Property="ScrollViewer.VerticalScrollMode" Value="Auto" />
        <Setter Property="ScrollViewer.HorizontalScrollBarVisibility" Value="Hidden" />
        <Setter Property="ScrollViewer.VerticalScrollBarVisibility" Value="Auto" />
        <Setter Property="ScrollViewer.IsDeferredScrollingEnabled" Value="False" />
        <Setter Property="UseSystemFocusVisuals" Value="False" />
        <Setter Property="Template">
          <Setter.Value>
            <ControlTemplate TargetType="TextBox">
              <Border x:Name="BorderElement"
                      Background="{TemplateBinding Background}"
                      BorderBrush="{TemplateBinding BorderBrush}"
                      BorderThickness="{TemplateBinding BorderThickness}"
                      CornerRadius="{TemplateBinding CornerRadius}">
                <Grid>
                  <VisualStateManager.VisualStateGroups>
                    <VisualStateGroup x:Name="CommonStates">
                      <VisualState x:Name="Normal" />
                      <VisualState x:Name="PointerOver" />
                      <VisualState x:Name="Focused" />
                      <VisualState x:Name="Disabled">
                        <Storyboard>
                          <DoubleAnimation Storyboard.TargetName="ContentElement" Storyboard.TargetProperty="Opacity" To="0.5" Duration="0" />
                        </Storyboard>
                      </VisualState>
                    </VisualStateGroup>
                  </VisualStateManager.VisualStateGroups>
                  <ScrollViewer x:Name="ContentElement"
                                HorizontalScrollMode="{TemplateBinding ScrollViewer.HorizontalScrollMode}"
                                HorizontalScrollBarVisibility="{TemplateBinding ScrollViewer.HorizontalScrollBarVisibility}"
                                VerticalScrollMode="{TemplateBinding ScrollViewer.VerticalScrollMode}"
                                VerticalScrollBarVisibility="{TemplateBinding ScrollViewer.VerticalScrollBarVisibility}"
                                IsHorizontalRailEnabled="{TemplateBinding ScrollViewer.IsHorizontalRailEnabled}"
                                IsVerticalRailEnabled="{TemplateBinding ScrollViewer.IsVerticalRailEnabled}"
                                IsDeferredScrollingEnabled="{TemplateBinding ScrollViewer.IsDeferredScrollingEnabled}"
                                Padding="{TemplateBinding Padding}"
                                Foreground="{TemplateBinding Foreground}"
                                IsTabStop="False"
                                AutomationProperties.AccessibilityView="Raw"
                                ZoomMode="Disabled" />
                  <TextBlock x:Name="PlaceholderTextContentPresenter"
                             Foreground="{TemplateBinding PlaceholderForeground}"
                             Padding="{TemplateBinding Padding}"
                             Text="{TemplateBinding PlaceholderText}"
                             TextAlignment="{TemplateBinding TextAlignment}"
                             TextWrapping="{TemplateBinding TextWrapping}"
                             IsHitTestVisible="False" />
                </Grid>
              </Border>
            </ControlTemplate>
          </Setter.Value>
        </Setter>
      </Style>
    )").as<Style>();
    Application::Current().Resources().Insert(box_value(xaml_typename<Controls::TextBox>()), textBoxStyle);

    WNDCLASSEXW cls{sizeof(WNDCLASSEXW)};
    cls.lpfnWndProc = WindowProcedure;
    cls.hInstance = instance;
    cls.lpszClassName = L"UmbraticWindow";
    cls.hCursor = LoadCursor(nullptr, IDC_ARROW);
    cls.hIcon = LoadIconW(instance, MAKEINTRESOURCEW(1));
    RegisterClassExW(&cls);

    auto window = CreateWindowExW(0, cls.lpszClassName, L"Umbratic", WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 1028, 636, nullptr, nullptr, instance, nullptr);
    if (!window) check_win32(GetLastError());
    umbratic::windows::mainWindow = window;
    taskbarCreated = RegisterWindowMessageW(L"TaskbarCreated");
    AddTrayIcon(window);
    auto dpi = GetDpiForWindow(window);
    int initialWidth = MulDiv(1028, dpi, 96);
    int initialHeight = MulDiv(636, dpi, 96);
    MONITORINFO monitor{sizeof(monitor)};
    if (GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &monitor)) {
      int workW = monitor.rcWork.right - monitor.rcWork.left;
      int workH = monitor.rcWork.bottom - monitor.rcWork.top;
      initialWidth = (std::min)(initialWidth, workW);
      initialHeight = (std::min)(initialHeight, workH);
      int x = monitor.rcWork.left + (workW - initialWidth) / 2;
      int y = monitor.rcWork.top + (workH - initialHeight) / 2;
      // Placed without being activated: a window activated while hidden is not activated again when shown, and would
      // keep the keyboard to itself instead of handing it to the island.
      SetWindowPos(window, nullptr, x, y, initialWidth, initialHeight, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    } else {
      SetWindowPos(window, nullptr, 0, 0, initialWidth, initialHeight, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    show = RestorePlacement(window, show);

    islandSurface = Controls::Grid{};
    island = DesktopWindowXamlSource{};
    auto native = island.as<IDesktopWindowXamlSourceNative>();
    check_hresult(native->AttachToWindow(window));
    check_hresult(native->get_WindowHandle(&islandWindow));
    if (islandWindow) {
      islandPrevProc = reinterpret_cast<WNDPROC>(SetWindowLongPtrW(islandWindow, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(IslandProcedure)));
    }

    ReactNativeHost host;
    host.InstanceSettings().UseDeveloperSupport(false);
    host.InstanceSettings().UseFastRefresh(false);
    host.InstanceSettings().UseDirectDebugger(false);
    wchar_t executable[MAX_PATH]{};
    GetModuleFileNameW(nullptr, executable, MAX_PATH);
    auto bundle = std::filesystem::path(executable).parent_path() / L"Bundle";
    host.InstanceSettings().BundleRootPath(bundle.wstring());
    host.InstanceSettings().JavaScriptBundleFile(L"index.windows");
    RegisterAutolinkedNativeModulePackages(host.PackageProviders());
    host.PackageProviders().Append(make<umbratic::windows::PackageProvider>());

    ReactRootView root;
    root.ComponentName(L"Umbratic");
    auto engine = engineFuture.get();
    engineStarted = !engine.url.empty() && !engine.key.empty();
    root.InitialProps([url = engine.url, key = engine.key, theme = engine.theme, error = engine.error](IJSValueWriter const& writer) {
      writer.WriteObjectBegin();
      // Why there is no `engine`, for the interface to show under "The Umbratic engine did not start."
      if (!error.empty()) {
        writer.WritePropertyName(L"engineError");
        writer.WriteString(error);
      }
      if (!url.empty() && !key.empty()) {
        writer.WritePropertyName(L"engine");
        writer.WriteObjectBegin();
        writer.WritePropertyName(L"url");
        writer.WriteString(to_hstring(url));
        writer.WritePropertyName(L"key");
        writer.WriteString(to_hstring(key));
        writer.WritePropertyName(L"theme");
        writer.WriteString(to_hstring(theme));
        writer.WriteObjectEnd();
      }
      writer.WriteObjectEnd();
    });
    root.ReactNativeHost(host);

    appearanceRoot = root;
    appearance = to_hstring(engine.theme);
    umbratic::windows::ApplyAppearance(appearance);
    islandSurface.Children().Append(root);
    island.Content(islandSurface);
    umbratic::windows::AttachSelection(islandSurface);
    // Size the XAML Island window before LoadInstance so React Native's DeviceInfo reads real non-zero dimensions.
    LayoutIsland(window);
    XamlUIService::SetXamlRoot(host.InstanceSettings().Properties(), islandSurface.XamlRoot());
    XamlUIService::SetIslandWindowHandle(host.InstanceSettings().Properties(), reinterpret_cast<uint64_t>(islandWindow));
    XamlUIService::SetAccessibleRoot(host.InstanceSettings().Properties(), root);
    host.LoadInstance();

    WNDCLASSEXW dragClass{sizeof(WNDCLASSEXW)};
    dragClass.lpfnWndProc = DragProcedure;
    dragClass.hInstance = instance;
    dragClass.lpszClassName = L"UmbraticDragRegion";
    dragClass.hCursor = LoadCursor(nullptr, IDC_ARROW);
    RegisterClassExW(&dragClass);
    dragWindow = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP, dragClass.lpszClassName, L"", WS_CHILD, 0, 0, 0, 0, window, nullptr, instance, nullptr);
    if (dragWindow) SetLayeredWindowAttributes(dragWindow, 0, 255, LWA_ALPHA);

    WNDCLASSEXW resizeClass{sizeof(WNDCLASSEXW)};
    resizeClass.lpfnWndProc = ResizeProcedure;
    resizeClass.hInstance = instance;
    resizeClass.lpszClassName = L"UmbraticResizeBand";
    if (!RegisterClassExW(&resizeClass)) check_win32(GetLastError());
    resizeWindow = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP, resizeClass.lpszClassName, L"", WS_CHILD, 0, 0, 0, 0, window, nullptr, instance, nullptr);
    if (!resizeWindow) check_win32(GetLastError());
    if (!SetLayeredWindowAttributes(resizeWindow, 0, 255, LWA_ALPHA)) check_win32(GetLastError());

    LayoutIsland(window);
    // Cloak the window during XAML/JS initial paint so DWM never flashes an unpainted white/black frame on startup.
    BOOL cloak = TRUE;
    if (SUCCEEDED(DwmSetWindowAttribute(window, UMBRATIC_DWMWA_CLOAK, &cloak, sizeof(cloak)))) {
      windowCloaked = true;
      SetTimer(window, REVEAL_TIMER_ID, 400, nullptr);
    }
    ShowWindow(islandWindow, SW_SHOW);
    ShowWindow(window, show);
    UpdateWindow(window);

    MSG message{};
    auto native2 = island.as<IDesktopWindowXamlSourceNative2>();
    while (GetMessageW(&message, nullptr, 0, 0) > 0) {
      if (umbratic::windows::HandleCopy(message) || umbratic::windows::HandleShortcut(message) || umbratic::windows::HandlePaste(message)) continue;
      BOOL handled{};
      native2->PreTranslateMessage(&message, &handled);
      if (!handled) { TranslateMessage(&message); DispatchMessageW(&message); }
      if (message.message == WM_MOUSEMOVE && customCursor && message.hwnd != resizeWindow && GetAncestor(message.hwnd, GA_ROOT) == window) {
        ::SetCursor(customCursor);
      }
    }

    // Signal the engine to exit first so its shutdown overlaps with XAML and JS teardown.
    SignalEngineShutdown();
    umbratic::windows::DetachSelection();
    appearanceRoot = nullptr;
    selectionBrush = nullptr;
    island.Content(nullptr);
    islandSurface = nullptr;
    host.UnloadInstance();
    island.Close();
    manager.Close();
    umbratic::windows::StopEngine();
    return 0;
  } catch (hresult_error const& error) {
    umbratic::windows::StopEngine();
    MessageBoxW(nullptr, error.message().c_str(), L"Umbratic could not start", MB_ICONERROR);
  } catch (std::exception const& error) {
    umbratic::windows::StopEngine();
    MessageBoxW(nullptr, to_hstring(error.what()).c_str(), L"Umbratic could not start", MB_ICONERROR);
  }
  return 1;
}
