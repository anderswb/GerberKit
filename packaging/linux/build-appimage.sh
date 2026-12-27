#!/usr/bin/env bash
set -euo pipefail

# Build portable Linux AppImage for GerberKit (x86_64).
# Usage: packaging/linux/build-appimage.sh <version> [bin_dir] [dist_dir]

VERSION="${1:?Usage: build-appimage.sh <version> [bin_dir] [dist_dir]}"
VERSION="${VERSION#v}"
BIN_DIR="${2:-target/x86_64-unknown-linux-gnu/release}"
DIST_DIR="${3:-dist}"

# Pinned appimagetool release (verified by SHA-256)
APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

if [[ ! -f "${BIN_DIR}/gerberkit" ]]; then
    echo "Missing Linux binary: ${BIN_DIR}/gerberkit" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

APPDIR="${WORK_DIR}/GerberKit.AppDir"
mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
    "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
    "${APPDIR}/usr/share/doc/gerberkit"

install -m 0755 "${BIN_DIR}/gerberkit" "${APPDIR}/usr/bin/gerberkit"
install -m 0644 "${SCRIPT_DIR}/gerberkit.desktop" "${APPDIR}/gerberkit.desktop"
install -m 0644 "${SCRIPT_DIR}/gerberkit.desktop" "${APPDIR}/usr/share/applications/gerberkit.desktop"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon-256.png" "${APPDIR}/gerberkit.png"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon-256.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/gerberkit.png"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/gerberkit.svg"
install -m 0644 "${REPO_ROOT}/LICENSE" "${APPDIR}/usr/share/doc/gerberkit/LICENSE"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/icons/LICENSE" "${APPDIR}/usr/share/doc/gerberkit/LICENSE-LUCIDE"
install -m 0644 "${REPO_ROOT}/README.md" "${APPDIR}/usr/share/doc/gerberkit/README.md"

# Keep host GPU/system drivers (libc, libGL, libvulkan, libwayland, libX11) unbundled.
cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "${HERE}/usr/bin/gerberkit" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

APPIMAGETOOL_BIN="${APPIMAGETOOL:-}"
if [[ -z "${APPIMAGETOOL_BIN}" ]]; then
    APPIMAGETOOL_BIN="${WORK_DIR}/appimagetool-x86_64.AppImage"
    curl -fsSL -o "${APPIMAGETOOL_BIN}" "${APPIMAGETOOL_URL}"
    echo "${APPIMAGETOOL_SHA256}  ${APPIMAGETOOL_BIN}" | sha256sum -c -
    chmod +x "${APPIMAGETOOL_BIN}"
fi

mkdir -p "${DIST_DIR}"
OUT_APPIMAGE="${DIST_DIR}/gerberkit-v${VERSION}-x86_64-linux.AppImage"

ARCH=x86_64 "${APPIMAGETOOL_BIN}" --appimage-extract-and-run "${APPDIR}" "${OUT_APPIMAGE}"
chmod +x "${OUT_APPIMAGE}"
ls -lh "${OUT_APPIMAGE}"
