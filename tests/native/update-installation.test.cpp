#include "../../native/shared/UpdateInstallation.h"
#include <cassert>

int main() {
  using umbratic::updates::supportedMacInstallation;
  const std::string home = "/Users/person with spaces";
  for (auto const& app : {home + "/Applications/Umbratic.app", std::string("/Applications/Umbratic.app")})
    assert(supportedMacInstallation(home, app));
  for (auto const& app : {home + "/Downloads/Umbratic.app", std::string("/Volumes/Umbratic/Umbratic.app"), home + "/Applications/Other.app",
      home + "/Applications/Umbratic.app/Contents", std::string("/Applications/Umbratic.app.backup"), std::string("/Users/other/Applications/Umbratic.app"),
      home + "/Library/Application Support/Umbratic/app/Umbratic.app", std::string("/Applications/Relua.app")})
    assert(!supportedMacInstallation(home, app));
}
