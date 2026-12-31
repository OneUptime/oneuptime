#!/usr/bin/env bash
# Builds the app for the simulator, as a release and with app.js for its
# JavaScript, into the folder $1. Takes a Mac with Xcode and CocoaPods, and no
# certificate or Apple account.
set -euo pipefail
mkdir -p "$1"
into=$(cd "$1" && pwd)
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

npx expo prebuild --platform ios --no-install --no-clean
(cd ios && pod install)

# ENTRY_FILE is where the step that bundles the JavaScript starts.
xcodebuild \
  -workspace ios/OneUptimeOnCall.xcworkspace \
  -scheme OneUptimeOnCall \
  -configuration Release \
  -sdk iphonesimulator \
  -destination "generic/platform=iOS Simulator" \
  -derivedDataPath "$into" \
  ARCHS="$(uname -m)" \
  ENTRY_FILE="$PWD/modules/foreground-notifications/simulator/app.js" \
  build
