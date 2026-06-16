# PR 20 — checker-overloads-b

- **Branch:** `pr/20-checker-overloads-b`
- **Stacked on:** `pr/19-checker-overloads-a`
- **Phase:** P4
- **Stack depth:** 3
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~530
- **Conformance cluster lit:** -

## Scope
src/checker/overloads.rs part 2.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
