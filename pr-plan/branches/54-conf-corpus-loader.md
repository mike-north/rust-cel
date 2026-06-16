# PR 54 — conf-corpus-loader

- **Branch:** `pr/54-conf-corpus-loader`
- **Stacked on:** `pr/53-conf-runner-core`
- **Phase:** P10
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** -

## Scope
corpus/ decomposition: loader + bindings.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
