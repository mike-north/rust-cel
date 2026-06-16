# PR 67 — xtask-diff-tagged

- **Branch:** `pr/67-xtask-diff-tagged`
- **Stacked on:** `pr/64-xtask-main`
- **Phase:** P9
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** -

## Scope
xtask diff/tagged.rs.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
