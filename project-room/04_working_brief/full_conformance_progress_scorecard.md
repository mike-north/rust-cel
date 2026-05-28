# Full CEL Conformance Progress Scorecard

Date: 2026-05-28

This scorecard separates the loaded conformance pass rate from the broader
work required for a robust native CEL library. The loaded corpus can be fully
green while the implementation still has major architecture gaps.

## Current Quantified Baseline

| Measure | Current value | Evidence |
|---|---:|---|
| Loaded manifest cases passing | 2791 / 2791 | `cargo run -p xtask -- conformance-audit` |
| Upstream simple executable cases passing | 2454 / 2454 | Vendored `third_party/cel-spec/tests/simple/testdata` plus one zero-case `unknowns.textproto` file |
| Mined suite-format cases passing | 337 / 337 | `conformance/suite/testdata/mined_reference.textproto` |
| Manifest unsupported cases | 0 | `conformance/manifest.toml` audit |
| Manifest xfail cases | 0 | `conformance/manifest.toml` audit |
| Duplicate canonical mined cases | 0 | `xtask conformance-audit` duplicate-canonical check |
| In-process ConformanceService corpus coverage | 2791 / 2791 loaded cases | `conformance_service_runs_full_loaded_corpus` |
| Env config support matrix coverage | 13 / 13 `Environment` fields tracked | `cargo run -p xtask -- env-config-support` and `env_config_support_matrix.tsv` |
| Env config closed fields | 8 / 13 (61.5%) | `cargo run -p xtask -- conformance-progress` |
| Checked metadata coverage matrix | 18 categories tracked: 12 supported, 6 partial, 0 missing | `cargo run -p xtask -- checked-metadata-support` and `checked_metadata_support_matrix.tsv` |
| Checked metadata supported categories | 12 / 18 (66.7%) | `cargo run -p xtask -- conformance-progress` |
| Measured performance baselines | 2 archived baseline runs | Accepted local Criterion baselines and review threshold policy are archived in `crates/cel/benches/baselines/` |
| Broad full-conformance roadmap milestones closed | 1 / 9 (11.1%) | `cargo run -p xtask -- conformance-progress` `roadmap_milestones_closed` |
| Incremental completion slices closed | 13 / 32 (40.6%) | `cargo run -p xtask -- conformance-progress` `completion_slices_closed` and `cargo run -p xtask -- full-conformance-slices` |

## Machine-Readable Full-Conformance Axes

`cargo run -p xtask -- conformance-progress` now emits these axes as a stable
section. A `closed` axis is a regression gate that must stay closed. An `open`
axis is a measurable remaining gap. These axes are intentionally not averaged
into one percentage because the denominators measure different kinds of work.

| Axis | Current | State | What moves it |
|---|---:|---|---|
| Loaded corpus regression gate | 2791 / 2791 (100.0%) | Closed | Keep every admitted case passing while broadening the admitted corpus. |
| Suite environment schema | 8 / 13 (61.5%) | Open | Convert partial `Environment` fields to supported or metadata-only with tests and gap notes. |
| Checked AST metadata | 12 / 18 (66.7%) | Open | Move checked metadata categories from partial to supported through service tests and checker implementation. |
| Performance baseline archive gate | 1 / 1 (100.0%) | Closed | Keep an accepted Criterion baseline result set and review threshold policy available for regression comparisons. |
| Tracked roadmap milestones | 1 / 9 (11.1%) | Open | Close high-level implementation milestones for environment schema, checked metadata, descriptor-backed protobuf, overload dispatch, upstream service compatibility, performance gates, resource controls, and partial-eval/tracing support. |

## Full-Conformance Milestone Denominator

`roadmap_milestones_closed` is intentionally conservative. It counts only
high-level milestones whose current status is `supported` or
`metadata_only`; partial milestones remain open even when many fixture-scoped
cases pass. The current support split is:

| Status | Count |
|---|---:|
| `supported` | 1 |
| `partial` | 8 |
| `metadata_only` | 0 |
| `missing` | 0 |
| Total | 9 |

