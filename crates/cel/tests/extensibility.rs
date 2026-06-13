//! Extensibility seams: custom [`DescriptorProvider`] implementations and
//! stateful (closure-backed) host functions.
//!
//! These tests prove the two public extension points an embedder relies on:
//!
//! 1. [`EnvBuilder::with_descriptor_provider`] accepts an arbitrary
//!    [`DescriptorProvider`] implementation (not just the built-in
//!    `FlatMapDescriptorProvider`), and the checker + evaluator resolve field
//!    types, presence, and defaults entirely through the trait.
//! 2. [`HostFunctionOverload::new`] accepts a closure that captures state, so
//!    host functions can hold caches, counters, or handles. The closure must be
//!    `Send + Sync`, proven by sharing an `Arc<AtomicUsize>` across the binding.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use cel::{
    Activation, DescriptorProvider, Env, ErrorSet, EvalResult, FieldPresenceRule, HostFunctionDecl,
    HostFunctionOverload, ProtoEnumConstant, Type, Value,
};

// ---------------------------------------------------------------------------
// A hand-rolled custom DescriptorProvider for a fake message type.
// ---------------------------------------------------------------------------

/// Fully-qualified name of the synthetic message type this provider describes.
const WIDGET: &str = "test.Widget";

/// A minimal, hand-written [`DescriptorProvider`] for a single synthetic message
/// type `test.Widget` with two fields:
///
/// - `size: int` — an ordinary proto3 scalar (zero-value absence presence rule).
/// - `label: string` — modelled as a proto2 singular field (explicit presence).
///
/// This deliberately does **not** reuse `FlatMapDescriptorProvider`; it owns its
/// own maps and answers every trait query directly, exercising the `dyn`
/// descriptor seam end-to-end. The `all_*` accessors return references to owned
/// maps eagerly materialised in [`WidgetDescriptorProvider::new`].
#[derive(Debug)]
struct WidgetDescriptorProvider {
    fields: BTreeMap<String, BTreeMap<String, Type>>,
    defaults: BTreeMap<String, BTreeMap<String, Value>>,
    oneof_fields: BTreeMap<String, BTreeSet<String>>,
    proto2_fields: BTreeMap<String, BTreeSet<String>>,
    enum_constants: BTreeMap<String, ProtoEnumConstant>,
}

impl WidgetDescriptorProvider {
    fn new() -> Self {
        let mut widget_fields = BTreeMap::new();
        widget_fields.insert("size".to_owned(), Type::Int);
        widget_fields.insert("label".to_owned(), Type::String);
        let mut fields = BTreeMap::new();
        fields.insert(WIDGET.to_owned(), widget_fields);

        // `label` is a proto2 singular field: explicit presence regardless of
        // value.
        let mut label_set = BTreeSet::new();
        label_set.insert("label".to_owned());
        let mut proto2_fields = BTreeMap::new();
        proto2_fields.insert(WIDGET.to_owned(), label_set);

        Self {
            fields,
            defaults: BTreeMap::new(),
            oneof_fields: BTreeMap::new(),
            proto2_fields,
            enum_constants: BTreeMap::new(),
        }
    }
}

impl DescriptorProvider for WidgetDescriptorProvider {
    fn field_type(&self, type_name: &str, field: &str) -> Option<Type> {
        self.fields
            .get(type_name)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    fn message_fields(&self, type_name: &str) -> Option<&BTreeMap<String, Type>> {
        self.fields.get(type_name)
    }

    fn has_message_type(&self, type_name: &str) -> bool {
        self.fields.contains_key(type_name)
    }

    fn field_default(&self, type_name: &str, field: &str) -> Option<&Value> {
        self.defaults
            .get(type_name)
            .and_then(|defaults| defaults.get(field))
    }

    fn field_presence_rule(&self, type_name: &str, field: &str) -> FieldPresenceRule {
        if self
            .proto2_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field))
        {
            return FieldPresenceRule::Explicit;
        }
        if self.fields.contains_key(type_name) {
            return FieldPresenceRule::ZeroValueAbsence;
        }
        FieldPresenceRule::Unknown
    }

    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant> {
        self.enum_constants.get(fq_name)
    }

    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.enum_constants
    }

    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.fields
    }

    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.defaults
    }

    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.oneof_fields
    }

    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.proto2_fields
    }
}

