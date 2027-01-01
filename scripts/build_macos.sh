#!/usr/bin/env bash
# Build and package the macOS (Apple Silicon) release as Vernier.app.
# Usage: scripts/build_macos.sh [output-dir]   (default: release)
# Ad-hoc signed only: first launch needs Gatekeeper approval
# (System Settings -> Privacy & Security -> Open Anyway,
#  or: xattr -dr com.apple.quarantine /Applications/Vernier.app).
set -euo pipefail

cd "$(dirname "$0")/.."
OUT_DIR="${1:-release}"
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
APP_NAME="Vernier.app"
ARCHIVE_NAME="vernier-macos-arm64.zip"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
VERSION="${VERSION:-0.0.0}"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
cargo build --release -p vernier

APP="${OUT_DIR}/${APP_NAME}"
rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources" "${OUT_DIR}/zips"
install -m 0755 "${TARGET_DIR}/release/vernier" "${APP}/Contents/MacOS/vernier"

# Icon: generate .icns from the bundled PNG (256x256 source; larger
# sizes are upscaled and may look soft until a 1024px source exists).
ICON_SRC="crates/app/assets/vernier-icon.png"
if [[ -f "${ICON_SRC}" ]] && command -v sips >/dev/null && command -v iconutil >/dev/null; then
    ICONSET="$(mktemp -d)/vernier.iconset"
    mkdir -p "${ICONSET}"
    for size in 16 32 64 128 256 512 1024; do
        sips -z "${size}" "${size}" "${ICON_SRC}" \
            --out "${ICONSET}/icon_${size}x${size}.png" >/dev/null
    done
    # Retina variants reuse the next size up.
    cp "${ICONSET}/icon_32x32.png"   "${ICONSET}/icon_16x16@2x.png"
    cp "${ICONSET}/icon_64x64.png"   "${ICONSET}/icon_32x32@2x.png"
    cp "${ICONSET}/icon_256x256.png" "${ICONSET}/icon_128x128@2x.png"
    cp "${ICONSET}/icon_512x512.png" "${ICONSET}/icon_256x256@2x.png"
    cp "${ICONSET}/icon_1024x1024.png" "${ICONSET}/icon_512x512@2x.png"
    iconutil -c icns "${ICONSET}" -o "${APP}/Contents/Resources/vernier.icns"
fi

cat > "${APP}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Vernier</string>
    <key>CFBundleDisplayName</key>
    <string>Vernier·微尔</string>
    <key>CFBundleIdentifier</key>
    <string>io.github.yaoyue123.vernier</string>
    <key>CFBundleExecutable</key>
    <string>vernier</string>
    <key>CFBundleIconFile</key>
    <string>vernier</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

# Ad-hoc signature (arm64 refuses to run unsigned binaries).
codesign --force --deep --sign - "${APP}"
codesign --verify --deep --strict "${APP}"

# ditto preserves bundle structure/metadata better than zip -r.
rm -f "${OUT_DIR}/zips/${ARCHIVE_NAME}"
ditto -c -k --keepParent "${APP}" "${OUT_DIR}/zips/${ARCHIVE_NAME}"
(
    cd "${OUT_DIR}/zips"
    shasum -a 256 "${ARCHIVE_NAME}" > SHA256SUMS-macos.txt
    cat SHA256SUMS-macos.txt
)
echo "Built ${APP} (version ${VERSION}) -> ${OUT_DIR}/zips/${ARCHIVE_NAME}"
