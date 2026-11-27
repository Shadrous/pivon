#!/bin/bash
# Wrap the debug GUI binary in rust/target/debug/Pivon.app so macOS treats it as an app
# (Spotlight, Dock, accessibility tools). Re-run after each build: the binary is copied in.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --manifest-path "$root/rust/Cargo.toml" -p pivon-app
app="$root/rust/target/debug/Pivon.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# Copy then rename: overwriting the file a running Pivon was started from
# invalidates its code signature and macOS kills it on the next page-in.
cp "$root/rust/target/debug/pivon" "$app/Contents/MacOS/pivon.new"
mv -f "$app/Contents/MacOS/pivon.new" "$app/Contents/MacOS/pivon"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Pivon</string>
  <key>CFBundleDisplayName</key><string>Pivon (dev)</string>
  <key>CFBundleIdentifier</key><string>dev.pivon.app</string>
  <key>CFBundleExecutable</key><string>pivon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.5.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
echo "$app"
