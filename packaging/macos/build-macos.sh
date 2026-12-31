#!/usr/bin/env bash
set -euo pipefail

# Build Universal macOS GerberKit.app, DMG installer, portable .zip, and universal pcb-cli .tar.gz.
# Usage: packaging/macos/build-macos.sh <version> [dist_dir]

VERSION="${1:?Usage: build-macos.sh <version> [dist_dir]}"
VERSION="${VERSION#v}"
DIST_DIR="${2:-dist}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

ARM_BIN_DIR="${REPO_ROOT}/target/aarch64-apple-darwin/release"
X64_BIN_DIR="${REPO_ROOT}/target/x86_64-apple-darwin/release"

for bin in gerberkit pcb-cli; do
    if [[ ! -f "${ARM_BIN_DIR}/${bin}" ]]; then
        echo "Missing arm64 binary: ${ARM_BIN_DIR}/${bin}" >&2
        exit 1
    fi
    if [[ ! -f "${X64_BIN_DIR}/${bin}" ]]; then
        echo "Missing x86_64 binary: ${X64_BIN_DIR}/${bin}" >&2
        exit 1
    fi
done

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

mkdir -p "${DIST_DIR}"

# 1. Combine arm64 + x86_64 into Universal Mach-O binaries
UNIV_DIR="${WORK_DIR}/universal"
mkdir -p "${UNIV_DIR}"
lipo -create "${ARM_BIN_DIR}/gerberkit" "${X64_BIN_DIR}/gerberkit" -output "${UNIV_DIR}/gerberkit"
lipo -create "${ARM_BIN_DIR}/pcb-cli" "${X64_BIN_DIR}/pcb-cli" -output "${UNIV_DIR}/pcb-cli"
chmod +x "${UNIV_DIR}/gerberkit" "${UNIV_DIR}/pcb-cli"
lipo -info "${UNIV_DIR}/gerberkit"
lipo -info "${UNIV_DIR}/pcb-cli"

# 2. Generate GerberKit.icns from icon asset
ICON_PNG="${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon-256.png"
ICONSET_DIR="${WORK_DIR}/GerberKit.iconset"
mkdir -p "${ICONSET_DIR}"

sips -z 16 16     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_16x16.png" >/dev/null
sips -z 32 32     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_16x16@2x.png" >/dev/null
sips -z 32 32     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_32x32.png" >/dev/null
sips -z 64 64     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_32x32@2x.png" >/dev/null
sips -z 128 128   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_128x128.png" >/dev/null
sips -z 256 256   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_256x256.png" >/dev/null
sips -z 512 512   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_512x512.png" >/dev/null
sips -z 1024 1024 "${ICON_PNG}" --out "${ICONSET_DIR}/icon_512x512@2x.png" >/dev/null

ICNS_PATH="${WORK_DIR}/GerberKit.icns"
iconutil -c icns "${ICONSET_DIR}" -o "${ICNS_PATH}"

# 3. Assemble GerberKit.app bundle
APP_DIR="${WORK_DIR}/GerberKit.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "${UNIV_DIR}/gerberkit" "${APP_DIR}/Contents/MacOS/gerberkit"
chmod +x "${APP_DIR}/Contents/MacOS/gerberkit"
cp "${ICNS_PATH}" "${APP_DIR}/Contents/Resources/GerberKit.icns"
cp "${REPO_ROOT}/LICENSE" "${APP_DIR}/Contents/Resources/LICENSE"
cp "${REPO_ROOT}/crates/pcb-ui/assets/icons/LICENSE" "${APP_DIR}/Contents/Resources/LICENSE-LUCIDE"
cp "${REPO_ROOT}/README.md" "${APP_DIR}/Contents/Resources/README.md"
sed "s/__VERSION__/${VERSION}/g" "${SCRIPT_DIR}/Info.plist.template" > "${APP_DIR}/Contents/Info.plist"

