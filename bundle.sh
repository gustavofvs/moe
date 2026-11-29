#!/bin/bash
# Builds dist/Moe.app with the Liquid Glass icon (assets/Moe.icon).
# PROFILE=debug ./bundle.sh packages the existing debug build (fast); the default is a release build.
set -e
cd "$(dirname "$0")"
PROFILE="${PROFILE:-release}"
if [ "$PROFILE" = release ]; then cargo build --release -p moe; else cargo build -p moe; fi
# Built-in plugins (TypeScript → wasm); rebuilt only when missing.
[ -f assets/plugins/backboard.wasm ] || ./scripts/build-plugins.sh

APP="dist/Moe.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/$PROFILE/moe" "$APP/Contents/MacOS/Moe"
mkdir -p "$APP/Contents/Resources/plugins"
cp assets/plugins/*.wasm assets/plugins/*.json "$APP/Contents/Resources/plugins/"
# actool turns the .icon into Assets.car (light, dark, tinted, clear) plus a legacy Moe.icns.
# Absolute paths: actool's daemon may resolve relative ones against another cwd and fail silently.
xcrun actool --compile "$PWD/$APP/Contents/Resources" --platform macosx --minimum-deployment-target 13.0 \
  --app-icon Moe --output-partial-info-plist "$PWD/target/moe-icon.plist" "$PWD/assets/Moe.icon" >/dev/null

VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>Moe</string>
  <key>CFBundleIdentifier</key><string>br.com.zesmoi.moe</string>
  <key>CFBundleName</key><string>Moe</string>
  <key>CFBundleDisplayName</key><string>Moe</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleIconFile</key><string>Moe</string>
  <key>CFBundleIconName</key><string>Moe</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>pt-BR</string></array>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict></plist>
EOF
codesign --force --sign - --timestamp=none "$APP"
# Make Finder and the Dock pick up the icon of a rebuilt bundle at the same path.
touch "$APP"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" || true
echo "Built $(pwd)/$APP ($PROFILE)"
