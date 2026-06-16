# PR 13 — parser-recovery

- **Branch:** `pr/13-parser-recovery`
- **Stacked on:** `pr/12-parser-expr`
- **Phase:** P2
- **Stack depth:** 4
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~470
- **Conformance cluster lit:** parser

## Scope
error recovery + diagnostics tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
