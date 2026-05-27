# Promotion Candidate Slices

This preparation artifact groups unsupported cases that the probe says would
currently pass. It is meant to feed review and later roadmap drafting. It is
not a bulk-promotion plan.

## Candidate Sections

The current probe found no would-pass cases after the descriptor-free proto2
extension accessor slice.

| Candidate section | Feature | Cases |
|---|---|---:|

## Recently Promoted Candidate

`comparisons/bound`, `comparisons/gt_literal`, `comparisons/gte_literal`,
`comparisons/lt_literal`, and `comparisons/lte_literal` dynamic numeric cases
were promoted after room review. They should no longer be treated as
unsupported would-pass candidates.

`conversions/bytes`, `conversions/double`, `conversions/dyn`, remaining
`conversions/int`, `conversions/string`, `conversions/type`, remaining
`conversions/uint`, `conversions/bool`, and primitive `conversions/identity`
cases were also promoted after focused spec-derived tests. Unsupported
The primitive and timestamp/duration conversion cases are now complete; remaining conversion-like failures live under protobuf/default-value feature groups.

`namespace/qualified/self_eval_qualified_lookup` was promoted after the
qualified-identifier evaluator test was extended to cover the exact upstream
fixture shape. Comprehension namespace resolution is now promoted as part of
the receiver macro slice.

`encoders_ext` is now complete after adding qualified-function dispatch for
`base64.encode` and `base64.decode`, including unpadded decode support.

`string_ext/type_errors` cases that already parse were promoted as error-shape
coverage only. `charAt`, ASCII casing, `substring`, `trim`, `reverse`, and the
matching string extension value-error cases were promoted after focused
spec-derived tests. `indexOf`, `lastIndexOf`, `replace`, `split`, `join`, and
their matching search value-error cases were promoted next. `strings.quote` is
now promoted. Timestamp/duration-dependent formatting cases and numeric
receiver type-error cases are now promoted, making `string_ext` complete in
the manifest.

`fp_math/fp_math` was promoted after focused tests for double arithmetic,
IEEE-754 overflow, underflow, signed zero, and the canonical double modulus
no-overload error.

`math_ext` is now complete after adding qualified dispatch for `math.*`,
numeric-domain-preserving least/greatest/abs/sign behavior, IEEE-754 predicate
and rounding functions, and CEL bit operations.

The explicit message literal/object field slice promoted descriptor-free
message construction, field selection, `has()` presence checks, object
equality, parse whitespace, parse line-comment, and related dynamic/proto
literal cases that only depend on explicitly initialized fields.

The descriptor-free object expected-value and message literal container slice
promoted the remaining `parse/struct_field_names` cases plus simple
dynamic/enums/proto2/proto3 explicit-field cases that the native runner can
compare without descriptor-backed default or presence semantics.

The protobuf wrapper equality and unset-field slice promoted wrapper boxed
primitive equality, empty wrapper primitive defaults, cross-numeric wrapper
equality, and unset `TestAllTypes.single_*_wrapper` field null selection cases.

The protobuf wrapper literal/binding adaptation slice promoted dynamic wrapper
literals, wrapper-typed conformance bindings, wrapper field-access error
shapes, and simple `TestAllTypes.single_any` / `single_value` wrapper
adaptation cases that do not require a full descriptor-backed JSON layer.

The protobuf dynamic comparison slice completed the `comparisons` feature by
promoting `google.protobuf.Value{}` null equality and `google.protobuf.Any`
unpack equality/inequality cases for differently ordered embedded message
bytes.

The descriptor-free proto3 default-field slice completed the `parser` feature
and promoted simple proto3 empty-field, dynamic unset WKT, and wrapper default
JSON cases that only depend on known conformance message defaults.

The descriptor-free wrapper field-assignment slice promoted dynamic wrapper
field assignments across bool, bytes, double, float, int, string, and uint
wrappers, plus proto2/proto3 well-known wrapper literals whose expected
objects use nested wrapper textproto blocks.

The dynamic well-known JSON value slice promoted `google.protobuf.Value`,
`ListValue`, and `Struct` literals, bindings, conformance `TestAllTypes` field
assignments/defaults, internal field-access error shapes, and JSON null
retention cases.

The remaining dynamic Any/WKT conversion slice promoted `google.protobuf.Any`
literals and bindings, scoped conformance Any packing/unpacking, WKT field
assignment cases for `ListValue`, `Value`, and `Struct`, and completed the
`dynamic` feature group.

The bindings extension macro slice promoted `cel.bind` local bindings,
nested bindings, interaction with receiver comprehension macros, and lexical
shadowing of activation and container-qualified names. This completed the
`bindings_ext` feature group.

The block extension macro slice promoted the non-binding, non-optional
`block_ext/basic` cases by adding lazy `cel.block` slots, `cel.index(N)`, and
the CEL spec test-only `cel.iterVar` / `cel.accuVar` synthetic macro variable
forms.

The descriptor-free message binding slice promoted the remaining non-optional
`block_ext/basic` cases by decoding conformance `TestAllTypes` object
bindings, nested payloads, and int/string protobuf map fields into native
values.

The CEL optional extension slice completed the `optionals` and `block_ext`
feature groups by adding optional construction, optional aggregate entries,
optional field/index selection, optional chaining, optional receiver methods,
and the proto2 empty map default needed by optional message-field fixtures.