/// Builds a `test.Widget` object value with the supplied field values.
fn widget(fields: Vec<(&str, Value)>) -> Value {
    Value::Object {
        type_name: WIDGET.to_owned(),
        fields: fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<Vec<_>>()
            .into(),
    }
}

/// Builds an environment whose descriptor metadata comes from a custom provider
/// and that declares a `w: test.Widget` variable.
fn widget_env() -> Env {
    Env::builder()
        .with_variable("w", Type::Message(WIDGET.to_owned()))
        .with_descriptor_provider(Arc::new(WidgetDescriptorProvider::new()))
        .build()
}

// ---------------------------------------------------------------------------
// Item 1: custom DescriptorProvider drives both checker and runtime.
// ---------------------------------------------------------------------------

#[test]
fn custom_provider_resolves_field_select_type_in_checker() {
    let env = widget_env();
    // The checker resolves `w.size` to Int purely through the custom provider's
    // `field_type` / `message_fields` queries.
    let program = env.compile("w.size").expect("w.size must type-check");
    assert_eq!(program.output_type(), &Type::Int);

    let program = env.compile("w.label").expect("w.label must type-check");
    assert_eq!(program.output_type(), &Type::String);
}

#[test]
fn custom_provider_drives_runtime_field_select() {
    let env = widget_env();
    let mut activation = Activation::new();
    activation.insert(
        "w",
        widget(vec![
            ("size", Value::Int(42)),
            ("label", Value::String("hello".to_owned().into())),
        ]),
    );

    let program = env.compile("w.size").unwrap();
    assert_eq!(program.eval(&activation).unwrap(), Value::Int(42));

    let program = env.compile("w.label").unwrap();
    assert_eq!(
        program.eval(&activation).unwrap(),
        Value::String("hello".to_owned().into())
    );
}

#[test]
fn custom_provider_drives_has_presence_rules() {
    let env = widget_env();
    let mut activation = Activation::new();
    // `size` is a proto3 scalar at its zero value → absent.
    // `label` is a proto2 singular field set to its zero value → present
    //   (explicit presence), proving the provider's `field_presence_rule`
    //   distinguishes the two.
    activation.insert(
        "w",
        widget(vec![
            ("size", Value::Int(0)),
            ("label", Value::String(String::new().into())),
        ]),
    );

    let program = env
        .compile("!has(w.size) && has(w.label)")
        .expect("has() over custom-provider fields must type-check");
    assert_eq!(program.eval(&activation).unwrap(), Value::Bool(true));
}

#[test]
fn custom_provider_size_present_when_non_zero() {
    let env = widget_env();
    let mut activation = Activation::new();
    activation.insert(
        "w",
        widget(vec![
            ("size", Value::Int(7)),
            ("label", Value::String("x".to_owned().into())),
        ]),
    );
    let program = env.compile("has(w.size)").unwrap();
    assert_eq!(program.eval(&activation).unwrap(), Value::Bool(true));
}

// ---------------------------------------------------------------------------
// Item 2 (negative): a registered type with an unknown field errors gracefully.
// ---------------------------------------------------------------------------

#[test]
fn custom_provider_unknown_field_select_checks_leniently_and_errors_at_runtime() {
    let env = widget_env();
    // `w.missing` selects a field the provider does not declare on a type it
    // *does* know about. The checker is permissive: field selection on a known
    // message type that the provider cannot resolve deduces `Dyn` rather than
    // panicking or rejecting. The graceful "no such field" error is surfaced at
    // evaluation time, not check time.
    let program = env
        .compile("w.missing")
        .expect("unknown-field selection checks leniently as Dyn, not a check error");
    assert_eq!(program.output_type(), &Type::Dyn);

    let mut activation = Activation::new();
    activation.insert("w", widget(vec![("size", Value::Int(1))]));
    let error = program
        .eval(&activation)
        .expect_err("selecting an undeclared field must be a graceful eval error");
    assert!(
        error.to_string().contains("no_such_field"),
        "expected a no_such_field eval error, got: {error}"
    );
}

#[test]
fn custom_provider_unknown_field_has_is_eval_error_not_panic() {
    let env = widget_env();
    let mut activation = Activation::new();
    activation.insert("w", widget(vec![("size", Value::Int(1))]));

    // `has(w.missing)` on a known type with an unknown field must surface a
    // graceful eval error (no_such_field), never a panic. Use the unchecked
    // path so the checker does not reject it first, isolating the evaluator's
    // descriptor-miss handling.
    let parsed = env.parse("has(w.missing)").expect("parse must succeed");
    let program = env
        .compile_unchecked_ast(parsed)
        .expect("unchecked compile must succeed");
    let outcome = program.eval(&activation);
    let error = outcome.expect_err("has() on an unknown field must be an eval error");
    assert!(
        error.to_string().contains("no_such_field"),
        "expected a no_such_field eval error, got: {error}"
    );
}

