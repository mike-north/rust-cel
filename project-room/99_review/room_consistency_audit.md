# Room Consistency Audit

Date: 2026-05-26

This audit checks that the project room is internally consistent and still
matches the current `rust-cel` worktree. It does not approve the room for final
drafting; it records the state that needs human review.

## Artifact Inventory

| Area | Files | Status |
|---|---:|---|
| `00_originals` | 1 | Pointer-only policy note present; no copied source trees retained. |
| `02_inventory` | 18 | Source inventory, full file index, manifest matrices, probe outputs, candidate slices, and capability inputs present. |
| `03_source_summaries` | 6 | High/medium relevance source summaries present. |
| `04_working_brief` | 1 | Working brief present. |
| `99_review` | 6 | Duplicate, conflict, missing-context, review checklist, consistency audit, and ready-for-review marker present. |
| **Total** | **32** | Room is structurally complete for review. |

## Verification Checks

| Check | Evidence | Result |
|---|---|---|
| Live conformance audit | `cargo run -p xtask -- conformance-audit` | Clean: `2370` pass, `84` unsupported, no drift errors. |
| Manifest case table reconciliation | `manifest_cases.tsv` status counts | Matches audit: `2370` pass, `84` unsupported. |
| Unsupported probe reconciliation | `unsupported_probe_status_matrix.tsv` | `36` requires checker/bindings and `48` parse/syntax/runtime gaps; no would-pass backlog. |
| Pointer-only source policy | `project-room/00_originals/README.md` and file listing | No source tree copies retained. |
| ASCII hygiene | `LC_ALL=C rg -n "[^\\x00-\\x7F]" project-room` | No non-ASCII content found. |
| Worktree source changes | `git status --short` | Refresh was applied during the `comparisons/bound`, dynamic comparison literal-ordering, numeric and primitive conversion, CEL type reflection, namespace qualified-lookup, namespace container resolution, absolute namespace disambiguation, base64 encoder extension, string extension type-error, string extension scalar/value-error, strings.quote, strings.format, timestamp/duration runtime, string extension search/replace/split/join, numeric receiver string-extension type-errors, receiver comprehension macros, floating-point math, math extension, map presence, quoted map field, qualified identifier resolution, explicit message literal/object field, descriptor-free object expected-value/message-literal container, protobuf wrapper equality/unset-field, wrapper literal/binding adaptation, protobuf dynamic comparison, descriptor-free proto3 default-field, descriptor-free wrapper field-assignment, dynamic well-known JSON value, remaining dynamic Any/WKT conversion, bindings extension macro, block extension macro, descriptor-free message binding, CEL optional extension, CEL network extension, legacy enum-as-int, protobuf presence, strong enum, proto2 empty-field default, protobuf JSON/null adaptation, descriptor-free expected-object scalar decoding, and descriptor-free well-known field decoding promotion work; rerun for the live worktree state before drafting. |

## Internal Consistency Notes

- The `full_file_index.tsv` file indexes 3210 tracked paths plus a header.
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
3. The current audit baseline of `2370` pass and `84` unsupported.
4. The completed `comparisons/bound`, dynamic `comparisons/gt_literal`, dynamic
   `comparisons/gte_literal`, dynamic `comparisons/lt_literal`, and dynamic
   `comparisons/lte_literal` promotions, plus numeric and primitive
   `conversions`, CEL type reflection, namespace qualified-lookup, namespace container resolution, absolute namespace disambiguation, base64
   encoder extension, string extension type-error, string extension
   scalar/value-error, strings.quote, strings.format, timestamp/duration
   runtime, string extension search/replace/split/join, numeric receiver
   string-extension type-errors, receiver comprehension macros, floating-point math, math extension, map
   presence, quoted map field, qualified identifier resolution, explicit
   message literal, object field, `has()` object presence, parse whitespace,
   parse line-comment, descriptor-free object expected-value parsing, message literal container qualification, protobuf wrapper equality, protobuf wrapper literal/binding primitive adaptation, descriptor-free wrapper field assignment, protobuf dynamic comparison, descriptor-free proto3 default fields, unset wrapper-field null selection, dynamic well-known JSON value/list/struct promotions, remaining dynamic Any/WKT conversion promotions, bindings extension macro promotions, block extension macro promotions, descriptor-free message binding promotions, CEL optional extension promotions, CEL network extension promotions, legacy enum-as-int promotions, protobuf presence promotions, strong enum promotions, proto2 empty-field default promotions, protobuf JSON/null adaptation promotions, descriptor-free expected-object scalar decoding promotions, and descriptor-free well-known field decoding promotions.
5. The capability-envelope assumptions in `capability_envelope_inputs.md`.

After that acceptance, the next deliverable should be the final planning package
from the reviewed room.
