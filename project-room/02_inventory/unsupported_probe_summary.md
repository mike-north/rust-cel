# Unsupported Case Probe Summary

This preparation artifact probes currently unsupported manifest cases against
the current native executor without changing source code or manifest status.

The probe was run from a temporary crate in `/private/tmp/rust-cel-probe` using
the local `cel-conformance` crate. It rewrote unsupported manifest entries to
`pass` in memory, ran the normal native corpus runner, and recorded the outcome
for cases that are still `unsupported` in the real manifest.

## Results

| Probe status | Count | Meaning |
|---|---:|---|
| `would_pass` | 170 | Current native executor matched the upstream expected result even though the real manifest still says unsupported. |
| `requires_checker_or_bindings` | 276 | Probe failure appears to involve check-only cases, unsupported bindings, or undeclared references. |
| `parse_or_syntax_gap` | 1319 | Probe failure appears to involve parser syntax gaps, unimplemented macro/receiver syntax, or a broader runtime mismatch surfaced through parse/eval errors. |

## Would-Pass Cases By Feature

| Feature | Cases |
|---|---:|
| `comparisons` | 108 |
| `fp_math` | 29 |
| `string_ext` | 18 |
| `conversions` | 15 |

## Would-Pass Cases By Source

| Source | Cases |
|---|---:|
| `third_party/cel-spec/tests/simple/testdata/comparisons.textproto` | 108 |
| `third_party/cel-spec/tests/simple/testdata/fp_math.textproto` | 29 |
| `third_party/cel-spec/tests/simple/testdata/string_ext.textproto` | 18 |
| `third_party/cel-spec/tests/simple/testdata/conversions.textproto` | 15 |

## Files

| File | Use |
|---|---|
| `unsupported_probe.tsv` | Raw per-case probe results for every unsupported manifest case. |
| `unsupported_probe_would_pass.tsv` | Subset of unsupported cases that currently match expected results. |
| `unsupported_probe_status_matrix.tsv` | Probe status counts. |
| `unsupported_probe_would_pass_by_feature.tsv` | Would-pass counts by feature tag. |
| `unsupported_probe_would_pass_by_source.tsv` | Would-pass counts by upstream textproto file. |

## Caveats

- `would_pass` is not enough to promote a case. Each promotion still needs
  spec-derived Rust tests, manifest status changes, native runner per-case
  assertions, and the normal verification loop.
- The failure classifications are coarse string classifications over runner
  failure messages. They are useful for triage, not a design decision by
  themselves.
- Because multi-feature cases exist, use the one-row-per-case probe files for
  exact case counts and feature matrices for capability clustering only.

## Near-Term Use

The strongest immediate conformance backlog input is the `comparisons`
would-pass set: it has 108 unsupported cases that already match expected
results in the current executor. That suggests a reviewable promotion slice may
be available after adding focused tests and per-case assertions.
