# PR 19 — checker-overloads-a

- **Branch:** `pr/19-checker-overloads-a`
- **Stacked on:** `pr/06-decls`
- **Phase:** P4
- **Stack depth:** 2
- **Additional dependencies:** 18
- **Estimated reviewable lines:** ~530
- **Conformance cluster lit:** -

## Scope
src/checker/overloads.rs part 1.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
