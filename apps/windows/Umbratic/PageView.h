#pragma once
#include "pch.h"

namespace umbratic::windows {
// Adds `UmbraticPage` (packages/app/src/NativePage.ts), where this computer has the WebView2 Runtime it draws with.
void AddPageView(winrt::Microsoft::ReactNative::IReactPackageBuilder const& builder) noexcept;
}
