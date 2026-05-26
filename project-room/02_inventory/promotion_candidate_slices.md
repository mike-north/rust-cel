# Promotion Candidate Slices

This preparation artifact groups unsupported cases that the probe says would
currently pass. It is meant to feed review and later roadmap drafting. It is
not a bulk-promotion plan.

## Candidate Sections

| Candidate section | Feature | Would-pass cases | Suggested slice posture |
|---|---|---:|---|
| `fp_math/fp_math` | `fp_math` | 29 | Medium slice; should be checked carefully for NaN, infinities, signed zero, and overflow expectations before promotion. |

## Recently Promoted Candidate

`comparisons/bound`, `comparisons/gt_literal`, `comparisons/gte_literal`,
`comparisons/lt_literal`, and `comparisons/lte_literal` dynamic numeric cases
were promoted after room review. They should no longer be treated as
unsupported would-pass candidates.

`conversions/identity`, `conversions/int`, and `conversions/uint` numeric cases
were also promoted after focused spec-derived tests. Unsupported conversion
cases remain for string/timestamp conversion, range errors, and conversions that
depend on currently unsupported `double(...)` forms.

`string_ext/type_errors` cases that already parse were promoted as error-shape
coverage only. Full string extension functions remain unsupported.

## Recommended Next Promotion Candidates

The comparison literal-ordering, numeric conversion, and string extension
type-error would-pass candidates have been cleared. The next candidate is the
`fp_math` slice, which needs careful review before promotion:

- `fp_math/fp_math` (29 cases)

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
