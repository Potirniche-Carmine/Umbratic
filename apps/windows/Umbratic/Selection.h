#pragma once
#include "pch.h"

namespace umbratic::windows {
// A drag that began in selectable text carries on into the text blocks the pointer passes, in the scroll view it
// began in. `surface` is the element every pointer event of the interface passes on its way up.
void AttachSelection(winrt::Windows::UI::Xaml::UIElement const& surface);
void DetachSelection();
// Ctrl+C of what such a drag selected.
bool HandleCopy(MSG const& message);
}
