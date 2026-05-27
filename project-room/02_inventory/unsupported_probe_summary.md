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
| `would_pass` | 0 | No currently unsupported cases matched the upstream expected result at the last probe refresh. |
| `requires_checker_or_bindings` | 82 | Probe failure appears to involve check-only cases, unsupported bindings, or undeclared references. |
| `parse_or_syntax_gap` | 171 | Probe failure appears to involve parser syntax gaps, unimplemented protobuf syntax, or a broader runtime mismatch surfaced through parse/eval errors. |

## Would-Pass Cases By Feature

No would-pass cases remain after the primitive conversion, CEL type reflection,
namespace qualified-lookup, namespace container resolution, absolute namespace
disambiguation, base64 encoder extension, math extension, explicit message
literal, object field selection, `has()` object presence, parse
whitespace/comment, descriptor-free object expected-value parsing, message
literal container qualification, protobuf wrapper equality, protobuf wrapper literal/binding primitive
adaptation, descriptor-free wrapper field assignment, protobuf dynamic comparison, descriptor-free proto3 default fields, unset wrapper field null selection, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, CEL string format, timestamp/duration runtime, numeric
receiver string-extension type-error, comprehension receiver macro, bindings extension macro, block extension macro, descriptor-free message binding, CEL optional extension, and CEL network extension
promotions.

## Would-Pass Cases By Source

No source files currently have would-pass unsupported cases.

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

The prior `fp_math`, `math_ext`, string extension scalar/value-error, string
extension search/replace/split/join, strings.quote, strings.format, primitive
conversion, CEL type reflection, namespace qualified-lookup, base64 encoder
extension, explicit message literal/object field, descriptor-free object
expected-value parsing, message literal container qualification, protobuf wrapper equality, protobuf wrapper
literal/binding primitive adaptation, descriptor-free wrapper field assignment, protobuf dynamic comparison, descriptor-free proto3 default fields, unset wrapper field null selection, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, timestamp/duration runtime, numeric receiver
string-extension type-error, comprehension receiver macro, bindings extension macro, block extension macro, descriptor-free message binding, CEL optional extension, and CEL network extension slices have been
promoted.
The next conformance slice needs new parser, checker, binding, or runtime
behavior before the probe will identify another promotion-only candidate.