The open milestone rows emitted by `cargo run -p xtask -- conformance-progress`
are:

| Milestone | Status | Completion signal | Next measurement |
|---|---|---|---|
| Suite environment schema | Partial | Every `Environment` field is supported, fail-closed with complete validation, or documented as non-semantic metadata. | Move partial `env_config` rows to supported or metadata-only through suite-format tests. |
| Checked AST metadata | Partial | `CheckedExpr` type maps, reference maps, overload IDs, macro metadata, and source info match CEL proto expectations for the supported language surface. | Promote one partial checked-metadata row at a time with service-level assertions. |
| Descriptor-backed protobuf provider | Partial | General descriptor/type provider supports protobuf messages, enums, field presence, wrappers, `Any`, `Struct`/`ListValue`, extensions, and host objects. | Add descriptor-provider cases that do not depend on `TestAllTypes` fixture shortcuts. |
| Typed overload dispatch | Partial | Checker-owned overload resolution feeds deterministic typed builtin, extension, and host-function dispatch. | Replace one hard-coded function family with a typed overload registry slice. |
| Upstream-driver ConformanceService | Partial | A cross-process `ConformanceService` target can be exercised by upstream-style drivers. | Replace the stdio smoke harness with an upstream-driver-compatible network transport or driver adapter. |
| Performance regression gate | Partial | Automated threshold enforcement protects parse, check, compile, eval, allocation, and protobuf-heavy workloads. | Broaden allocation-sensitive and protobuf-heavy benchmark workloads. |
| Runtime resource controls | Partial | Evaluation exposes cost, cancellation, and bounded-comprehension controls compatible with CEL safety expectations. | Add explicit cost accounting and service-level wiring for runtime limits. |
| Partial eval, residuals, and tracing | Partial | Partial activation, attribute-pattern unknowns, residual/prune support, and evaluation tracing are available over stable expression IDs. | Add residual/prune behavior, evaluation tracing, descriptor-backed attribute paths, and service-level stable-ID coverage. |

## Incremental Completion Slice Denominator

`completion_slices_closed` is the finer-grained progress denominator for plan
mode. It is intentionally not a claim that the project is 40.6% semantically
conformant; it says that 13 of the 32 tracked implementation slices are closed
well enough to become regression gates, with 17 more slices now partially
implemented and 2 still missing.

| Status | Count |
|---|---:|
| `supported` | 13 |
| `partial` | 17 |
| `missing` | 2 |
| Total | 32 |

The highest-leverage missing slices are:

| Axis | Missing slice | Completion signal |
|---|---|---|
| Upstream-driver ConformanceService | `upstream_driver_transport` | An upstream-style conformance driver can invoke the Rust service over a compatible transport. |
| Partial eval, residuals, and tracing | `residual_prune_and_trace_outputs` | Partial evaluation can return residual/pruned expressions and evaluation traces over stable expression IDs. |

## Progress Axes Toward Full CEL

