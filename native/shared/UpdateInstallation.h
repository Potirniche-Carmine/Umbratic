#pragma once
#include <string>

namespace umbratic::updates {
// The places an installed Umbratic may be updated in place: the Applications folders that
// scripts/install-macos.sh and the disk image put it in. Callers resolve and verify canonical
// paths before applying this allowlist.
inline bool supportedMacInstallation(std::string const& home, std::string const& app) {
  return app == home + "/Applications/Umbratic.app" || app == "/Applications/Umbratic.app";
}
}
