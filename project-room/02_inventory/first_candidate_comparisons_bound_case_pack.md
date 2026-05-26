# Completed Candidate Case Pack: comparisons/bound

This preparation artifact captures the exact upstream evidence for the
first post-review promotion candidate. The slice has since been promoted in the
current implementation work.

## Why This Candidate

- `comparisons/bound` has 10 cases.
- All 10 were `unsupported` before the promotion slice.
- The unsupported-case probe reported all 10 as `would_pass` before promotion.
- The cases exercise existing evaluator capabilities: activation bindings,
  primitive comparisons, equality, map/list equality, and CEL no-overload error
  behavior.
- The section is small enough for a single reviewable slice with tests first.

## Source Evidence

Authoritative source:

- `third_party/cel-spec/tests/simple/testdata/comparisons.textproto`, section
  `bound`

Historical implementation-supporting evidence:

- `project-room/02_inventory/unsupported_probe_would_pass.tsv` before the
  promotion refresh
- `project-room/02_inventory/promotion_candidate_slices.md`

## Case Table

| Case ID | Expression | Binding `x` | Expected result |
|---|---|---|---|
| `comparisons/bound/bytes_gt_left_false` | `x > b'\x00'` | `bytes_value: "\x00"` | `false` |
| `comparisons/bound/int_lte_right_true` | `123 <= x` | `int64_value: 124` | `true` |
| `comparisons/bound/bool_lt_right_true` | `false < x` | `bool_value: true` | `true` |
| `comparisons/bound/double_ne_left_false` | `x != 9.8` | `double_value: 9.8` | `false` |
| `comparisons/bound/map_ne_right_false` | `{'a':'b','c':'d'} != x` | map entries `c -> d`, `a -> b` | `false` |
| `comparisons/bound/null_eq_left_true` | `x == null` | `null_value: NULL_VALUE` | `true` |
| `comparisons/bound/list_eq_right_false` | `[1, 2] == x` | list values `[2, 1]` | `false` |
| `comparisons/bound/string_gte_right_true` | `'abcd' >= x` | `string_value: "abc"` | `true` |
| `comparisons/bound/uint_eq_right_false` | `999u == x` | `uint64_value: 1000` | `false` |
| `comparisons/bound/null_lt_right_no_such_overload` | `null < x` | `null_value: NULL_VALUE`, `disable_check: true` | eval error containing `no such overload` |

## Promotion Checklist

This slice is complete when the implementation commit contains:

1. Rust tests covering the same intended outcomes as the upstream cases, including the no-overload error.
2. These 10 manifest entries promoted from `unsupported` to `pass`.
3. Per-case `native_runner` assertions for all 10 IDs.
4. The normal verification loop:
   - `cargo test --workspace`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo run -p xtask -- conformance-audit`
   - `cargo fmt --all -- --check`
   - `git diff --check`

## Caveats

- The upstream cases contain `type_env` metadata. Current `rust-cel` does not
  enforce those declarations because `Env::check` is still a placeholder.
- Promotion should therefore be framed as runtime conformance for these
  concrete evaluation cases, not as proof that typed checking is complete.
- `null_lt_right_no_such_overload` has `disable_check: true`, so it is valid to
  exercise runtime error behavior without relying on checker support.