| Axis | Current state | Incremental progress metric |
|---|---|---|
| Corpus breadth | Upstream simple corpus and 337 mined suite-format cases are green, including the mined strings-library v0 receiver-helper version slice, mined `transformMapEntry` map-entry insertion slice, CEL-Go extension canonical-name/alias metadata for promoted libraries, supported `sets` cases, an expanded regex extract/extractAll/replace behavior and error pack, math-library v1 scalar/classification/bitwise version gating, descriptor-backed nested declared-message field typing, descriptor-backed enum type constructors from int values and string labels, descriptor-backed binary map counterpart coverage for zig-zag, double, float, signed varint, and unsigned varint values, descriptor-backed proto3 default-scalar / empty-repeated presence edges, descriptor-backed unset proto3 default selection, descriptor-backed explicit proto2 scalar and enum default selection with absent-field has() semantics, unknown-field rejection, and message literal field validation, stdlib non-function declaration, empty-overload-ID, and checker-time no-match diagnostics for size, string predicates, covered standard conversions, covered arithmetic and relation operators, and covered relation operators fail-closed coverage, suite declaration missing-, duplicate-, overlapping-, and unmatched-overload fail-closed validation, well-known duration/timestamp descriptor fields, well-known JSON `Struct`/`ListValue`/`Value` descriptor fields, protobuf wrapper descriptor fields, and google.protobuf.Any descriptor fields including bracketed payloads with embedded duration/timestamp, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, google.protobuf.FieldMask and Empty descriptor fields, and textproto Duration/Timestamp, Struct/ListValue/Value, wrapper, Any including bracketed payloads with embedded time, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, and FieldMask/Empty context-message values. | Count suite-format cases imported from upstream-style fixtures and mined Go/Java/C++ language-neutral cases after duplicate-canonical audit. |
| Suite-format environment support | Supports declarations, container, imports, recognized extension metadata including CEL-Go canonical names and aliases for promoted libraries, supported CEL-Go `sets` and `regex` metadata, protos helper calls and bindings-library v0/v1 block-helper gating, optional-library v1/v2, math-library v0/v1/v2 including covered v1 scalar rounding, absolute/sign, floating-point classification, and bitwise helper families, strings-library v0/v1/v2/v3 helper gating for charAt, indexOf, lastIndexOf, lowerAscii, replace, split, substring, trim, upperAscii, strings.quote, format, join, and reverse, and lists-library v0/v1/v2 helper gating for slice, flatten, reverse, lists.range, distinct, sort, and sortBy, default/no-stdlib metadata, declaration overload-ID validation including duplicate-ID and overlapping-parameter rejection, stdlib macro disabling, per-name macro subsets with both allowed and rejected macro coverage, name-level and overload-specific stdlib function subsets with both allowed and rejected function/overload coverage, checker-time no-match validation for size, string predicates, covered standard conversions, covered arithmetic and relation operators, and covered relation operators, plus non-function declaration fail-closed validation, macro-call-tracking, cross-type numeric comparison, backtick escape syntax, and JSON field-name feature metadata, validator metadata with unsupported validator fail-closed coverage, context variables, descriptor-backed message field and enum constant metadata, and descriptor-guided suite textproto/binary value decoding including enum labels, repeated scalar fields in textproto and packed/unpacked binary forms, signed/unsigned varint map-entry values, fixed-width map-entry values, signed zig-zag/fixed map-entry values, and floating-point map-entry values. Unknown feature flags and advanced environment options still fail closed. | Track supported `env_config.proto` fields and subfields, with explicit unsupported reasons for each remaining field. |
| Checked AST fidelity | Service emits native-subset type maps, references, macro-call parse metadata including protos extension macro expansion with replacement expression IDs, and many overload IDs. The matrix currently tracks 18 categories: 12 supported, 6 partial, and 0 missing. Full checker-owned metadata is not complete. | Track `CheckedExpr` reference-map/type-map categories covered by service tests versus remaining partial categories: descriptor-provider-backed field types and full overload resolution. |
| Protobuf provider | Protobuf-tagged corpus cases pass through descriptor-free and fixture-scoped bridges, plus a small descriptor-guided suite textproto/binary value decoding path for scalar, enum-label, repeated scalar, map including enum-label, signed/unsigned varint, fixed-width, zig-zag signed, signed fixed-width, bytes, floating-point values, nested messages, packed/unpacked repeated scalar fields, descriptor-backed enum type constructors from int values and string labels, descriptor-backed unset proto3 default selection for scalar/repeated/map/message fields, descriptor-backed explicit proto2 scalar and enum default selection with absent-field has() semantics, unknown-field rejection, descriptor-backed message literal field validation, well-known time fields, well-known JSON `Struct`/`ListValue`/`Value` fields, and protobuf wrapper fields and google.protobuf.Any fields including bracketed payloads with embedded duration/timestamp, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, google.protobuf.FieldMask and Empty fields, and textproto Duration/Timestamp, Struct/ListValue/Value, wrapper, Any including bracketed payloads with embedded time, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, and FieldMask/Empty context-message values. | Count descriptor-backed provider cases that use real FileDescriptorSet/type-provider data instead of conformance-specific object adapters. |
| Runtime semantics | Core values, errors, bound unknowns, attribute-pattern unknowns for root/qualified-root/select/`has()`/constant and dynamic index paths with sibling non-overlap and CEL int/uint qualifier equality, public host function unknown results over stable IDs, macros, extensions, `transformMapEntry` duplicate-key rejection, fixture-shaped protobuf values, and public total expression-step and comprehension-iteration budgets pass the loaded corpus and unit tests. Cost accounting, residual/prune support, tracing, descriptor-backed function-result/attribute paths, reusable evaluation state, and complete host-function dispatch are missing. | Track runtime capability tests for unknown/partial activation, cost limits, function registry dispatch, and planned evaluator behavior. |
| ConformanceService compatibility | In-process service-shaped parse/check/eval covers all loaded cases, and `cel-conformance-stdio` now exercises Parse, Check, and Eval across a process boundary with protobuf bytes. No upstream network transport exists yet. | Replace the stdio smoke harness with an upstream-driver-compatible network transport or driver adapter. |
| Performance readiness | Benchmark workloads compile, are smoke-tested, have two accepted local Criterion baselines, `xtask performance-summary` can convert Criterion estimates into candidate TSV summaries, threshold checks enforce a 20% mean-regression policy, and CI now runs Criterion and validates that `target/performance-candidate.tsv` is generated. | Add host-matched CI threshold enforcement plus broader protobuf-heavy/allocation workloads before evaluator rewrites. |

