# PR 64 — xtask-main

- **Branch:** `pr/64-xtask-main`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P9
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~460
- **Conformance cluster lit:** -

## Scope
xtask main + diff/celgo.rs (compiles on eval scaffold; full diffs need feature PRs).

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
