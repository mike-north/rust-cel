# PR 34 — eval-math-ext

- **Branch:** `pr/34-eval-math-ext`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** 169
- **Conformance cluster lit:** math_ext

## Scope
eval/math_ext.rs.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
