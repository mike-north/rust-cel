# Full CEL Conformance Progress Scorecard

Date: 2026-05-27

This scorecard separates the loaded conformance pass rate from the broader
work required for a robust native CEL library. The loaded corpus can be fully
green while the implementation still has major architecture gaps.

## Current Quantified Baseline

| Measure | Current value | Evidence |
|---|---:|---|
| Loaded manifest cases passing | 2525 / 2525 | `cargo run -p xtask -- conformance-audit` |
| Upstream simple executable cases passing | 2454 / 2454 | Vendored `third_party/cel-spec/tests/simple/testdata` plus one zero-case `unknowns.textproto` file |
| Mined suite-format cases passing | 71 / 71 | `conformance/suite/testdata/mined_reference.textproto` |
| Manifest unsupported cases | 0 | `conformance/manifest.toml` audit |
| Manifest xfail cases | 0 | `conformance/manifest.toml` audit |
| Duplicate canonical mined cases | 0 | `xtask conformance-audit` duplicate-canonical check |
| In-process ConformanceService corpus coverage | 2525 / 2525 loaded cases | `conformance_service_runs_full_loaded_corpus` |
| Env config support matrix coverage | 13 / 13 `Environment` fields tracked | `cargo run -p xtask -- env-config-support` and `env_config_support_matrix.tsv` |
| Env config closed fields | 5 / 13 (38.5%) | `cargo run -p xtask -- conformance-progress` |
| Checked metadata coverage matrix | 18 categories tracked: 8 supported, 10 partial, 0 missing | `cargo run -p xtask -- checked-metadata-support` and `checked_metadata_support_matrix.tsv` |
| Checked metadata supported categories | 8 / 18 (44.4%) | `cargo run -p xtask -- conformance-progress` |
| Measured performance baselines | 0 archived baseline runs | Criterion bench target compiles, but no baseline artifact or threshold policy exists |

## Progress Axes Toward Full CEL

| Axis | Current state | Incremental progress metric |
|---|---|---|
| Corpus breadth | Upstream simple corpus and 71 mined suite-format cases are green. | Count suite-format cases imported from upstream-style fixtures and mined Go/Java/C++ language-neutral cases after duplicate-canonical audit. |
| Suite-format environment support | Supports declarations, container, imports, recognized extension metadata, default/no-stdlib metadata, stdlib macro disabling, per-name macro subsets, name-level and overload-specific stdlib function subsets, enabled macro-call-tracking and cross-type numeric comparison feature metadata, standard validator metadata, context variables, descriptor-backed message field and enum constant metadata, and descriptor-guided suite textproto/binary value decoding including enum labels plus repeated scalar fields in textproto and packed binary form. Other behavioral feature flags and advanced environment options still fail closed. | Track supported `env_config.proto` fields and subfields, with explicit unsupported reasons for each remaining field. |
| Checked AST fidelity | Service emits native-subset type maps, references, macro-call parse metadata, and many overload IDs. The matrix currently tracks 18 categories: 8 supported, 10 partial, and 0 missing. Full checker-owned metadata is not complete. | Track `CheckedExpr` reference-map/type-map categories covered by service tests versus remaining partial categories: checker-owned macro metadata, descriptor-provider-backed field types, and full overload resolution. |
| Protobuf provider | Protobuf-tagged corpus cases pass through descriptor-free and fixture-scoped bridges, plus a small descriptor-guided suite textproto/binary value decoding path for scalar, enum-label, repeated scalar, map including enum-label and fixed-width values, nested, and packed repeated scalar fields. | Count descriptor-backed provider cases that use real FileDescriptorSet/type-provider data instead of conformance-specific object adapters. |
| Runtime semantics | Core values, errors, unknowns, macros, extensions, and fixture-shaped protobuf values pass the loaded corpus. Cost limits, reusable evaluation state, and complete host-function dispatch are missing. | Track runtime capability tests for unknown/partial activation, cost limits, function registry dispatch, and planned evaluator behavior. |
| ConformanceService compatibility | In-process service-shaped parse/check/eval covers all loaded cases. No upstream-driver-compatible process/service target exists yet. | Add a cross-process ConformanceService binary and run upstream-style drivers against it. |
| Performance readiness | Benchmark workloads compile and are smoke-tested, but no numbers are accepted. | Archive baseline Criterion results and define regression thresholds before evaluator rewrites. |

## Near-Term Measurement Targets

1. Use `cargo run -p xtask -- conformance-progress` as the generated status
   snapshot before and after each slice.
2. Keep `cargo run -p xtask -- conformance-audit` at zero drift while adding
   new suite-format and mined-reference cases.
3. Maintain the `env_config` support matrix so every `Environment` field has a
   current support status and remaining-gap note.
4. Use the checked-metadata coverage table to drive macro metadata,
   descriptor-provider, and overload-resolution slices.
5. Add descriptor-backed protobuf provider cases that do not depend on
   conformance-specific `TestAllTypes` shortcuts.
6. Run and archive initial Criterion baselines, then set performance regression
   thresholds.
