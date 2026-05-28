# Full CEL Conformance Completion Plan

Date: 2026-05-28

This plan defines what "fully conformant" means for this Rust CEL port and how
to measure incremental progress without treating the admitted-case pass rate as
the whole denominator.

## Completion Definition

The project should not claim full CEL conformance until all of these conditions
are true and verified:

1. The pinned `cel-spec` corpus is fully loaded, audited, and passing, including
   simple textproto tests and the suite-format surfaces that matter to language
   semantics.
2. Language-neutral cases mined from `cel-go`, `cel-java`, and `cel-cpp` are
   either imported, deduplicated, and passing, or rejected with a source-backed
   reason that they are implementation-specific.
3. `conformance/manifest.toml` has no unreasoned entries, no stale entries, no
   duplicate canonical cases, and no `xfail` or `unsupported` entries left.
4. Every tracked `Environment` field is supported, fail-closed with complete
   validation, or explicitly non-semantic metadata.
5. `CheckedExpr` output has complete source info, type maps, reference maps,
   overload IDs, macro metadata, and checked AST behavior for the supported
   language surface.
6. Protobuf support is descriptor-backed rather than fixture-scoped, including
   messages, enums, field presence, wrappers, `Any`, `Struct`/`ListValue`,
   extensions, and host-object adaptation.
7. Function calls use checker-owned overload resolution and typed dispatch for
   builtins, extension libraries, and host functions.
8. A cross-process `ConformanceService` target can be run by upstream-style
   drivers against parse, check, and eval.
9. Runtime safety and observability surfaces exist for cost, cancellation,
   bounded comprehensions, partial evaluation, residuals, and tracing.
10. Performance baselines are enforced automatically for parse, check, compile,
    eval, allocation-sensitive, and protobuf-heavy workloads.

## Current Measurement Snapshot

Use `cargo run -p xtask -- conformance-progress` as the authoritative generated
snapshot. The current state is:

| Measurement | Current |
|---|---:|
| Loaded manifest pass gate | 2676 / 2676 |
| Upstream simple corpus | 2454 / 2454 |
| Mined suite-format corpus | 222 / 222 |
| In-process service corpus gate | 2676 / 2676 |
| Env config closed fields | 8 / 13 |
| Checked metadata supported categories | 12 / 18 |
| Performance baselines archived | 2 |
| Broad roadmap milestones closed | 1 / 9 |
| Completion slices closed | 13 / 32 |

The loaded corpus is a regression gate. The `1 / 9` roadmap milestone count is
the conservative high-level signal for how much broad architecture work is
closed.

`completion_slices_closed` is the finer plan-mode denominator for incremental
movement inside the broad milestones. It is still conservative: `supported`
slices count as closed, `partial` slices record implemented subsets with
remaining gaps, and `missing` slices are explicit work that has not started.
Use `cargo run -p xtask -- full-conformance-slices` for the full slice table.

| Slice status | Count |
|---|---:|
| Supported | 13 |
| Partial | 16 |
| Missing | 3 |
| Total | 32 |

## Milestone Order

1. **Suite Environment Schema**
   - Convert one partial `env_config` row at a time into `supported` or
     `metadata_only`.
   - Completion slices: `stdlib_subsets_and_declarations`,
     `extension_versions_and_aliases`, `context_variable_activation`,
     `type_env_declarations`, and `message_type_extension_provider`.
   - Acceptance: new suite-format cases, closed support-row gap note, green
     `cargo run -p xtask -- conformance-progress`.

2. **Checked AST Metadata**
   - Pick one partial checked metadata category and make service output match
     CEL proto expectations for that category.
   - Completion slices: `type_map_selects_and_calls`,
     `reference_map_constructors_and_enums`, and
     `reference_map_overload_ids`.
   - Acceptance: failing service assertion first, category promoted or gap note
     narrowed, `checked_metadata_supported_categories` increases when complete.

3. **Descriptor-Backed Protobuf Provider**
   - Replace fixture-scoped protobuf behavior with descriptor/type provider
     paths, starting from field typing and value decoding cases that do not
     depend on `TestAllTypes` shortcuts.
   - Completion slices: `descriptor_metadata_extraction`,
     `descriptor_textproto_binary_decoding`,
     `arbitrary_enum_type_value_provider`, and
     the still-missing `general_runtime_descriptor_provider`.
   - Acceptance: descriptor-provider cases pass through native runner and
     service; protobuf support notes identify less fixture-scoped behavior.

4. **Typed Overload Dispatch**
   - Public host functions now dispatch free-function and receiver calls
     through declared overload signatures.
   - Next: move one builtin or extension family from hard-coded runtime
     dispatch into typed checker-owned overload resolution.
   - Completion slices: `standard_builtin_overload_registry`,
     `host_function_overload_dispatch`, and `extension_overload_registry`.
   - Acceptance: overload IDs and runtime dispatch agree for builtin,
     extension, and declared-function tests.

5. **Upstream Driver Service**
   - The `cel-conformance-stdio` harness now proves Parse, Check, and Eval can
     cross a process boundary with protobuf request/response bytes.
   - Completion slice still missing: `upstream_driver_transport`.
   - Acceptance: replace or augment the stdio harness with a transport or
     adapter that can be driven by upstream-style conformance drivers.

6. **Performance Gate**
   - `cargo run -p xtask -- performance-summary [target/criterion]` now turns
     Criterion `new/estimates.json` files into the candidate TSV schema.
   - `cargo run -p xtask -- performance-threshold-check [candidate.tsv]`
     compares candidate benchmark summaries against the latest archived TSV
     with a 20% mean-regression policy.
   - CI now runs Criterion for the conformance baseline bench, converts
     `crates/cel/target/criterion` into `target/performance-candidate.tsv`,
     and verifies that the fresh candidate exists.
   - Completion slice now supported: `criterion_candidate_generation_in_ci`.
   - Next: add host-matched CI threshold enforcement and broaden
     allocation-sensitive/protobuf-heavy workloads.
   - Acceptance: CI can reject regressions for selected workloads.

7. **Runtime Controls**
   - The bounded runtime API now exposes total expression-step and
     comprehension-iteration limits, cancellation tokens, and wall-clock
     deadlines on `Program` evaluation options.
   - Completion slice now partial: `cost_cancellation_deadline_limits`.
   - Next: add explicit cost accounting and service-level wiring for runtime
     limits.
   - Acceptance: runtime API and evaluator behavior expose measurable limits
     for cost, cancellation, and bounded comprehensions.

8. **Partial Evaluation, Residuals, And Tracing**
   - The first attribute-pattern unknown slice now covers root identifiers,
     qualified dotted roots, select and `has()` presence paths, constant index
     qualifiers, dynamic index qualifiers with CEL int/uint equality, wildcard
     qualifiers, merged unknown IDs, sibling non-overlap, and
     comprehension-local shadowing through the public `Activation` API.
   - Completion slice still missing: `residual_prune_and_trace_outputs`.
   - Completion slice now partial:
     `function_result_unknowns_and_stable_ids`.
   - Next: add residual/prune behavior, evaluation tracing, descriptor-backed
     attribute paths, and service-level stable-ID coverage.
   - Acceptance: unknown/residual/tracing fixtures prove behavior through
     stable IDs.

## Reporting Rule

Every status update should include both:

- admitted-case health: loaded cases, upstream simple cases, mined suite cases;
- completion health: env config fields, checked metadata categories, roadmap
  milestones, completion slices, and named open `full_conformance_gap` rows.

This keeps "all currently admitted tests pass" separate from "the native CEL
library is fully conformant."
