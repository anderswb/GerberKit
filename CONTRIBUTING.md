# Contributing to GerberKit

Thank you for your interest in contributing to **GerberKit**! Contributions of all kinds — bug reports, anonymized CAM edge-case test fixtures, parser improvements, GPU shader fixes, documentation updates, and feature implementations — are welcome.

---

## Development Setup

### Prerequisites

- **Rust `1.95+`** (Edition `2024`) via [rustup](https://rustup.rs/)
- **Windows:** Visual Studio 2022 Build Tools (Desktop development with C++ / MSVC linker + Windows SDK)
- **Linux (Ubuntu / Debian):** System libraries required by `eframe`, `wgpu`, and `rfd`:
  ```bash
  sudo apt-get update
  sudo apt-get install -y pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev libasound2-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
  ```
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)

### Building & Running

```bash
# Run all workspace tests
cargo test --workspace

# Run the desktop application
cargo run --bin gerberkit
```

> **Tip:** Debug builds keep geometry, tessellation, and `wgpu` crates at `opt-level = 2` (configured in `Cargo.toml`) so interactive performance remains fast during development.

---

## Code Quality Checks

Before opening a pull request, make sure every check below passes cleanly:

```bash
# 1. Formatting
cargo fmt --all -- --check

# 2. Linting (zero warnings)
cargo clippy --workspace --all-targets -- -D warnings

# 3. Documentation (zero broken intra-doc links or doc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# 4. Full test suite
cargo test --workspace
```

---

## Architecture & Guidelines

Before making substantial changes, please review:

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — Crate boundaries, geometry/rendering invariants, and design principles
- [AGENTS.md](AGENTS.md) — Engineering invariants, parser semantics, GPU rendering constraints, and test conventions

Key architectural rules:

1. **Strict crate layering:** `pcb-import` parsers never depend on `wgpu`; all formats normalize into `pcb-ir`. Shared 2D geometry (`i128` predicates, `i_overlay` normalization, `rstar` spatial indices, snapping, distance queries) lives in `pcb-geom`.
2. **Integer nanometer precision:** Store world coordinates in `i64` nanometers (`1 nm` resolution). Rebase contours relative to their local bounding-box center before passing `i32` coordinates to `i_overlay`.
3. **No `unsafe` code:** The workspace keeps `unsafe_code = "warn"` (and currently contains zero `unsafe` blocks).
4. **GPU compatibility:** If you modify WGSL shaders or `wgpu` pipelines in `pcb-render`, verify across available backends (Vulkan, DX12, Metal) and avoid driver-fragile constructs (e.g., `@builtin(sample_mask)`).
5. **No copyrighted vendor fixtures in Git:** Never commit third-party vendor archives or Ucamco specs into `reference/` (which is gitignored). Write minimal, self-contained synthetic unit tests for parser/geometry bug fixes.

---

## Reproducing the Corpus Test Harness (Optional)

The repository includes data-driven corpus manifests in [tests/corpus/](tests/README.md) that validate `pcb-import` against real-world public EVM and open-source hardware designs. Integration tests skip gracefully when `reference/` is absent. To reproduce the local sample corpus, follow [scripts/README.md](scripts/README.md).

---

## Pull Request Process

1. Fork the repository and create a focused feature or bugfix branch from `main`.
2. Include unit tests for any new parser behavior, geometry fix, or regression.
3. Ensure all checks in [Code Quality Checks](#code-quality-checks) pass.
4. Open a pull request with a clear description of the motivation, approach, and any visual/GPU changes.

---

## License

By contributing to GerberKit, you agree that your contributions will be licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)** — see [LICENSE](LICENSE) for details.
