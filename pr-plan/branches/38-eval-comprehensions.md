# PR 38 — eval-comprehensions

- **Branch:** `pr/38-eval-comprehensions`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** 15
- **Estimated reviewable lines:** 464
- **Conformance cluster lit:** macros

## Scope
comprehension/macro evaluation + eval_comprehensions_macros tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
