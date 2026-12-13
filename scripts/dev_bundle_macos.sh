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

# Stage the bundled SearXNG runtime once into rust/target/debug/bin/searxng
# and link it beside the app executable so managed web search works in dev.
searxng_stage="$root/rust/target/debug/bin/searxng"
if [ ! -f "$searxng_stage/RUNTIME_MANIFEST.json" ]; then
  cargo run --manifest-path "$root/rust/Cargo.toml" -p pivon-xtask -- prepare-runtimes --searxng-only
fi
mkdir -p "$app/Contents/MacOS/bin" "$app/Contents/MacOS/scripts"
ln -sfn "$searxng_stage" "$app/Contents/MacOS/bin/searxng"
ln -sfn "$root/scripts/mlx_loop_server" "$app/Contents/MacOS/scripts/mlx_loop_server"

icon_png="$root/rust/crates/app/assets/app_icon.png"
if [ -f "$icon_png" ] && command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
  iconset="$(mktemp -d)/AppIcon.iconset"
  mkdir -p "$iconset"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$icon_png" --out "$iconset/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$icon_png" --out "$iconset/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
  rm -rf "$(dirname "$iconset")"
fi

# Packaging version rule: derive from [workspace.package] version in rust/Cargo.toml.
pivon_version="$(awk '
  /^\[workspace\.package\]/ { in_pkg = 1; next }
  in_pkg && /^[[:space:]]*version[[:space:]]*=/ {
    sub(/^[[:space:]]*version[[:space:]]*=[[:space:]]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
  /^\[/ { in_pkg = 0 }
' "$root/rust/Cargo.toml")"
case "$pivon_version" in
  *.*.*) ;;
  *) echo "error: could not derive version from [workspace.package] in $root/rust/Cargo.toml" >&2; exit 1 ;;
esac

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Pivon</string>
  <key>CFBundleDisplayName</key><string>Pivon (dev)</string>
  <key>CFBundleIdentifier</key><string>dev.pivon.app</string>
  <key>CFBundleExecutable</key><string>pivon</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$pivon_version</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
# Bump bundle mtime and refresh LaunchServices/Spotlight so updated icons show up immediately.
touch "$app"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" >/dev/null 2>&1 || true
mdimport "$app" >/dev/null 2>&1 || true
echo "$app"
