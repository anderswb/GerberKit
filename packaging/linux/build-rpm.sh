#!/usr/bin/env bash
set -euo pipefail

# Build Fedora/RHEL/openSUSE .rpm package for GerberKit (desktop + pcb-cli).
# Usage: packaging/linux/build-rpm.sh <version> [bin_dir] [dist_dir]

VERSION="${1:?Usage: build-rpm.sh <version> [bin_dir] [dist_dir]}"
VERSION="${VERSION#v}"
RPM_VERSION="${VERSION//-/_}"
BIN_DIR="${2:-target/x86_64-unknown-linux-gnu/release}"
DIST_DIR="${3:-dist}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
BIN_DIR_ABS="$(cd "${BIN_DIR}" && pwd)"

for bin in gerberkit pcb-cli; do
    if [[ ! -f "${BIN_DIR_ABS}/${bin}" ]]; then
        echo "Missing Linux binary: ${BIN_DIR_ABS}/${bin}" >&2
        exit 1
    fi
done

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

mkdir -p "${WORK_DIR}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

SPEC_FILE="${WORK_DIR}/SPECS/gerberkit.spec"
cat > "${SPEC_FILE}" <<EOF
Name:           gerberkit
Version:        ${RPM_VERSION}
Release:        1
Summary:        High-speed PCB CAM viewer, DRC checker, and revision diff tool
License:        AGPL-3.0-only
URL:            https://abrandtconsult.dk/gerberkit/
AutoReqProv:    no
Requires:       gtk3, libxkbcommon, wayland-client, libxcb, alsa-lib

%define _build_id_links none

%description
GerberKit is a native GPU-accelerated Gerber RS-274X/X2/X3, Excellon/XNC,
and IPC-D-356 CAM viewer with Pre-Flight audit, geometric DRC, vector XOR
revision diff, and headless pcb-cli CI/CD automation.

%install
install -Dm0755 "${BIN_DIR_ABS}/gerberkit" "%{buildroot}/usr/bin/gerberkit"
install -Dm0755 "${BIN_DIR_ABS}/pcb-cli" "%{buildroot}/usr/bin/pcb-cli"
install -Dm0644 "${SCRIPT_DIR}/gerberkit.desktop" "%{buildroot}/usr/share/applications/gerberkit.desktop"
install -Dm0644 "${SCRIPT_DIR}/gerberkit-mime.xml" "%{buildroot}/usr/share/mime/packages/gerberkit.xml"
install -Dm0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon-256.png" "%{buildroot}/usr/share/icons/hicolor/256x256/apps/gerberkit.png"
install -Dm0644 "${REPO_ROOT}/crates/pcb-ui/assets/gerberkit-icon.svg" "%{buildroot}/usr/share/icons/hicolor/scalable/apps/gerberkit.svg"
install -Dm0644 "${REPO_ROOT}/LICENSE" "%{buildroot}/usr/share/doc/gerberkit/LICENSE"
install -Dm0644 "${REPO_ROOT}/crates/pcb-ui/assets/icons/LICENSE" "%{buildroot}/usr/share/doc/gerberkit/LICENSE-LUCIDE"
install -Dm0644 "${REPO_ROOT}/README.md" "%{buildroot}/usr/share/doc/gerberkit/README.md"

%post
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database /usr/share/mime >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

%postun
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
    update-mime-database /usr/share/mime >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

%files
/usr/bin/gerberkit
/usr/bin/pcb-cli
/usr/share/applications/gerberkit.desktop
/usr/share/mime/packages/gerberkit.xml
/usr/share/icons/hicolor/256x256/apps/gerberkit.png
/usr/share/icons/hicolor/scalable/apps/gerberkit.svg
/usr/share/doc/gerberkit/LICENSE
/usr/share/doc/gerberkit/LICENSE-LUCIDE
/usr/share/doc/gerberkit/README.md
EOF

rpmbuild -bb --define "_topdir ${WORK_DIR}" --target x86_64 "${SPEC_FILE}"

mkdir -p "${DIST_DIR}"
BUILT_RPM="${WORK_DIR}/RPMS/x86_64/gerberkit-${RPM_VERSION}-1.x86_64.rpm"
OUT_RPM="${DIST_DIR}/gerberkit-${VERSION}-1.x86_64.rpm"
cp "${BUILT_RPM}" "${OUT_RPM}"
ls -lh "${OUT_RPM}"
