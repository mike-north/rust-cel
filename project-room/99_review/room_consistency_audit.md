# Room Consistency Audit

Date: 2026-05-28

This audit checks that the project room is internally consistent and still
matches the current `rust-cel` worktree. It does not approve the room for final
drafting; it records the state that needs human review.

## Artifact Inventory

| Area | Files | Status |
|---|---:|---|
| `00_originals` | 1 | Pointer-only policy note present; no copied source trees retained. |
| `02_inventory` | 20 | Source inventory, full file index, manifest matrices, env config and checked metadata support matrices, probe outputs, candidate slices, and capability inputs present. |
| `03_source_summaries` | 6 | High/medium relevance source summaries present. |
| `04_working_brief` | 2 | Working brief and full-conformance progress scorecard present. |
| `99_review` | 6 | Duplicate, conflict, missing-context, review checklist, consistency audit, and ready-for-review marker present. |
| **Total** | **35** | Room is structurally complete for review. |

## Verification Checks

| Check | Evidence | Result |
|---|---|---|
| Live conformance audit | `cargo run -p xtask -- conformance-audit` | Clean: `2791` pass, `0` unsupported, `1` zero-case upstream file, no drift errors, and no duplicate canonical mined cases. |
| Manifest case table reconciliation | `manifest_cases.tsv` status counts | Matches audit: `2791` pass, `0` unsupported. |
| Source file table reconciliation | `conformance_source_status_matrix.tsv` | Includes the zero-case `unknowns.textproto` source file with `0` total cases. |
| Env config support reconciliation | `env_config_support_matrix.tsv` and `cargo run -p xtask -- env-config-support` | Tracks all 13 generated `Environment` fields with supported, partial, or metadata-only status. |
| Checked metadata support reconciliation | `checked_metadata_support_matrix.tsv` and `cargo run -p xtask -- checked-metadata-support` | Tracks 18 checked metadata categories: 12 supported, 6 partial, and 0 missing. |
| Performance baseline reconciliation | `cargo run -p xtask -- conformance-progress`, `cargo run -p xtask -- performance-threshold-check`, `.github/workflows/ci.yml`, and `crates/cel/benches/baselines/` | Tracks two accepted local Criterion baselines, closes the performance-baseline archive gate, and runs CI Criterion candidate generation plus the 20% mean-regression threshold checker; broader allocation-sensitive and protobuf-heavy workloads remain future work. |
| Compatibility bridge reconciliation | `conformance_service.rs` and `conformance_stdio.rs` | Service-backed corpus runner covers all 2791 loaded cases, and the stdio harness smoke test sends Parse, Check, and Eval protobuf bytes across a process boundary. The in-process corpus gate still covers supported service `type_env` declarations with explicit declared function and instance-function overload IDs, typed-result comparison, proto2 extension bindings, descriptor-free `TestAllTypes` object values for the pinned corpus field subset, mined suite-format optional-extension cases including bindings-library v0/v1 block-helper gating, optional-library v1/v2, CEL-Go canonical extension names and aliases for promoted libraries, supported CEL-Go `sets` metadata plus expanded regex extract/extractAll/replace behavior and error coverage, math-library v0/v1/v2 including covered v1 scalar rounding, absolute/sign, floating-point classification, and bitwise helper families, strings-library v0/v1/v2/v3 helper gating for the promoted v0/v1/v2/v3 helper set, and lists-library v0/v1/v2 helper gating including `distinct`, `sort`, and `sortBy`, supported suite `env.imports` plus conflicting-import rejection, `env.extensions` for promoted optional, regex, sets, strings, lists, encoders, math, network, bindings, block, comprehensions, and protos libraries plus latest-version metadata, unknown-extension rejection, and invalid-version rejection, macro-call-tracking, cross-type numeric comparison, backtick escape syntax, and JSON field-name feature metadata, unknown enabled/disabled feature rejection, default `env.stdlib`, `stdlib.disable_macros`, per-name stdlib macro subsets including rejection outcomes, name-level and overload-specific stdlib function subsets including rejection outcomes for addition and size overloads plus conflicting include/exclude, non-function declaration, and empty-overload-ID metadata, standard suite validators with unsupported-validator fail-closed coverage, and no-stdlib declaration cases, the suite-format expression-input dependency-chain case, the suite-format result-expression case, the suite-format context-expression input-context case, the suite-format context-message input-context case, and suite-format environment checker/runtime-value cases including descriptor-backed `message_type_extension` scalar, enum-label, repeated textproto scalar, map-entry enum-label, binary map signed/unsigned varint, fixed-width, zig-zag signed, signed fixed-width, bytes, floating-point, packed/unpacked repeated scalar values, proto3 default-scalar and empty-repeated presence edges, well-known duration/timestamp descriptor fields, well-known JSON `Struct`/`ListValue`/`Value` descriptor fields, protobuf wrapper descriptor fields, and google.protobuf.Any descriptor fields including bracketed payloads with embedded duration/timestamp, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, google.protobuf.FieldMask and Empty descriptor fields, and textproto Duration/Timestamp, Struct/ListValue/Value, wrapper, Any including bracketed payloads with embedded time, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, and FieldMask/Empty context-message values, enum constant, map-entry, nested-field, declared-message, context-message value, declared-message input metadata, and duplicate message-field aggregate rejection. |
| Unsupported probe reconciliation | `unsupported_probe_status_matrix.tsv` | No unsupported cases remain to probe. |
| Pointer-only source policy | `project-room/00_originals/README.md` and file listing | No source tree copies retained. |
| ASCII hygiene | `LC_ALL=C rg -n "[^\\x00-\\x7F]" project-room` | No non-ASCII content found. |
| Worktree source changes | `git status --short` | Refresh was applied through the descriptor-backed suite message-field metadata slice; rerun for the live worktree state before drafting. |

