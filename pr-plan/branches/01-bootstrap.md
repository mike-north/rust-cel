# PR 01 — bootstrap

- **Branch:** `pr/01-bootstrap`
- **Stacked on:** `claude/upbeat-faraday-oxf2ux`
- **Phase:** P0
- **Stack depth:** 0
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~120
- **Conformance cluster lit:** seed

## Scope
Workspace Cargo.toml, rust-toolchain, .gitignore, deny.toml, LICENSE, 4 CI workflows, scripts/pr-size.sh, empty cel crate. Conformance seed: vendor third_party/cel-spec + conformance/** testdata + manifest with every case unsupported + thin loader/runner reporting N skipped.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
