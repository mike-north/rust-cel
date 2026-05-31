# Descriptor Provider Refactor Plan

Date: 2026-05-31. Planning artifact for the `descriptor_backed_protobuf_provider` axis
slices (`general_runtime_descriptor_provider`, `message_type_extension_provider`,
`context_variable_activation`, `arbitrary_enum_type_value_provider`).

## Honest framing (read first)

These slices do **not** move the conformance pass count — the loaded corpus already
passes 100%. Their value is **architectural generality and reduced maintenance
overhead**, not more green cases. Track them as code-health / provider-generality
work, not as pass-rate work.

## The problem being solved

Descriptor metadata is currently spread across many parallel flat maps that are each
threaded individually through `EnvBuilder → Env → CheckedAst → EvalDeps → EvalContext →
BlockLazyScope`, AND re-encoded as `__...__` marker `Decl`s for the service wire path:

- `message_fields` (type→field→`Type`), `message_fields_by_number` (conformance-only)
- `enum_constants`, `extension_fields`
- derived: `proto2_singular_fields`, `oneof_fields`, `message_field_defaults`

Every new descriptor feature (oneof, proto2 presence, extensions, proto3 optional) has
required adding: a `DescriptorField` flag + a derived map + a marker constant +
encode/decode in `type_env_from_proto` + a `with_message_type_*` builder method + a field
on six structs. This is an N-side-map sprawl (currently ~5-6 maps, 8-field structs).

## Recommended design

A `DescriptorProvider` trait (in the `cel` crate) consolidating the side-maps:

```rust
pub trait DescriptorProvider: Send + Sync {
    fn field_type(&self, type_name: &str, field: &str) -> Option<Type>;
    fn message_fields(&self, type_name: &str) -> Option<&BTreeMap<String, Type>>;
    fn field_default(&self, type_name: &str, field: &str) -> Option<&Value>;
    fn field_presence_rule(&self, type_name: &str, field: &str) -> FieldPresenceRule;
    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant>;
}
pub enum FieldPresenceRule { ZeroValueAbsence, Explicit, Unknown }
```

`Env`/`EvalContext`/etc. carry a single `descriptor: Arc<dyn DescriptorProvider>` instead
of the N maps. `protobuf` crate `FileDescriptorSet` is already a dependency and can back a
`ProtobufDescriptorProvider` later.

## Incremental migration (prefer this; no flag day)

**Step 1 (the maintenance win — do this as one PR):** Add `DescriptorProvider` +
`FlatMapDescriptorProvider` (wraps the current maps, pure delegation, zero behavior
change). Replace the 5 separate map fields on `EnvBuilder`/`Env`/`CheckedAst`/`EvalDeps`/
`EvalContext`/`BlockLazyScope` with one `Arc<dyn DescriptorProvider>`. ~200 mechanical
lines across `cel/src/lib.rs` + `cel/src/eval.rs`. Eliminates the `BlockLazyScope`
quad-clone. Guardrail: the proto2/proto3/oneof `has()` presence tests must stay green
(`conformance_object_field_presence` + `descriptor_backed_object_field_presence` branch
logic is unchanged — `FieldPresenceRule` just names what `in_oneof`/`is_proto2` already
compute).

**Step 2 (only if a new descriptor feature would need another map):** Add
`ProtobufDescriptorProvider` in `cel-conformance` backed by the decoded `FileDescriptorSet`;
construct in `add_suite_message_type_extension_metadata`; pass via
`EnvBuilder::with_descriptor_provider` in `env_from_type_env`.

**Step 3 (not recommended):** Eliminating the `__proto2_singular__`/`__oneof_member__`
marker wire encoding is NOT worth it — the conformance `CheckRequest.type_env` carries no
`FileDescriptorSet`, so markers are the legitimate wire format. Keep them; just have
`type_env_from_proto` feed the provider instead of populating two `BTreeSet`s.

## Key files (Step 1)

- `crates/cel/src/lib.rs`: EnvBuilder fields+builders (~670–902), Env (~924–947),
  CheckedAst (~4907–4918), `Program::eval_deps` (~4980–4990)
- `crates/cel/src/eval.rs`: `EvalDeps` (~648–700), `EvalContext` (~704–720),
  `BlockLazyScope` (~316–329), `descriptor_backed_object_field_presence` (~3960–3994)
- `crates/cel-conformance/src/service.rs`: `env_from_type_env` (~521–571) — 6 map-threading
  loops collapse to 1 call

## Recommendation

Step 1 is a clean, bounded, single-PR refactor worth doing (consolidation + future-feature
cost reduction). Steps 2–3 are deferred until a concrete need arises. Do Step 1 with the
presence tests as the regression guard; it can advance `general_runtime_descriptor_provider`
toward Supported by establishing the real provider interface.
