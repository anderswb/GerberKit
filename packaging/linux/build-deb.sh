#!/usr/bin/env bash
set -euo pipefail

# Build Debian/Ubuntu .deb package for GerberKit (desktop + pcb-cli).
# Usage: packaging/linux/build-deb.sh <version> [bin_dir] [dist_dir]

VERSION="${1:?Usage: build-deb.sh <version> [bin_dir] [dist_dir]}"
VERSION="${VERSION#v}"
BIN_DIR="${2:-target/x86_64-unknown-linux-gnu/release}"
DIST_DIR="${3:-dist}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

for bin in gerberkit pcb-cli; do
    if [[ ! -f "${BIN_DIR}/${bin}" ]]; then
        echo "Missing Linux binary: ${BIN_DIR}/${bin}" >&2
        exit 1
    fi
done

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

PKG_DIR="${WORK_DIR}/gerberkit_${VERSION}_amd64"
mkdir -p \
    "${PKG_DIR}/DEBIAN" \
    "${PKG_DIR}/usr/bin" \
    "${PKG_DIR}/usr/share/applications" \
    "${PKG_DIR}/usr/share/mime/packages" \
    "${PKG_DIR}/usr/share/icons/hicolor/256x256/apps" \
    "${PKG_DIR}/usr/share/icons/hicolor/scalable/apps" \
    "${PKG_DIR}/usr/share/doc/gerberkit"

install -m 0755 "${BIN_DIR}/gerberkit" "${PKG_DIR}/usr/bin/gerberkit"
install -m 0755 "${BIN_DIR}/pcb-cli" "${PKG_DIR}/usr/bin/pcb-cli"
install -m 0644 "${SCRIPT_DIR}/gerberkit.desktop" "${PKG_DIR}/usr/share/applications/gerberkit.desktop"
install -m 0644 "${SCRIPT_DIR}/gerberkit-mime.xml" "${PKG_DIR}/usr/share/mime/packages/gerberkit.xml"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon-256.png" "${PKG_DIR}/usr/share/icons/hicolor/256x256/apps/gerberkit.png"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon.svg" "${PKG_DIR}/usr/share/icons/hicolor/scalable/apps/gerberkit.svg"
install -m 0644 "${REPO_ROOT}/LICENSE" "${PKG_DIR}/usr/share/doc/gerberkit/LICENSE"
install -m 0644 "${REPO_ROOT}/crates/pcb-ui/assets/icons/LICENSE" "${PKG_DIR}/usr/share/doc/gerberkit/LICENSE-LUCIDE"
install -m 0644 "${REPO_ROOT}/README.md" "${PKG_DIR}/usr/share/doc/gerberkit/README.md"

INSTALLED_SIZE="$(du -sk "${PKG_DIR}/usr" | awk '{print $1}')"

cat > "${PKG_DIR}/DEBIAN/control" <<EOF
Package: gerberkit
Version: ${VERSION}
Section: electronics
Priority: optional
Architecture: amd64
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Anders Brandt <anderswb@gmail.com>
Homepage: https://abrandtconsult.dk/gerberkit/
Depends: libgtk-3-0, libxkbcommon0, libwayland-client0, libxcb-render0, libxcb-shape0, libxcb-xfixes0, libasound2
Recommends: mesa-vulkan-drivers | vulkan-icd
Description: High-speed PCB CAM viewer, DRC checker, and revision diff tool
 GerberKit is a native GPU-accelerated Gerber RS-274X/X2/X3, Excellon/XNC,
 and IPC-D-356 CAM viewer with Pre-Flight audit, geometric DRC, vector XOR
 revision diff, and headless pcb-cli CI/CD automation.
EOF

cat > "${PKG_DIR}/DEBIAN/postinst" <<'EOF'
#!/usr/bin/env bash
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database /usr/share/mime >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "${PKG_DIR}/DEBIAN/postinst"

cat > "${PKG_DIR}/DEBIAN/postrm" <<'EOF'
#!/usr/bin/env bash
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database /usr/share/mime >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "${PKG_DIR}/DEBIAN/postrm"

mkdir -p "${DIST_DIR}"
dpkg-deb --build --root-owner-group "${PKG_DIR}" "${DIST_DIR}/gerberkit_${VERSION}_amd64.deb"
ls -lh "${DIST_DIR}/gerberkit_${VERSION}_amd64.deb"
