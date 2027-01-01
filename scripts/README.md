# Test Harness & Sample Acquisition Scripts

Because vendor evaluation kits and reference designs (Texas Instruments, Analog Devices, STMicroelectronics, etc.) are copyrighted third-party hardware packages, they are **not committed to this repository**. The entire `reference/` directory is `.gitignore`d, and integration tests that read `reference/samples/` skip gracefully when the files are absent.

This directory provides a reproducible way for contributors to download the exact same PCB manufacturing test harness (Gerber RS-274X/X2, Excellon drill, ODB++, IPC-2581, and IPC-D-356) tracked in [docs/SAMPLE_SOURCES.md](../docs/SAMPLE_SOURCES.md).

---

## Scripts Overview

| Script | Purpose |
| :--- | :--- |
| `ci.ps1` | Local 4-check CI gate (`cargo fmt --check`, `cargo clippy -D warnings`, `cargo doc -D warnings`, `cargo test --workspace`). |
| `capture_ui_screenshots.ps1` | Convenience wrapper around `gerberkit --capture-ui` for opt-in HiDPI visual QA screenshot capture (supports `-Wsl`, `-WslDistro`, `-WslSetup` to run headless Linux captures via WSL). |
| `capture_ui_screenshots.sh` | Native Linux / WSL headless wrapper around `gerberkit --capture-ui` (isolates `CARGO_TARGET_DIR` on ext4 under WSL and supports `--setup` to install Ubuntu/Debian + Rust prerequisites). |
| `fetch_samples.py` | Downloads vendor & open-source manufacturing `.zip` archives listed in [docs/SAMPLE_SOURCES.md](../docs/SAMPLE_SOURCES.md) into `reference/samples/eval-kits/`. |
| `repackage_samples.py` | Strips CAD binaries/PDFs/source code from raw eval kits and builds clean drag-and-drop manufacturing `.zip` packages under `reference/samples/packages/` (indexed in [docs/SAMPLE_PACKAGES.md](../docs/SAMPLE_PACKAGES.md)). |
| `extract_corpus_headers.py` | Extracts raw file listings and header snippets from `reference/samples/eval-kits/` into `reference/samples/_dossiers/` for independent ground-truth labeling of [tests/corpus/](../tests/README.md) manifests (without invoking `pcb-import`). |

---

## Prerequisites

* Python 3.10+
* `curl_cffi` (uses Chrome's TLS/HTTP2 stack so vendor CDNs do not falsely tarpit downloads):

```bash
pip install curl_cffi
```

---

## Quick Start

### 1. Public Open-Source / GitHub Samples (No Login Required)
The open-source hardware and format test-suite packages listed in Sections 2 and 3 of [docs/SAMPLE_SOURCES.md](../docs/SAMPLE_SOURCES.md) (`olimex_olinuxino.zip`, `beaglebone_black.zip`, `agni_samples.zip`, `delta_odbpp.zip`, `delta_gerber.zip`, `odb2kicad.zip`, `pcb_tools.zip`, etc.) can be downloaded directly from GitHub without any account.

### 2. Vendor Eval Kits (TI & Analog Devices)
Some Texas Instruments (`/lit/zip/`) and Analog Devices links require an active free account (**myTI** / **myAnalog**). To authenticate `fetch_samples.py` without storing credentials in the repo:

1. Log in to [ti.com](https://www.ti.com) and/or [analog.com](https://www.analog.com) in Chrome or Edge.
2. Export your session cookies in Netscape `cookies.txt` format (e.g. using the **"Get cookies.txt LOCALLY"** browser extension) into the gitignored `reference/samples/` folder:
   * `reference/samples/cookies_ti.txt`
   * `reference/samples/cookies_adi.txt`
3. Run the downloader:

```bash
# Download all direct .zip links tracked in docs/SAMPLE_SOURCES.md
python scripts/fetch_samples.py --vendor all

# Also scan TI/ADI product pages for rows that don't yet have a direct .zip link
python scripts/fetch_samples.py --vendor all --discover

# Download only one vendor without modifying docs/SAMPLE_SOURCES.md
python scripts/fetch_samples.py --vendor ti --no-update-md
```

4. *(Recommended)* Delete `reference/samples/cookies_*.txt` once downloads complete.

---

## Directory Layout

Downloaded raw archives are placed under `reference/samples/eval-kits/` and can be repackaged into clean, manufacturing-only drag-and-drop `.zip` files (Gerber/Drill/IPC-D-356 and standalone ODB++, stripping out CAD binaries, PDFs, and source code) via:

```bash
python scripts/repackage_samples.py
```

This produces clean drag-and-drop archives under `reference/samples/packages/` (indexed in [docs/SAMPLE_PACKAGES.md](../docs/SAMPLE_PACKAGES.md)), each containing a `_package_info.json` identifier:

```text
reference/samples/packages/
├── TI_GERBER_NCDRILL_LAUNCHXL-CC1352P_SWRC349.zip
├── TI_GERBER_NCDRILL_IPC356_SK-AM62B_SPRM860A.zip
├── TI_ODB_SK-AM62B_SPRM860A_*.zip
├── ADI_GERBER_NCDRILL_DC1900A.zip
├── OSHW_GERBER_NCDRILL_kicad_hackrf_one.zip
└── ...
```

---

## How the Manifest Works

[docs/SAMPLE_SOURCES.md](../docs/SAMPLE_SOURCES.md) is the single source of truth for the test harness:
* Every row records the **Board / Design ID**, **Product Page**, **Direct Download Link**, **Download Status & Local Filename**, and **Package Contents** (Gerber, Excellon drill, ODB++, IPC-2581, IPC-D-356, CAD, PDF, and nested `.zip` counts).
* Running `scripts/fetch_samples.py` automatically skips archives already cached locally, inspects both top-level and nested `.zip`/`.tgz` archives, and updates the status and contents columns in `docs/SAMPLE_SOURCES.md`.

---

## Extracting Corpus Dossiers

To generate compact header dossiers for independent ground-truth labeling of the corpus regression suite (see [tests/README.md](../tests/README.md)):

```bash
python scripts/extract_corpus_headers.py
```

This writes per-archive text summaries to `reference/samples/_dossiers/` without invoking `pcb-import`.
