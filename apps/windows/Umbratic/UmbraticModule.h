#pragma once
#include "pch.h"
#include <functional>

namespace umbratic::windows {
extern HWND mainWindow;
void ApplyAppearance(winrt::hstring const& theme);
void NotifyWindowState(bool maximized);
void NotifyWindowActive(bool active);
void NotifyWillTerminate();
void SetDragRegion(double x, double y, double width, double height);
void SetCursorKind(std::string const& kind);
void RevealWindow();
void OpenWindow();
bool Quit();
void StopEngine();
// Main.cpp: the interface's Try again. Calls `done`, on another thread, with the engine's address or empty strings.
void RestartEngine(std::function<void(std::string url, std::string key, std::string theme)> done);
// Tells the interface the engine kept stopping and is not started again by itself.
void NotifyEngineStopped();
std::string DataDirectory();
std::wstring SingleInstanceMutexName();
std::filesystem::path LocalAppData();
bool HandleShortcut(MSG const& message);
bool HandlePaste(MSG const& message);

struct PackageProvider : winrt::implements<PackageProvider, winrt::Microsoft::ReactNative::IReactPackageProvider> {
  void CreatePackage(winrt::Microsoft::ReactNative::IReactPackageBuilder const& builder) noexcept;
};

REACT_MODULE(UmbraticWindowModule, L"UmbraticWindow")
struct UmbraticWindowModule {
  winrt::Microsoft::ReactNative::ReactContext context;
  REACT_INIT(Initialize)
  void Initialize(winrt::Microsoft::ReactNative::ReactContext const& value) noexcept;
  REACT_METHOD(SetDragRegionMethod, L"setDragRegion")
  void SetDragRegionMethod(double x, double y, double width, double height) noexcept;
  REACT_METHOD(SetAppearance, L"setAppearance")
  void SetAppearance(std::string theme) noexcept;
  REACT_METHOD(ConfigureShortcuts, L"configureShortcuts")
  void ConfigureShortcuts(std::vector<std::string> chords, bool recording, std::vector<std::string> typingShortcuts) noexcept;
  REACT_METHOD(WindowCommand, L"windowCommand")
  void WindowCommand(std::string name) noexcept;
  REACT_METHOD(SetCursor, L"setCursor")
  void SetCursor(std::string kind) noexcept;
  REACT_METHOD(WindowReady, L"windowReady")
  void WindowReady() noexcept;
  REACT_METHOD(StartDictation, L"startDictation")
  void StartDictation() noexcept;
  REACT_METHOD(StopDictation, L"stopDictation")
  void StopDictation() noexcept;
  REACT_METHOD(SetKeepAwake, L"setKeepAwake")
  void SetKeepAwake(bool awake) noexcept;
  REACT_METHOD(ShowContextMenu, L"showContextMenu")
  void ShowContextMenu(winrt::Microsoft::ReactNative::JSValueArray items, winrt::Microsoft::ReactNative::ReactPromise<winrt::Microsoft::ReactNative::JSValue> promise) noexcept;
  REACT_METHOD(CopyImage, L"copyImage")
  void CopyImage(std::string uriOrPath, winrt::Microsoft::ReactNative::ReactPromise<bool> promise) noexcept;
  REACT_METHOD(SaveImage, L"saveImage")
  void SaveImage(std::string uriOrPath, std::string suggestedName, winrt::Microsoft::ReactNative::ReactPromise<bool> promise) noexcept;
  REACT_METHOD(OpenFolder, L"openFolder")
  void OpenFolder(std::string path) noexcept;
  REACT_METHOD(AckTerminate, L"ackTerminate")
  void AckTerminate() noexcept;
  REACT_METHOD(Notify, L"notify")
  void Notify(winrt::Microsoft::ReactNative::JSValueObject notice) noexcept;
  REACT_METHOD(RestartEngineMethod, L"restartEngine")
  void RestartEngineMethod(winrt::Microsoft::ReactNative::ReactPromise<winrt::Microsoft::ReactNative::JSValue> promise) noexcept;
  REACT_METHOD(GetLaunchAtLogin, L"getLaunchAtLogin")
  void GetLaunchAtLogin(winrt::Microsoft::ReactNative::ReactPromise<winrt::Microsoft::ReactNative::JSValue> promise) noexcept;
  REACT_METHOD(SetLaunchAtLogin, L"setLaunchAtLogin")
  void SetLaunchAtLogin(bool on, winrt::Microsoft::ReactNative::ReactPromise<bool> promise) noexcept;
  REACT_METHOD(AddListener, L"addListener")
  void AddListener(std::string) noexcept {}
  REACT_METHOD(RemoveListeners, L"removeListeners")
  void RemoveListeners(double) noexcept {}
};

REACT_MODULE(UmbraticUpdateModule, L"UmbraticUpdate")
struct UmbraticUpdateModule {
  winrt::Microsoft::ReactNative::ReactContext context;
  REACT_INIT(Initialize)
  void Initialize(winrt::Microsoft::ReactNative::ReactContext const& value) noexcept;
  REACT_METHOD(AppBuild, L"appBuild")
  void AppBuild(winrt::Microsoft::ReactNative::ReactPromise<winrt::Microsoft::ReactNative::JSValue> promise) noexcept;
  REACT_METHOD(OpenUpdateRelease, L"openUpdateRelease")
  void OpenUpdateRelease(std::string tag, bool download, winrt::Microsoft::ReactNative::ReactPromise<void> promise) noexcept;
  REACT_METHOD(PrepareUpdate, L"prepareUpdate")
  void PrepareUpdate(std::string tag, winrt::Microsoft::ReactNative::ReactPromise<void> promise) noexcept;
  REACT_METHOD(UpdateState, L"updateState")
  void UpdateState(winrt::Microsoft::ReactNative::ReactPromise<winrt::Microsoft::ReactNative::JSValue> promise) noexcept;
  REACT_METHOD(InstallUpdate, L"installUpdate")
  void InstallUpdate(winrt::Microsoft::ReactNative::ReactPromise<void> promise) noexcept;
};

// The secure random numbers for remote control's keys, as on the iPhone and the Mac (native/shared/UMRandom.mm):
// `count` bytes from the system's source as base64url without padding, or null for 0 or more than 4096 bytes.
REACT_MODULE(UmbraticRandomModule, L"UmbraticRandom")
struct UmbraticRandomModule {
  REACT_SYNC_METHOD(Bytes, L"bytes")
  winrt::Microsoft::ReactNative::JSValue Bytes(double count) noexcept;
};
}