`string_ext/format` is now promoted after adding the `format` receiver
method, CEL percent-clause parsing, string/list/map rendering, integer base
formatting, fixed/scientific double formatting, and conformance-shaped format
errors. The timestamp/duration runtime slice cleared the remaining format cases that only depended on CEL well-known time values.

`network_ext` is now complete after adding CEL `net.IP` and `net.CIDR`
runtime values, `ip`, `cidr`, `isIP`, `ip.isCanonical`, IP receiver methods,
CIDR containment/masking/selector methods, string conversion, type reflection,
and the conformance parse-error shapes.

The legacy enum-as-int slice promoted all `enums/legacy_proto2` and
`enums/legacy_proto3` cases by adding scoped conformance enum constants,
TestAllTypes enum defaults, enum field range checks, repeated enum fields, and
descriptor-free expected-object enum label parsing.

The protobuf presence slice promoted proto2/proto3 `has()` cases for empty
repeated/map fields, proto2 enum presence, proto3 implicit scalar/enum default
absence, oneof presence, unknown-field errors, and the proto2 empty repeated
enum default.

The strong enum slice promoted the prior would-pass `enums/strong_proto2` and
`enums/strong_proto3` candidates with typed scoped conformance enum values,
enum constants, type reflection, field defaults, constructors, conversions, and
range/invalid-name errors.

The proto2 empty-field default slice promoted the last would-pass backlog by
adding scoped descriptor-free defaults for `TestAllTypes` scalar defaults,
nested message defaults, nested subfields, and empty repeated fields.

The protobuf JSON/null adaptation slice promoted the remaining `wrappers`
cases plus proto2/proto3 `set_null` cases by adding scoped `TestAllTypes`
`single_value` JSON projection, wrapper/WKT JSON conversion, nullable-field
null pruning, repeated/map null pruning, and unsupported null-field errors.

The descriptor-free expected-object scalar decoding slice promoted proto2 and
proto3 `literal_singular` unsigned, fixed, and bytes cases by decoding
`TestAllTypes` expected-object textproto fields into the same CEL uint and
bytes domains produced by native message-literal evaluation.

The descriptor-free well-known field decoding slice promoted proto2 and proto3
`literal_wellknown` Any, duration, timestamp, Struct, and bytes-wrapper cases
by decoding nested expected-object WKT textproto blocks and projecting
Struct numeric assignments to JSON number values.

The descriptor-free proto2 extension accessor slice promoted package-scoped
and message-scoped extension `has`/`get` cases by decoding bracketed
extension fields in descriptor-free object bindings and resolving direct
extension selects plus `proto.hasExt` / `proto.getExt` against known
cel-spec proto2 extension identifiers.

The first scoped type-deduction slice promoted constant literals, homogeneous
list/map initializers, descriptor-free `TestAllTypes` message initializers,
stable `TestAllTypes` field selections, simple list/map indexing, and the
string receiver predicate case. This added typed-result metadata preservation
and expression-local type inference, but it did not add full declaration,
overload, or descriptor-backed checking.

The check-only type-deduction slice promoted flexible empty-list unification,
optional abstract type unification, nullable optional unification, and
type-only `typed_result` matching. It also records `type_env` presence and
fails those cases closed until declaration and overload inference is real.

## Recommended Next Promotion Candidates

The comparison literal-ordering, primitive conversion, CEL type reflection,
namespace qualified lookup, namespace container resolution, absolute namespace
disambiguation, base64 encoder extension, string extension type-error, string
extension scalar/value-error, string extension search/replace/split/join,
strings.quote, floating-point math, math extension, explicit message
literal/object field, CEL string format, timestamp/duration runtime, and
CEL network extension, numeric receiver string-extension type-error, comprehension receiver macro,
bindings extension macro, block extension macro, CEL optional extension, descriptor-free message binding,
descriptor-free object expected-value, message literal container, protobuf
wrapper equality, protobuf wrapper literal/binding primitive adaptation,
descriptor-free wrapper field assignment, unset wrapper-field, dynamic
well-known JSON value/list/struct, remaining dynamic Any/WKT conversion,
strong enum, protobuf presence, proto2 empty-field default, and protobuf
JSON/null adaptation, descriptor-free expected-object scalar decoding, and
descriptor-free well-known field decoding, and descriptor-free proto2
extension accessor, first scoped type-deduction, and check-only type-deduction
candidates have
been cleared.
`comparisons`, `parser`, `dynamic`, `bindings_ext`, `optionals`, `block_ext`,
`network_ext`, `enums`, `protobuf`, `proto2`, and `proto2_ext` are now
complete in the manifest.

The next slice should start from the remaining unsupported clusters because the
current probe has no would-pass backlog. Promotion still
requires spec-derived Rust tests, manifest updates, per-case native runner
assertions, and the normal verification loop.

## Candidate Source Files

| File | Use |
|---|---|
| `promotion_candidate_section_counts.tsv` | Section-level counts for would-pass unsupported cases. |
| `unsupported_probe_would_pass.tsv` | Exact case IDs that belong to these candidate sections. |

## Caveat

The probe proves current behavior only through the conformance runner. It does
not replace the repo rule that tests must be written first and must reflect a
specification or intended behavior.
