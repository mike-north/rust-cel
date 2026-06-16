# PR 40 — eval-wkt

- **Branch:** `pr/40-eval-wkt`
- **Stacked on:** `pr/39-eval-message`
- **Phase:** P6
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~520
- **Conformance cluster lit:** wrappers

## Scope
well-known-type adaptation.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
