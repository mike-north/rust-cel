# PR 22 — checker-infer-b

- **Branch:** `pr/22-checker-infer-b`
- **Stacked on:** `pr/21-checker-infer-a`
- **Phase:** P4
- **Stack depth:** 4
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** type_deduction

## Scope
src/checker/infer.rs part 2 + checker_type_deduction tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
