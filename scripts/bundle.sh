#!/bin/sh
# Builds "target/Shader Lab.app". Copy it to /Applications to install it.
# The app reads shaders/ and assets/ from this repository, wherever the app itself lives.
set -eu
cd "$(dirname "$0")/.."

cargo build --release

app="target/Shader Lab.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp target/release/shader-lab "$app/Contents/MacOS/shader-lab"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Shader Lab</string>
    <key>CFBundleDisplayName</key><string>Shader Lab</string>
    <key>CFBundleIdentifier</key><string>local.shader-lab</string>
    <key>CFBundleExecutable</key><string>shader-lab</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$app" >/dev/null 2>&1 || true
echo "Built $app"
