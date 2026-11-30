#!/bin/bash
# Builds dist/Moe.app with the Liquid Glass icon (assets/Moe.icon).
# Debug build by default (fast); PROFILE=release ./bundle.sh for an optimized one.
set -e
cd "$(dirname "$0")"
# Debug while Moe is under development; PROFILE=release for an optimized build.
PROFILE="${PROFILE:-debug}"
if [ "$PROFILE" = release ]; then cargo build --release -p moe; else cargo build -p moe; fi
# Built-in plugins (TypeScript → wasm); rebuilt only when missing.
[ -f assets/plugins/backboard.wasm ] || ./scripts/build-plugins.sh

APP="dist/Moe.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/$PROFILE/moe" "$APP/Contents/MacOS/Moe"
cp assets/icons/phosphor/LICENSE "$APP/Contents/Resources/Phosphor-LICENSE.txt"
mkdir -p "$APP/Contents/Resources/plugins"
cp assets/plugins/*.wasm assets/plugins/*.json "$APP/Contents/Resources/plugins/"
for d in assets/plugins/*.locales; do [ -d "$d" ] && cp -R "$d" "$APP/Contents/Resources/plugins/"; done
# actool turns the .icon into Assets.car (light, dark, tinted, clear) plus a legacy Moe.icns.
# Absolute paths: actool's daemon may resolve relative ones against another cwd and fail silently.
xcrun actool --compile "$PWD/$APP/Contents/Resources" --platform macosx --minimum-deployment-target 13.0 \
  --app-icon Moe --output-partial-info-plist "$PWD/target/moe-icon.plist" "$PWD/assets/Moe.icon" >/dev/null

VERSION=$(tr -d '[:space:]' < VERSION)   # YYYY.MM.PATCH.MINOR (ADR 0016)
SHORT_VERSION=${VERSION%.*}
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>Moe</string>
  <key>CFBundleIdentifier</key><string>br.com.zesmoi.moe</string>
  <key>CFBundleName</key><string>Moe</string>
  <key>CFBundleDisplayName</key><string>Moe</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$SHORT_VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleIconFile</key><string>Moe</string>
  <key>CFBundleIconName</key><string>Moe</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>pt-BR</string></array>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict></plist>
EOF
# A stable identity keeps macOS privacy grants (TCC) and keychain access across rebuilds;
# ad-hoc signatures change every build, so macOS asks again each time.
SIGN_ID="${MOE_SIGN_ID:-675445212DA2B4E3C4A1AD973619C8DDB64476E3}"
if security find-identity -v -p codesigning | grep -q "$SIGN_ID"; then
  codesign --force --sign "$SIGN_ID" --timestamp=none "$APP"
else
  codesign --force --sign - --timestamp=none "$APP"
fi
# Make Finder and the Dock pick up the icon of a rebuilt bundle at the same path.
touch "$APP"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" || true
echo "Built $(pwd)/$APP ($PROFILE)"
