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
| None | 0 | There are no unsupported manifest cases to probe. |

## Would-Pass Cases By Feature

The current probe found no unsupported cases because the manifest is all pass.

| Feature | Would-pass cases |
|---|---:|

## Would-Pass Cases By Source

| Source | Would-pass cases |
|---|---:|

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
string-extension type-error, comprehension receiver macro, bindings extension macro, block extension macro, descriptor-free message binding, CEL optional extension, CEL network extension, legacy enum-as-int, protobuf presence, strong enum, proto2 empty-field default, protobuf JSON/null adaptation, descriptor-free expected-object scalar decoding, and descriptor-free well-known field decoding slices have been
promoted. The descriptor-free proto2 extension slice then cleared direct
extension selects plus `proto.hasExt` and `proto.getExt`, completing
`protobuf`, `proto2`, and `proto2_ext` in the manifest.
The first scoped type-deduction slice then promoted literal, initializer,
stable field-access, indexing, and string receiver typed-result cases.
The check-only type-deduction slice then promoted flexible empty-list
unification, optional abstract type unification, nullable optional unification,
type-only `typed_result` matching, and fail-closed handling for unsupported
`type_env` declarations.
The wrapper type-deduction slice then promoted supported `type_env` ident
declarations, wrapper field metadata, wrapper/primitive unification, wrapper
null assignability, and wrapper list promotion.
The legacy nullable type-deduction slice then promoted fallback binding
preservation, nullable message/well-known unification, and descriptor-free
proto3 duration/timestamp defaults.
The declared-function type-deduction slice then promoted supported `type_env`
function declarations, declared overload result instantiation, and flexible
type-parameter dyn widening.
The nested-message type-deduction slice then promoted receiver map element
typing, list-add element propagation, and scoped `TestAllTypes.NestedMessage`
field metadata. The plumbing slice then promoted the final synthetic
error-result fixture by requiring an eval error outcome while ignoring the
fixture's non-semantic service-transport message payload. The current manifest
has no unsupported cases.
