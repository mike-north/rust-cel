# Promotion Candidate Slices

This preparation artifact groups unsupported cases that the probe says would
currently pass. It is meant to feed review and later roadmap drafting. It is
not a bulk-promotion plan.

## Candidate Sections

| Candidate section | Feature | Would-pass cases | Suggested slice posture |
|---|---|---:|---|
| `conversions/identity` | `conversions` | 2 | Very small conversion smoke slice. |
| `conversions/int` | `conversions` | 8 | Small conversion slice; verify truncation/rounding semantics before promotion. |
| `conversions/uint` | `conversions` | 5 | Small conversion slice; verify negative/range behavior remains unsupported or separately handled. |
| `fp_math/fp_math` | `fp_math` | 29 | Medium slice; should be checked carefully for NaN, infinities, signed zero, and overflow expectations before promotion. |
| `string_ext/type_errors` | `string_ext` | 18 | Error-shape slice only; should not imply string extension functions are implemented. |

## Recently Promoted Candidate

`comparisons/bound`, `comparisons/gt_literal`, `comparisons/gte_literal`,
`comparisons/lt_literal`, and `comparisons/lte_literal` dynamic numeric cases
were promoted after room review. They should no longer be treated as
unsupported would-pass candidates.

## Recommended Next Promotion Candidates

The comparison literal-ordering would-pass candidates have been cleared. The
next compact candidates are now the remaining conversion and extension slices:

- `conversions/identity` (2 cases)
- `conversions/int` (8 cases)
- `conversions/uint` (5 cases)
- `string_ext/type_errors` (18 cases)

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
