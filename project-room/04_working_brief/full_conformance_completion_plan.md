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
| Loaded manifest pass gate | 2611 / 2611 |
| Upstream simple corpus | 2454 / 2454 |
| Mined suite-format corpus | 157 / 157 |
| In-process service corpus gate | 2611 / 2611 |
| Env config closed fields | 8 / 13 |
| Checked metadata supported categories | 12 / 18 |
| Performance baselines archived | 1 |
| Broad roadmap milestones closed | 1 / 9 |

The loaded corpus is a regression gate. The `1 / 9` roadmap milestone count is
the conservative high-level signal for how much broad architecture work is
closed.

## Milestone Order

1. **Suite Environment Schema**
   - Convert one partial `env_config` row at a time into `supported` or
     `metadata_only`.
   - Acceptance: new suite-format cases, closed support-row gap note, green
     `cargo run -p xtask -- conformance-progress`.

2. **Checked AST Metadata**
   - Pick one partial checked metadata category and make service output match
     CEL proto expectations for that category.
   - Acceptance: failing service assertion first, category promoted or gap note
     narrowed, `checked_metadata_supported_categories` increases when complete.

3. **Descriptor-Backed Protobuf Provider**
   - Replace fixture-scoped protobuf behavior with descriptor/type provider
     paths, starting from field typing and value decoding cases that do not
     depend on `TestAllTypes` shortcuts.
   - Acceptance: descriptor-provider cases pass through native runner and
     service; protobuf support notes identify less fixture-scoped behavior.

4. **Typed Overload Dispatch**
   - Move one function family from hard-coded runtime dispatch into typed
     checker-owned overload resolution.
   - Acceptance: overload IDs and runtime dispatch agree for builtin,
     extension, and declared-function tests.

5. **Upstream Driver Service**
   - The `cel-conformance-stdio` harness now proves Parse, Check, and Eval can
     cross a process boundary with protobuf request/response bytes.
   - Acceptance: replace or augment the stdio harness with a transport or
     adapter that can be driven by upstream-style conformance drivers.

6. **Performance Gate**
   - `cargo run -p xtask -- performance-summary [target/criterion]` now turns
     Criterion `new/estimates.json` files into the candidate TSV schema.
   - `cargo run -p xtask -- performance-threshold-check [candidate.tsv]`
     compares candidate benchmark summaries against the latest archived TSV
     with a 20% mean-regression policy.
   - CI now runs `cargo run -p xtask -- performance-threshold-check` against
     the accepted archive so the checker and baseline policy stay exercised.
   - Next: run Criterion in CI to generate fresh candidate benchmark summaries
     and broaden allocation-sensitive and protobuf-heavy workloads.
   - Acceptance: CI can reject regressions for selected workloads.

7. **Runtime Controls**
   - The bounded runtime API now exposes total expression-step and
     comprehension-iteration limits on `Program` evaluation options.
   - Next: add cost accounting, cancellation/deadline hooks, and service-level
     wiring for runtime limits.
   - Acceptance: runtime API and evaluator behavior expose measurable limits
     for cost, cancellation, and bounded comprehensions.

8. **Partial Evaluation, Residuals, And Tracing**
   - The first attribute-pattern unknown slice now covers root identifiers,
     qualified dotted roots, select and `has()` presence paths, constant index
     qualifiers, dynamic index qualifiers with CEL int/uint equality, wildcard
     qualifiers, merged unknown IDs, sibling non-overlap, and
     comprehension-local shadowing through the public `Activation` API.
   - Next: add residual/prune behavior, evaluation tracing, function-result
     unknowns, descriptor-backed attribute paths, and service-level stable-ID
     coverage.
   - Acceptance: unknown/residual/tracing fixtures prove behavior through
     stable IDs.

## Reporting Rule

Every status update should include both:

- admitted-case health: loaded cases, upstream simple cases, mined suite cases;
- completion health: env config fields, checked metadata categories, roadmap
  milestones, and named open `full_conformance_gap` rows.

This keeps "all currently admitted tests pass" separate from "the native CEL
library is fully conformant."