## Near-Term Measurement Targets

1. Use `cargo run -p xtask -- conformance-progress` as the generated status
   snapshot before and after each slice. Report both the raw case counts and
   the `full_conformance_axis`, `support_matrix`, `full_conformance_gap`, and
   `full_conformance_slice` sections.
2. Keep `cargo run -p xtask -- conformance-audit` at zero drift while adding
   new suite-format and mined-reference cases.
3. Maintain the `env_config` support matrix so every `Environment` field has a
   current support status and remaining-gap note.
4. Use the checked-metadata coverage table to drive descriptor-provider and
   overload-resolution slices.
5. Add descriptor-backed protobuf provider cases that do not depend on
   conformance-specific `TestAllTypes` shortcuts.
6. Keep the archived Criterion baseline current and keep CI running Criterion,
   `cargo run -p xtask -- performance-summary crates/cel/target/criterion`,
   and `test -s target/performance-candidate.tsv` so fresh benchmark
   candidates are produced in CI without comparing Linux CI timings against the
   current macOS/aarch64 accepted archive.
7. Treat `roadmap_milestones_closed` as the conservative high-level completion
   signal. It is not a percentage of language semantics; it is a tracked
   denominator for the broad architecture milestones required before this can
   honestly be called fully conformant.
8. Use `cargo run -p xtask -- full-conformance-slices` when deciding the next
   slice; a slice should move from `missing` to `partial` only when tests prove
   a real subset exists, and from `partial` to `supported` only when its
   completion signal is satisfied.
9. Attribute-pattern unknown support is now a qualitative narrowing of the
   partial-eval milestone, backed by six public API unit tests. It does not
   change `roadmap_milestones_closed` yet because residual/prune behavior,
   tracing, descriptor-backed attribute paths, and stable-ID service coverage
   remain open.
10. Runtime resource controls now include total comprehension-iteration and
   deterministic expression-step budgets, plus cancellation tokens and
   wall-clock deadlines. This keeps `runtime_resource_controls` partial because
   explicit cost accounting and service-level limit wiring remain open.

## Next Slice Order

1. Checked-metadata slice: pick one partial metadata row, add a failing
   service-level assertion first, then either mark the row supported or update
   its remaining-gap note with narrower evidence.
2. Descriptor-provider slice: keep adding descriptor-backed suite cases that
   exercise real `FileDescriptorSet` shapes rather than descriptor-free
   conformance shortcuts.
3. Performance-evidence slice: the baseline archive gate and CI candidate
   generation slice are now closed; the next performance slice should add
   host-matched CI threshold enforcement plus heavier descriptor/protobuf and
   allocation-sensitive workloads.
