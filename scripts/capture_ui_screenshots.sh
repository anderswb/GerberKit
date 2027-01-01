#!/usr/bin/env bash
# Captures headless Dark & Light theme UI screenshots of GerberKit on Linux / WSL.
# Usage:
#   ./scripts/capture_ui_screenshots.sh --out-dir ui_screenshots/linux --filter welcome --theme dark
#   ./scripts/capture_ui_screenshots.sh --setup --out-dir ui_screenshots/linux --filter import,settings

set -euo pipefail

OUT_DIR="ui_screenshots"
BOARD=""
DIFF_NEW=""
THEME=""
FILTER=""
OFFLINE=0
SETUP=0

usage() {
    cat <<'EOF'
Usage: scripts/capture_ui_screenshots.sh [OPTIONS]

Options:
  --out-dir <dir>     Output directory (default: ui_screenshots)
  --board <path>      Optional board directory/ZIP override
  --diff-new <path>   Optional second board directory/ZIP for diff views
  --theme <theme>     dark or light (default: both)
  --filter <csv>      Comma-separated case-insensitive substring filter
  --offline           Pass --offline to cargo
  --setup             Install required Ubuntu/Debian packages and Rust toolchain if missing
  -h, --help          Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --out-dir)
            OUT_DIR="$2"
            shift 2
            ;;
        --board)
            BOARD="$2"
            shift 2
            ;;
        --diff-new)
            DIFF_NEW="$2"
            shift 2
            ;;
        --theme)
            THEME="$2"
            if [[ "$THEME" != "dark" && "$THEME" != "light" ]]; then
                echo "Error: --theme must be 'dark' or 'light' (got '$THEME')" >&2
                exit 2
            fi
            shift 2
            ;;
        --filter)
            FILTER="$2"
            shift 2
            ;;
        --offline)
            OFFLINE=1
            shift
            ;;
        --setup)
            SETUP=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

# Load rustup environment if installed in the default location.
if [[ -f "$HOME/.cargo/env" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
fi

run_apt_setup() {
    local apt_prefix=()
    if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
        apt_prefix=(sudo)
    fi

    echo "Installing Linux build, GTK/X11/Wayland, and software Vulkan packages..."
    "${apt_prefix[@]}" env DEBIAN_FRONTEND=noninteractive apt-get update
    "${apt_prefix[@]}" env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        pkg-config \
        libgtk-3-dev \
        libxkbcommon-dev \
        libwayland-dev \
        libasound2-dev \
        libxcb-render0-dev \
        libxcb-shape0-dev \
        libxcb-xfixes0-dev \
        libvulkan1 \
        mesa-vulkan-drivers

    if ! command -v cargo >/dev/null 2>&1; then
        echo "Installing Rust stable toolchain via rustup..."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
        # shellcheck disable=SC1091
        source "$HOME/.cargo/env"
    fi
}

if [[ "$SETUP" -eq 1 ]]; then
    run_apt_setup
fi

missing=()
command -v cargo >/dev/null 2>&1 || missing+=("cargo (rustup)")
command -v cc >/dev/null 2>&1 || missing+=("cc (build-essential)")
command -v pkg-config >/dev/null 2>&1 || missing+=("pkg-config")
if [[ ! -d /usr/share/vulkan/icd.d ]] || ! ls /usr/share/vulkan/icd.d/*lvp* >/dev/null 2>&1; then
    missing+=("mesa-vulkan-drivers (lavapipe software Vulkan)")
fi

if [[ "${#missing[@]}" -gt 0 ]]; then
    echo "Missing Linux prerequisites for headless capture: ${missing[*]}" >&2
    echo "Re-run with --setup (or -WslSetup from PowerShell) to install them automatically." >&2
    exit 1
fi

# When running inside WSL against a Windows-mounted repo (/mnt/*), keep Linux build
# artifacts on the native Linux filesystem so they are fast and never collide with
# Windows MSVC artifacts in target/.
if grep -qi microsoft /proc/version 2>/dev/null && [[ "$REPO_ROOT" == /mnt/* ]]; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/gerberkit-target}"
fi

# Prefer software Vulkan (lavapipe) if no hardware Vulkan ICD is available; wgpu also
# falls back automatically via force_fallback_adapter in HeadlessUiContext.
cargo_args=(run -p pcb-ui)
if [[ "$OFFLINE" -eq 1 ]]; then
    cargo_args+=(--offline)
fi
cargo_args+=(-- --capture-ui "$OUT_DIR")

if [[ -n "$BOARD" ]]; then
    cargo_args+=(--board "$BOARD")
fi
if [[ -n "$DIFF_NEW" ]]; then
    cargo_args+=(--diff-new "$DIFF_NEW")
fi
if [[ -n "$THEME" ]]; then
    cargo_args+=(--theme "$THEME")
fi
if [[ -n "$FILTER" ]]; then
    cargo_args+=(--filter "$FILTER")
fi

echo "Capturing GerberKit Linux UI screenshots into '$OUT_DIR'..."
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
    echo "  CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
fi
cargo "${cargo_args[@]}"

echo "Done! Open '$OUT_DIR/index.html' (or '$OUT_DIR/README.md') to browse screenshots under '$OUT_DIR/dark' and '$OUT_DIR/light'."
