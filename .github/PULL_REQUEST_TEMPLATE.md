## Summary

<!-- Describe what this pull request changes and why. -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor / performance improvement
- [ ] Documentation / repository maintenance

## Verification Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` passes
- [ ] `cargo test --workspace` passes
- [ ] Added or updated unit tests for parser/geometry/UI changes
- [ ] No private/copyrighted files or `reference/` artifacts included
- [ ] Updated relevant documentation (`docs/`, `README.md`, `CHANGELOG.md`) if needed
