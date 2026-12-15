#!/usr/bin/env bash
# Build Baton.app, sign it, install it to /Applications and start it at login.
#
# macOS ties Accessibility / Input Monitoring permissions to the code signature. Ad-hoc signing
# ("-") works, but every rebuild then looks like a new app and you must re-grant permissions.
# Run packaging/macos/make-signing-cert.sh once for a stable self-signed identity; this script
# then uses it automatically (or set BATON_SIGN_IDENTITY to another identity).
set -euo pipefail
cd "$(dirname "$0")/../.."
command -v m1ddc >/dev/null || echo "Tip: brew install m1ddc   (needed to switch the monitor from the Mac)"
cargo build --release
APP=target/Baton.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp packaging/macos/Info.plist "$APP/Contents/"
cp target/release/{batond,baton,baton-ui} "$APP/Contents/MacOS/"
IDENTITY="${BATON_SIGN_IDENTITY:-}"
KC_PATH=~/Library/Keychains/baton-signing.keychain-db
if [ -z "$IDENTITY" ] && [ -e "$KC_PATH" ]; then
  security unlock-keychain -p "" "$KC_PATH"
  IDENTITY="Baton Local"
fi
if [ -z "$IDENTITY" ]; then
  IDENTITY="-"
  echo "Note: ad-hoc signing; permissions reset on every rebuild. Run packaging/macos/make-signing-cert.sh once to fix."
fi
# Sign each helper with a fixed identifier: launchd runs batond directly, so macOS asks for (and
# lists) its permissions under its own name rather than Baton.app's.
for bin in batond baton; do
  codesign --force --options runtime --identifier "dev.baton.$bin" --sign "$IDENTITY" "$APP/Contents/MacOS/$bin"
done
codesign --force --options runtime --sign "$IDENTITY" "$APP"
launchctl bootout "gui/$(id -u)/dev.baton.batond" 2>/dev/null || true
launchctl bootout "gui/$(id -u)/dev.baton.ui" 2>/dev/null || true
rm -rf /Applications/Baton.app
cp -R "$APP" /Applications/
mkdir -p ~/.local/bin ~/Library/LaunchAgents
ln -sf /Applications/Baton.app/Contents/MacOS/baton ~/.local/bin/baton
cp packaging/macos/dev.baton.batond.plist packaging/macos/dev.baton.ui.plist ~/Library/LaunchAgents/
[ -f ~/.config/baton/config.toml ] || /Applications/Baton.app/Contents/MacOS/baton init
for svc in batond ui; do
  # bootout returns before the old job is gone; bootstrapping too early fails with error 5.
  for _ in $(seq 50); do launchctl print "gui/$(id -u)/dev.baton.$svc" >/dev/null 2>&1 || break; sleep 0.1; done
  launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/dev.baton.$svc.plist
done
echo
echo "Installed. If macOS asks, allow Baton (batond is listed under Baton). Signed with a stable identity, this is needed only once:"
echo "  System Settings → Privacy & Security → Accessibility      (to type and click)"
echo "  System Settings → Privacy & Security → Input Monitoring   (only if the Mac's own keyboard should control the PC)"
echo "Then: launchctl kickstart -k gui/$(id -u)/dev.baton.batond ; baton doctor ; baton pair"
open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility" || true
