# Promotion Candidate Slices

This preparation artifact groups unsupported cases that the probe says would
currently pass. It is meant to feed review and later roadmap drafting. It is
not a bulk-promotion plan.

## Candidate Sections

| Candidate section | Feature | Would-pass cases | Suggested slice posture |
|---|---|---:|---|
| `comparisons/gt_literal` | `comparisons` | 24 | Good standalone numeric-ordering slice. |
| `comparisons/gte_literal` | `comparisons` | 25 | Good standalone numeric-ordering slice. |
| `comparisons/lt_literal` | `comparisons` | 25 | Good standalone numeric-ordering slice. |
| `comparisons/lte_literal` | `comparisons` | 24 | Good standalone numeric-ordering slice. |
| `conversions/identity` | `conversions` | 2 | Very small conversion smoke slice. |
| `conversions/int` | `conversions` | 8 | Small conversion slice; verify truncation/rounding semantics before promotion. |
| `conversions/uint` | `conversions` | 5 | Small conversion slice; verify negative/range behavior remains unsupported or separately handled. |
| `fp_math/fp_math` | `fp_math` | 29 | Medium slice; should be checked carefully for NaN, infinities, signed zero, and overflow expectations before promotion. |
| `string_ext/type_errors` | `string_ext` | 18 | Error-shape slice only; should not imply string extension functions are implemented. |

## Recently Promoted Candidate

`comparisons/bound` was promoted after room review. It should no longer be
treated as an unsupported would-pass candidate.

## Recommended Next Promotion Candidates

The next compact candidates are the remaining comparison literal-ordering
sections:

- `comparisons/gt_literal` (24 cases)
- `comparisons/gte_literal` (25 cases)
- `comparisons/lt_literal` (25 cases)
- `comparisons/lte_literal` (24 cases)

Promotion still requires spec-derived Rust tests, manifest updates, per-case
native runner assertions, and the normal verification loop.

## Candidate Source Files

| File | Use |
|---|---|
| `promotion_candidate_section_counts.tsv` | Section-level counts for would-pass unsupported cases. |
| `unsupported_probe_would_pass.tsv` | Exact case IDs that belong to these candidate sections. |

## Caveat

The probe proves current behavior only through the conformance runner. It does
not replace the repo rule that tests must be written first and must reflect a
specification or intended behavior.