# Future Apple Developer ID code signing & notarization hook:
# if [[ -n "${APPLE_DEVELOPER_ID:-}" ]]; then
#     codesign --deep --force --options runtime --sign "${APPLE_DEVELOPER_ID}" "${APP_DIR}"
# fi

# 4. Create Universal DMG installer
DMG_STAGE="${WORK_DIR}/dmg-stage"
mkdir -p "${DMG_STAGE}"
cp -R "${APP_DIR}" "${DMG_STAGE}/GerberKit.app"
ln -s /Applications "${DMG_STAGE}/Applications"

DMG_OUT="${DIST_DIR}/gerberkit-v${VERSION}-macos-universal.dmg"
# On macOS 15+ CI runners, Spotlight (mds) / XProtect can briefly lock the temporary
# volume created by hdiutil, causing "hdiutil: create failed - Resource busy".
# Using HFS+ and retrying with backoff reliably avoids this transient failure.
sync
DMG_CREATED=0
for attempt in 1 2 3 4 5; do
    rm -f "${DMG_OUT}"
    if hdiutil create \
        -volname "GerberKit v${VERSION}" \
        -srcfolder "${DMG_STAGE}" \
        -fs HFS+ \
        -ov \
        -format UDZO \
        "${DMG_OUT}"; then
        DMG_CREATED=1
        break
    fi
    echo "hdiutil create attempt ${attempt} failed; detaching stale mounts and retrying..." >&2
    hdiutil detach "/Volumes/GerberKit v${VERSION}" -force >/dev/null 2>&1 || true
    sleep $((attempt * 5))
done
if [[ "${DMG_CREATED}" -ne 1 ]]; then
    echo "hdiutil create failed after 5 attempts" >&2
    exit 1
fi

# Future DMG notarization hook:
# if [[ -n "${APPLE_NOTARY_PROFILE:-}" ]]; then
#     xcrun notarytool submit "${DMG_OUT}" --keychain-profile "${APPLE_NOTARY_PROFILE}" --wait
#     xcrun stapler staple "${DMG_OUT}"
# fi

# 5. Create Portable Desktop .zip (GerberKit.app + empty portable marker next to .app)
PORTABLE_NAME="gerberkit-v${VERSION}-macos-universal-portable"
PORTABLE_STAGE="${WORK_DIR}/${PORTABLE_NAME}"
mkdir -p "${PORTABLE_STAGE}"
cp -R "${APP_DIR}" "${PORTABLE_STAGE}/GerberKit.app"
: > "${PORTABLE_STAGE}/portable"
cp "${REPO_ROOT}/LICENSE" "${PORTABLE_STAGE}/LICENSE"
cp "${REPO_ROOT}/crates/pcb-ui/assets/icons/LICENSE" "${PORTABLE_STAGE}/LICENSE-LUCIDE"
cp "${REPO_ROOT}/README.md" "${PORTABLE_STAGE}/README.md"

ditto -c -k --sequesterRsrc --keepParent \
    "${PORTABLE_STAGE}" \
    "${DIST_DIR}/${PORTABLE_NAME}.zip"

# 6. Create Universal Standalone CLI .tar.gz
CLI_NAME="pcb-cli-v${VERSION}-macos-universal"
CLI_STAGE="${WORK_DIR}/${CLI_NAME}"
mkdir -p "${CLI_STAGE}"
cp "${UNIV_DIR}/pcb-cli" "${CLI_STAGE}/pcb-cli"
chmod +x "${CLI_STAGE}/pcb-cli"
cp "${REPO_ROOT}/LICENSE" "${CLI_STAGE}/LICENSE"
cp "${REPO_ROOT}/README.md" "${CLI_STAGE}/README.md"

tar -C "${WORK_DIR}" -czf "${DIST_DIR}/${CLI_NAME}.tar.gz" "${CLI_NAME}"

ls -lh "${DIST_DIR}"
