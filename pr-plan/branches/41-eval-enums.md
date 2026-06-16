# PR 41 — eval-enums

- **Branch:** `pr/41-eval-enums`
- **Stacked on:** `pr/39-eval-message`
- **Phase:** P6
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~360
- **Conformance cluster lit:** enums

## Scope
enum adaptation (legacy/strong).

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