// ---------------------------------------------------------------------------
// Item 3: interaction rule between explicit provider and per-type registration.
// ---------------------------------------------------------------------------

#[test]
#[should_panic(expected = "with_descriptor_provider")]
fn per_type_registration_after_explicit_provider_panics() {
    // Installing a custom provider and then calling a per-type registration is a
    // programming error: the explicit provider is authoritative.
    let _ = Env::builder()
        .with_descriptor_provider(Arc::new(WidgetDescriptorProvider::new()))
        .with_message_type_fields(WIDGET, BTreeMap::new());
}

#[test]
#[should_panic(expected = "per-type")]
fn explicit_provider_after_per_type_registration_panics() {
    // The reverse order is equally a programming error: the accumulated
    // flat-map data would be silently discarded.
    let mut fields = BTreeMap::new();
    fields.insert("size".to_owned(), Type::Int);
    let _ = Env::builder()
        .with_message_type_fields(WIDGET, fields)
        .with_descriptor_provider(Arc::new(WidgetDescriptorProvider::new()));
}

#[test]
#[should_panic(expected = "custom")]
fn post_build_mutator_panics_on_custom_provider_env() {
    // The post-build `Env::with_*` convenience mutators are flat-map-only and
    // must reject an environment built from a custom provider rather than
    // silently snapshotting it.
    let env = widget_env();
    let _ = env.with_message_type_fields("test.Other", BTreeMap::new());
}

#[test]
fn flat_map_registration_path_still_works_without_explicit_provider() {
    // Sanity check that the default flat-map path is unaffected by the new
    // override field: registrations accumulate and resolve as before.
    let mut fields = BTreeMap::new();
    fields.insert("size".to_owned(), Type::Int);
    let env = Env::builder()
        .with_variable("w", Type::Message(WIDGET.to_owned()))
        .with_message_type_fields(WIDGET, fields)
        .build();
    let program = env.compile("w.size").expect("w.size must type-check");
    assert_eq!(program.output_type(), &Type::Int);
}

// ---------------------------------------------------------------------------
// Item 4: stateful (closure-backed) host functions.
// ---------------------------------------------------------------------------

#[test]
fn stateful_host_function_captures_arc_counter() {
    // A closure that captures an `Arc<AtomicUsize>` proves host functions can
    // hold state and that the captured state is `Send + Sync` (required by the
    // `HostFunction` bound).
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_for_closure = Arc::clone(&counter);

    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![Type::Int],
        Type::Int,
        move |args: &[Value]| match args {
            [Value::Int(n)] => {
                counter_for_closure.fetch_add(1, Ordering::SeqCst);
                EvalResult::Value(Value::Int(n + 1))
            }
            _ => EvalResult::Error(ErrorSet::eval("increment: expected one int argument")),
        },
    )
    .with_overload_id("increment_int")]);

    let env = Env::builder().with_host_function("increment", decl).build();

    let program = env
        .compile("increment(increment(increment(0)))")
        .expect("host function call must type-check");
    let result = program.eval(&Activation::new()).expect("eval must succeed");

    // Three nested calls → result 3, counter incremented exactly three times.
    assert_eq!(result, Value::Int(3));
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

#[test]
fn stateful_host_function_shares_state_across_programs() {
    // The same captured counter is observed across two independently compiled
    // programs from the same environment, confirming the closure's state lives
    // with the binding, not the program.
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_for_closure = Arc::clone(&counter);

    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![],
        Type::Int,
        move |_args: &[Value]| {
            let previous = counter_for_closure.fetch_add(1, Ordering::SeqCst);
            EvalResult::Value(Value::Int(previous as i64))
        },
    )
    .with_overload_id("tick_uint")]);

    let env = Env::builder().with_host_function("tick", decl).build();
    let activation = Activation::new();

    let first = env.compile("tick()").unwrap();
    assert_eq!(first.eval(&activation).unwrap(), Value::Int(0));

    let second = env.compile("tick()").unwrap();
    assert_eq!(second.eval(&activation).unwrap(), Value::Int(1));

    assert_eq!(counter.load(Ordering::SeqCst), 2);
}
