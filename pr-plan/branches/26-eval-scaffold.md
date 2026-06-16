# PR 26 — eval-scaffold

- **Branch:** `pr/26-eval-scaffold`
- **Stacked on:** `pr/25-plan-planner`
- **Phase:** P6
- **Stack depth:** 4
- **Additional dependencies:** 08,04,06
- **Estimated reviewable lines:** ~520
- **Conformance cluster lit:** -

## Scope
EvalContext/EvalResult/Activation/EvalOptions + dispatch skeleton; unimplemented arms return CEL unsupported errors.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
