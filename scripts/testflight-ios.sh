#!/usr/bin/env bash
# Sends the iPhone app to TestFlight: archives it for real iPhones, signs it for the App Store and uploads it to
# App Store Connect, where the build shows under the app's TestFlight tab once Apple has processed it.
#   bash scripts/testflight-ios.sh            archive, sign and upload
#   bash scripts/testflight-ios.sh --no-upload  archive and sign only: the .ipa stays in .build/ios-archive/export
# Needs Xcode signed in to the Apple account of the team (Xcode > Settings > Accounts) and, to upload, the app
# "ai.umbratic.app.ios" made once in App Store Connect. The archive is built unsigned and signed at export, so the
# team needs no registered iPhone. Each upload needs a version or build number Apple has not seen
# (ios/Umbratic-iOS/Info.plist). UMBRATIC_IOS_TEAM chooses another team.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'The iPhone app can only be built on macOS.' >&2; exit 1; }
cd "$(dirname "$0")/.."
source scripts/macos-env.sh
export UMBRATIC_IOS=1
destination=upload
[[ "${1:-}" == --no-upload ]] && destination=export
team="${UMBRATIC_IOS_TEAM:-P3UF4Y6ASK}"
out=.build/ios-archive
[[ -d ios/Pods ]] || bash scripts/build-ios.sh --release > /dev/null
rm -rf "$out" && mkdir -p "$out"
echo 'Archiving the app for iPhone (log: .build/ios-archive.log)…' >&2
xcodebuild -workspace ios/Umbratic.xcworkspace -scheme Umbratic-iOS -configuration Release -sdk iphoneos \
  -destination 'generic/platform=iOS' -derivedDataPath .build/ios-device -archivePath "$out/Umbratic.xcarchive" \
  CODE_SIGNING_ALLOWED=NO archive > .build/ios-archive.log 2>&1 \
  || { grep -E 'error:|ARCHIVE FAILED' .build/ios-archive.log | head -40; echo 'The archive failed; see .build/ios-archive.log.' >&2; exit 1; }
cat > "$out/ExportOptions.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key><string>app-store-connect</string>
	<key>destination</key><string>$destination</string>
	<key>teamID</key><string>$team</string>
	<key>signingStyle</key><string>automatic</string>
	<key>manageAppVersionAndBuildNumber</key><false/>
	<key>uploadSymbols</key><true/>
</dict>
</plist>
PLIST
echo "Signing for the App Store (log: .build/ios-export.log)…" >&2
xcodebuild -exportArchive -archivePath "$out/Umbratic.xcarchive" -exportOptionsPlist "$out/ExportOptions.plist" \
  -exportPath "$out/export" -allowProvisioningUpdates > .build/ios-export.log 2>&1 \
  || { grep -E 'error|not found|EXPORT FAILED' .build/ios-export.log | sort -u | head -20; echo 'Signing or the upload failed; see .build/ios-export.log.' >&2; exit 1; }
if [[ "$destination" == upload ]]; then echo 'Uploaded to App Store Connect.'; else echo "$PWD/$out/export/Umbratic.ipa"; fi
