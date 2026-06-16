# PR 31 — eval-arithmetic

- **Branch:** `pr/31-eval-arithmetic`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~520
- **Conformance cluster lit:** integer_math,fp_math

## Scope
arithmetic with overflow/error semantics.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