## Internal Consistency Notes

- The `full_file_index.tsv` file indexes 3216 tracked paths plus a header.
- `manifest_case_features.tsv` is feature-expanded and intentionally has more
  rows than `manifest_cases.tsv` because multi-feature cases appear once per
  feature.
- `conformance_source_status_matrix.tsv` is based on one row per case and is
  safe for exact source-file counts.
- `conformance_feature_status_matrix.tsv` is safe for capability clustering,
  not for exact total case counts.
- `unsupported_probe_would_pass.tsv` currently contains no promotion
  candidates; future slices should start from the remaining unsupported
  clusters.
- `first_candidate_comparisons_bound_case_pack.md` now records the completed
  first slice; use `promotion_candidate_slices.md` for the next candidates.

## Current Drafting Gate

The room should not be used to draft the final roadmap, conformance gap
analysis, testing plan, or architecture plan until the reviewer accepts or
corrects:

1. The source hierarchy in `room_review_checklist.md`.
2. The pointer-only project-room policy.
3. The current audit baseline of `2791` pass, `0` unsupported, one zero-case
   upstream file, no duplicate canonical mined cases, and two archived
   performance baselines.
4. The completed `comparisons/bound`, dynamic `comparisons/gt_literal`, dynamic
   `comparisons/gte_literal`, dynamic `comparisons/lt_literal`, and dynamic
   `comparisons/lte_literal` promotions, plus numeric and primitive
   `conversions`, CEL type reflection, namespace qualified-lookup, namespace container resolution, absolute namespace disambiguation, base64
   encoder extension, string extension type-error, string extension
   scalar/value-error, strings.quote, strings.format, timestamp/duration
   runtime, string extension search/replace/split/join, numeric receiver
   string-extension type-errors, supported suite import, extension, macro-call-tracking and cross-type numeric comparison feature metadata, `stdlib.disable_macros`, per-name stdlib macro subsets, name-level and overload-specific stdlib function subsets, receiver comprehension macros, floating-point math, math extension, map
   presence, quoted map field, qualified identifier resolution, suite-format expression-input dependency chains, explicit
   message literal, object field, `has()` object presence, parse whitespace,
   parse line-comment, descriptor-free object expected-value parsing, message literal container qualification, protobuf wrapper equality, protobuf wrapper literal/binding primitive adaptation, descriptor-free wrapper field assignment, protobuf dynamic comparison, descriptor-free proto3 default fields, unset wrapper-field null selection, dynamic well-known JSON value/list/struct promotions, remaining dynamic Any/WKT conversion promotions, bindings extension macro promotions, block extension macro promotions, descriptor-free message binding promotions, CEL optional extension promotions, mined optional-library v2 list-helper promotions, suite-format input/result/context-expression/context-message/context-variable promotions, suite env.extensions metadata promotions for the promoted extension subset, suite stdlib subset macro/function/overload promotions, suite validator metadata and unsupported-validator fail-closed promotions, CEL network extension promotions, legacy enum-as-int promotions, protobuf presence promotions, strong enum promotions, proto2 empty-field default promotions, protobuf JSON/null adaptation promotions, descriptor-free expected-object scalar decoding promotions, descriptor-free well-known field decoding promotions, descriptor-free proto2 extension accessor promotions, first scoped type-deduction promotions, check-only type-deduction promotions, wrapper type-deduction promotions, legacy nullable type-deduction promotions, declared-function type-deduction promotions, nested-message type-deduction promotions, and plumbing synthetic error-result promotion.
5. The capability-envelope assumptions in `capability_envelope_inputs.md`.

After that acceptance, the next deliverable should be the final planning package
from the reviewed room.
