# Corpus Ground-Truth Manifests (`tests/corpus/`)

This directory stores data-driven JSON expectation manifests (`tests/corpus/{adi,oshw,ti}/*.json`) used to verify `pcb-import` against real-world PCB manufacturing packages (Texas Instruments, Analog Devices, and open-source hardware designs).

The full specification lives in [docs/CORPUS_TEST_SPEC.md](../docs/CORPUS_TEST_SPEC.md).

## Where the Sample Archives Live

Copyrighted vendor evaluation kits and third-party manufacturing archives are **not committed** to Git. They live locally under the gitignored `reference/samples/` directory and can be reproduced with the scripts documented in [scripts/README.md](../scripts/README.md).

Integration tests that read `reference/samples/` skip gracefully when a local archive is absent.

## Manifest Status Lifecycle

Each JSON file under `tests/corpus/` carries a `status` field:

- **`agent_labeled`** — Independently labeled from raw archive headers (without running `pcb-import`) to expose real importer blind spots.
- **`verified`** — Confirmed passing against `pcb-import` and enforced by `cargo test -p pcb-import --test corpus`.
- **`xfail`** — Known importer limitation tracked for a future fix.

## How the Pieces Fit Together

- **`scripts/extract_corpus_headers.py`** — Extracts raw file listings and header snippets from `reference/samples/eval-kits/` into `reference/samples/_dossiers/` for independent labeling.
- **`crates/pcb-import/src/corpus.rs`** — Manifest schema, verifier, and reporting engine.
- **`crates/pcb-import/examples/corpus_runner.rs`** — CLI triage & verification runner over `tests/corpus/`.
- **`crates/pcb-import/tests/corpus.rs`** — Cargo integration test enforcing all `verified` manifests.

## Common Commands

```powershell
# 1. Extract raw headers from local eval-kit archives into reference/samples/_dossiers/
python scripts/extract_corpus_headers.py

# 2. Verify all manifests (including agent_labeled) via the CLI runner
cargo run -p pcb-import --example corpus_runner -- --verify --include-agent-labeled

# 3. Run the Cargo regression test suite (enforces verified manifests; skips missing local archives)
cargo test -p pcb-import --test corpus
```
