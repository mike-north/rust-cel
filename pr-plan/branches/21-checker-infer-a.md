# PR 21 — checker-infer-a

- **Branch:** `pr/21-checker-infer-a`
- **Stacked on:** `pr/19-checker-overloads-a`
- **Phase:** P4
- **Stack depth:** 3
- **Additional dependencies:** 18
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** type_deduction

## Scope
src/checker/infer.rs part 1.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
