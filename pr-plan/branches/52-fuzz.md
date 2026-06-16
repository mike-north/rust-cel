# PR 52 — fuzz

- **Branch:** `pr/52-fuzz`
- **Stacked on:** `pr/13-parser-recovery`
- **Phase:** P8
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** 38
- **Conformance cluster lit:** -

## Scope
fuzz targets (parse, etc.).

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
