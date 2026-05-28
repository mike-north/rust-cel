# Conformance Gap Inputs

These files are generated from the current `conformance/manifest.toml` and are
preparation artifacts for the later gap analysis and roadmap. They are not the
final gap analysis.

## Files

| File | Grain | Use |
|---|---|---|
| `manifest_cases.tsv` | One row per manifest case | Authoritative current case-status table. Use this for total pass/unsupported counts. |
| `manifest_case_features.tsv` | One row per case-feature pair | Use this for feature-tag coverage. Multi-feature cases appear more than once. |
| `unsupported_cases.tsv` | One row per unsupported manifest case | Raw backlog of unsupported case IDs, source files, feature tags, and reasons. |
| `conformance_feature_status_matrix.tsv` | One row per feature tag | Feature-level pass/xfail/unsupported counts. Multi-feature cases count under each feature. |
| `conformance_source_status_matrix.tsv` | One row per upstream source file | Source-file-level pass/xfail/unsupported counts, counted once per case. |
| `env_config_support_matrix.tsv` | One row per `env_config.proto` Environment field | Suite-format environment support denominator, with supported, partial, and metadata-only status. |
| `checked_metadata_support_matrix.tsv` | One row per checked metadata category | `CheckedExpr` type-map, reference-map, source-info, and overload metadata denominator. |
| `full_conformance_progress_scorecard.md` and `full_conformance_completion_plan.md` | Full-conformance milestone plan | Separates admitted-case health from the broad architecture milestones required before claiming full CEL conformance. |
| `unsupported_probe_summary.md` | Probe summary | Evidence about unsupported cases that already match current native executor behavior. |
| `unsupported_probe.tsv` | One row per unsupported case | Raw probe result for each unsupported manifest case. |
| `unsupported_probe_would_pass.tsv` | One row per unsupported case that matched expected behavior | Candidate promotion backlog input, subject to tests and review. |
| `promotion_candidate_slices.md` | Section-level candidate grouping | Reviewable slice candidates derived from the would-pass set. |
| `promotion_candidate_section_counts.tsv` | One row per would-pass case section | Counts backing the candidate slice artifact. |
| `capability_envelope_inputs.md` | Capability matrix | Current Rust capability status against spec and reference implementation surfaces. |
| `first_candidate_comparisons_bound_case_pack.md` | Case pack | Upstream evidence for the best first promotion candidate after room review. |

## Current Reconciliation

`manifest_cases.tsv` reconciles to the current audit:

| Status | Count |
|---|---:|
| `pass` | 2617 |
| `unsupported` | 0 |
| `xfail` | 0 |

The feature matrix intentionally sums to more than the case total because cases
can carry more than one feature tag, for example protobuf-related cases that
also belong to `dynamic`, `proto2`, `wrappers`, or `type_deduction`.

## Drafting Use

- Use `manifest_cases.tsv` and `conformance_source_status_matrix.tsv` when the
  roadmap needs exact case counts.
- Use `conformance_feature_status_matrix.tsv` when identifying capability
  clusters and architectural dependency groups.
- Use `env_config_support_matrix.tsv` when measuring suite-format environment
  support beyond loaded case counts.
- Use `checked_metadata_support_matrix.tsv` when measuring checked-AST fidelity
  beyond service corpus pass/fail status.
- Use `full_conformance_completion_plan.md` and the `roadmap_milestones_closed`
  metric when reporting broad progress toward full native conformance.
- Use `unsupported_cases.tsv` when selecting concrete promotion slices.
- Use `unsupported_probe_would_pass.tsv` to find unsupported cases that may be
  promotable without new evaluator behavior, but do not promote any case without
  spec-derived Rust tests and per-case runner assertions.
