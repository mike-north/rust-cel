# PR 07 — stdlib

- **Branch:** `pr/07-stdlib`
- **Stacked on:** `pr/01-bootstrap`
- **Phase:** P1
- **Stack depth:** 1
- **Additional dependencies:** -
- **Estimated reviewable lines:** 308
- **Conformance cluster lit:** -

## Scope
src/stdlib.rs (LibrarySelection, StdLibSubset, Extension).

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
