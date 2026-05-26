# Promotion Candidate Slices

This preparation artifact groups unsupported cases that the probe says would
currently pass. It is meant to feed review and later roadmap drafting. It is
not a bulk-promotion plan.

## Candidate Sections

| Candidate section | Feature | Would-pass cases | Suggested slice posture |
|---|---|---:|---|
| `comparisons/bound` | `comparisons` | 10 | Best first candidate: small, exercises bound values plus current comparison/equality semantics. |
| `comparisons/gt_literal` | `comparisons` | 24 | Good standalone numeric-ordering slice. |
| `comparisons/gte_literal` | `comparisons` | 25 | Good standalone numeric-ordering slice. |
| `comparisons/lt_literal` | `comparisons` | 25 | Good standalone numeric-ordering slice. |
| `comparisons/lte_literal` | `comparisons` | 24 | Good standalone numeric-ordering slice. |
| `conversions/identity` | `conversions` | 2 | Very small conversion smoke slice. |
| `conversions/int` | `conversions` | 8 | Small conversion slice; verify truncation/rounding semantics before promotion. |
| `conversions/uint` | `conversions` | 5 | Small conversion slice; verify negative/range behavior remains unsupported or separately handled. |
| `fp_math/fp_math` | `fp_math` | 29 | Medium slice; should be checked carefully for NaN, infinities, signed zero, and overflow expectations before promotion. |
| `string_ext/type_errors` | `string_ext` | 18 | Error-shape slice only; should not imply string extension functions are implemented. |

## Recommended First Promotion Candidate

`comparisons/bound` is the safest first implementation slice after room review:

- It is only 10 cases.
- It belongs to a feature group already partially implemented.
- The current native executor already matches the upstream expected results.
- It should require tests and manifest promotion rather than new evaluator
  behavior.

Promotion still requires:

1. Add spec-derived Rust tests that express the intended behavior.
2. Promote only the selected manifest case IDs from `unsupported` to `pass`.
3. Add per-case assertions to `native_runner.rs`.
4. Run the full verification loop.

## Candidate Source Files

| File | Use |
|---|---|
| `promotion_candidate_section_counts.tsv` | Section-level counts for would-pass unsupported cases. |
| `unsupported_probe_would_pass.tsv` | Exact case IDs that belong to these candidate sections. |

## Caveat

The probe proves current behavior only through the conformance runner. It does
not replace the repo rule that tests must be written first and must reflect a
specification or intended behavior.
