//! Core CEL evaluation: literals, parsing, identifier/namespace resolution,
//! equality, comparison, indexing, size, membership, and basic message/map literals.

use cel::ast::{BinaryOp, Expr};
use cel::{Activation, Env, ErrorKind, ParsedAst, Type, Value};

mod common;
use common::{eval, eval_error, eval_error_with_activation};

#[test]
fn evals_integer_uint_double_bool_null_and_strings() {
    let env = Env::default();

    assert_eq!(eval(&env, "17"), Value::Int(17));
    assert_eq!(eval(&env, "0x10u"), Value::Uint(16));
    assert_eq!(eval(&env, "-2.3e+1"), Value::Double(-23.0));
    assert_eq!(eval(&env, ".99"), Value::Double(0.99));
    assert_eq!(eval(&env, "false"), Value::Bool(false));
    assert_eq!(eval(&env, "null"), Value::Null);
    assert_eq!(eval(&env, r#""\u270c""#), Value::String("✌".to_owned()));
    assert_eq!(
        eval(&env, r#""\U0001f431""#),
        Value::String("🐱".to_owned())
    );
    assert_eq!(
        eval(&env, r#""\a\b\f\n\r\t\v\"\'\\""#),
        Value::String("\u{0007}\u{0008}\u{000c}\n\r\t\u{000b}\"'\\".to_owned())
    );
    assert_eq!(eval(&env, r#""\?\`""#), Value::String("?`".to_owned()));
}

#[test]
fn evals_bytes_lists_maps_and_bound_identifiers() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(123));

    assert_eq!(
        env.compile("x").unwrap().eval(&activation).unwrap(),
        Value::Int(123)
    );
    assert_eq!(
        env.compile("b'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(vec![0, 255])
    );
    assert_eq!(
        env.compile("br'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(br"\000\xff".to_vec())
    );
    assert_eq!(
        env.compile("bR'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(br"\000\xff".to_vec())
    );
    assert_eq!(
        env.compile("[17, 'pancakes']")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::List(vec![Value::Int(17), Value::String("pancakes".to_owned())])
    );
    assert_eq!(
        env.compile(r#"{"k":"v"}"#)
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Map(vec![(
            Value::String("k".to_owned()),
            Value::String("v".to_owned())
        )])
    );
}

#[test]
fn compiles_native_parsed_ast_without_source_text() {
    let env = Env::default();
    let parsed = ParsedAst::from_expr(
        "",
        Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Ident("x".to_owned())),
            right: Box::new(Expr::Literal(Value::Int(2))),
        },
    );
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(3));

    let program = env.compile_ast(parsed).unwrap();

    assert_eq!(program.eval(&activation).unwrap(), Value::Int(5));
}

#[test]
fn checks_qualified_select_prefix_declarations() {
    let env = Env::builder()
        .with_variable(
            "a.b",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .build();

    let checked = env.check(env.parse("a.b.single_int64").unwrap()).unwrap();

    // `checked.proto` treats dotted identifiers as the longest select prefix
    // that resolves to a declaration. Once `a.b` resolves, the remaining
    // `.single_int64` is ordinary field selection on that message type.
    assert_eq!(checked.output_type(), &Type::Int);
}

#[test]
fn namespace_container_lookup_prefers_container_qualified_bindings() {
    let env = Env::builder().with_container("x").build();
    let mut activation = Activation::new();
    activation.insert("x.y", Value::Bool(true));
    activation.insert("y", Value::String("false".to_owned()));

    // cel-spec namespace.self_eval_container_lookup says `y` resolves as
    // `x.y` when the environment container is `x`, even when a global `y`
    // binding is also present.
    assert_eq!(
        env.compile("y").unwrap().eval(&activation).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn namespace_container_lookup_observes_shadowing_order() {
    let env = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::Bool(true));
    activation.insert("y", Value::String("string".to_owned()));

    // cel-spec namespace_shadowing.basic covers multi-segment containers and
    // requires the container-qualified declaration to shadow the global one.
    assert_eq!(
        env.compile("y").unwrap().eval(&activation).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn absolute_namespace_identifiers_ignore_container_lookup() {
    let env = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::String("com.example.y".to_owned()));
    activation.insert("y", Value::String("y".to_owned()));
    activation.insert(
        "com.example.y.z",
        Value::String("com.example.y.z".to_owned()),
    );
    activation.insert("y.z", Value::String("y.z".to_owned()));

    // cel-spec namespace_shadowing.disambiguation uses `.y` to force global
    // name resolution even when the environment container has `com.example.y`.
    assert_eq!(
        env.compile(".y").unwrap().eval(&activation).unwrap(),
        Value::String("y".to_owned())
    );
    // The same absolute-root marker must carry through dotted identifiers so
    // future namespace selector fixtures can resolve `.y.z` globally.
    assert_eq!(
        env.compile(".y.z").unwrap().eval(&activation).unwrap(),
        Value::String("y.z".to_owned())
    );
}

#[test]
fn unbound_identifier_is_runtime_error() {
    let env = Env::default();
    let error = env
        .compile("missing")
        .unwrap()
        .eval(&Activation::new())
        .unwrap_err();

    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(error.errors()[0].message().contains("undeclared reference"));
}

#[test]
fn evals_parentheses_unary_logic_and_conditionals() {
    let env = Env::default();

    assert_eq!(eval(&env, "((((7))))"), Value::Int(7));
    assert_eq!(
        eval(&env, "--------------------------------19"),
        Value::Int(19)
    );
    assert_eq!(eval(&env, "!!!!!!!!!!!!!!!!true"), Value::Bool(true));
    assert_eq!(eval(&env, "true ? 1 : 2"), Value::Int(1));
    assert_eq!(
        eval(&env, "false ? 'foo' : 'bar'"),
        Value::String("bar".to_owned())
    );
    assert_eq!(eval(&env, "false && missing"), Value::Bool(false));
    assert_eq!(eval(&env, "missing || true"), Value::Bool(true));
    assert_eq!(
        eval(&env, "(2 / 0 > 3 ? false : true) && false"),
        Value::Bool(false)
    );
    assert_eq!(
        eval(&env, "(2 / 0 > 3 ? false : true) || true"),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, "(1 / 0 != 0) && false"), Value::Bool(false));
    assert_eq!(eval(&env, "true || (1 / 0 != 0)"), Value::Bool(true));
}

#[test]
fn equality_with_error_operands_reports_no_matching_overload() {
    let env = Env::default();

    for source in [
        "1 / 0 != 0",
        "1 / 0 == 0",
        "0 != 1 / 0",
        "0 == 1 / 0",
        "true && 1 / 0 != 0",
        "true && 0 != 1 / 0",
        "1 / 0 != 0 && true",
        "false || 1 / 0 != 0",
        "false || 0 == 1 / 0",
        "1 / 0 != 0 || false",
    ] {
        let error = env
            .compile(source)
            .unwrap()
            .eval(&Activation::new())
            .unwrap_err();
        assert!(
            error.errors()[0].message().contains("no matching overload"),
            "{source} should report CEL overload failure, got {:?}",
            error.errors()
        );
    }
}

#[test]
fn map_literals_reject_invalid_and_duplicate_keys() {
    let env = Env::default();

    assert!(env
        .compile("{1.0: 'bad'}")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("{1: 'a', 1u: 'b'}")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
}

#[test]
fn message_literals_reject_duplicate_field_names() {
    let env = Env::default();

    // CEL's aggregate literal rules reject duplicate message field names, just
    // as map literals reject duplicate keys.
    let error = eval_error(&env, "TestAllTypes{single_int64: 1, single_int64: 2}");
    assert!(
        error.contains("duplicate message field"),
        "expected duplicate field error, got {error:?}"
    );
}

#[test]
fn evals_equality_comparisons_indexing_and_size() {
    let env = Env::default();

    assert_eq!(eval(&env, "1 == 1"), Value::Bool(true));
    assert_eq!(eval(&env, "1 != 2"), Value::Bool(true));
    assert_eq!(eval(&env, "2 / 1 > 1"), Value::Bool(true));
    assert_eq!(
        eval(&env, "[1.0, 2.0, 3] == [1u, 2, 3u]"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "{'k':'v','k1':'v1'} == {'k1':'v1','k':'v'}"),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, "[0, 1, 2, 3][2]"), Value::Int(2));
    assert_eq!(
        eval(&env, "{0: 'zero', 1: 'one'}[1]"),
        Value::String("one".to_owned())
    );
    assert_eq!(eval(&env, "size([])"), Value::Int(0));
    assert_eq!(eval(&env, "size([1, 2, 3])"), Value::Int(3));
    assert_eq!(eval(&env, "size({})"), Value::Int(0));
    assert_eq!(
        eval(&env, "size({1: 'one', 2: 'two', 3: 'three'})"),
        Value::Int(3)
    );
    assert_eq!(eval(&env, "size([[[0]]])"), Value::Int(1));
    assert_eq!(eval(&env, "size({'a': 1, 'b': 2})"), Value::Int(2));
}

#[test]
fn evals_bound_comparisons_from_activation_values() {
    let env = Env::default();
    let eval_with_x = |source: &str, x: Value| {
        let mut activation = Activation::new();
        activation.insert("x", x);
        env.compile(source).unwrap().eval(&activation).unwrap()
    };

    assert_eq!(
        eval_with_x("x > b'\\x00'", Value::Bytes(vec![0])),
        Value::Bool(false)
    );
    assert_eq!(eval_with_x("123 <= x", Value::Int(124)), Value::Bool(true));
    assert_eq!(
        eval_with_x("false < x", Value::Bool(true)),
        Value::Bool(true)
    );
    assert_eq!(
        eval_with_x("x != 9.8", Value::Double(9.8)),
        Value::Bool(false)
    );
    assert_eq!(
        eval_with_x(
            "{'a':'b','c':'d'} != x",
            Value::Map(vec![
                (Value::String("c".to_owned()), Value::String("d".to_owned())),
                (Value::String("a".to_owned()), Value::String("b".to_owned())),
            ])
        ),
        Value::Bool(false)
    );
    assert_eq!(eval_with_x("x == null", Value::Null), Value::Bool(true));
    assert_eq!(
        eval_with_x(
            "[1, 2] == x",
            Value::List(vec![Value::Int(2), Value::Int(1)])
        ),
        Value::Bool(false)
    );
    assert_eq!(
        eval_with_x("'abcd' >= x", Value::String("abc".to_owned())),
        Value::Bool(true)
    );
    assert_eq!(
        eval_with_x("999u == x", Value::Uint(1000)),
        Value::Bool(false)
    );

    let mut activation = Activation::new();
    activation.insert("x", Value::Null);
    let error = env
        .compile("null < x")
        .unwrap()
        .eval(&activation)
        .unwrap_err();
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(error.errors()[0].message().contains("no such overload"));
}

#[test]
fn evals_membership_selectors_and_string_receiver_methods() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "x",
        Value::Map(vec![(Value::String("name".to_owned()), Value::Int(1024))]),
    );

    assert_eq!(eval(&env, "3 in [5, 4, 3, 2, 1]"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'hawaiian' in ['meat', 'veggie']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "3.0 in {1: 1, 2: 2, 3u: 3}"), Value::Bool(true));
    assert_eq!(eval(&env, "'empty' in []"), Value::Bool(false));
    assert_eq!(
        eval(&env, "'elem' in ['elem', 'elemA', 'elemB']"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'not' in ['elem1', 'elem2', 'elem3']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'elem' in [1, 'elem', 2]"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'elem' in [1u, 'str', 2, b'bytes']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'empty' in {}"), Value::Bool(false));
    assert_eq!(
        eval(&env, "'key' in {'key':'1', 'other':'2'}"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'key' in {'lock':1, 'gate':2}"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'key' in {3:3.0, 'key':2u}"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'key' in {1u:'str', 2:b'bytes'}"),
        Value::Bool(false)
    );
    assert_eq!(
        env.compile("x.name").unwrap().eval(&activation).unwrap(),
        Value::Int(1024)
    );
    assert_eq!(eval(&env, "{'while': 1}.while"), Value::Int(1));
    assert_eq!(eval(&env, "'foobar'.startsWith('foo')"), Value::Bool(true));
    assert_eq!(eval(&env, "'foobar'.endsWith('foo')"), Value::Bool(false));
    assert_eq!(eval(&env, "'Straße'.contains('aß')"), Value::Bool(true));
    assert_eq!(eval(&env, "'hubba'.matches('ubb')"), Value::Bool(true));
    assert_eq!(eval(&env, "''.matches('foo|bar')"), Value::Bool(false));
    assert_eq!(eval(&env, "'cows'.matches('')"), Value::Bool(true));
    assert_eq!(eval(&env, "'grey'.matches('gr(a|e)y')"), Value::Bool(true));
    assert_eq!(eval(&env, "'mañana'.matches('a+ñ+a+')"), Value::Bool(true));
    assert_eq!(
        eval(
            &env,
            "'\\U0001F431\\U0001F600\\U0001F600'.matches('(a|\\U0001F600){2}')"
        ),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'a' + 'ÿ' + '\\U0001F431'"),
        Value::String("aÿ🐱".to_owned())
    );
    assert_eq!(
        eval(&env, "b'abc' + b'def'"),
        Value::Bytes(b"abcdef".to_vec())
    );
}

#[test]
fn evals_map_has_and_quoted_field_selectors_from_cel_spec() {
    let env = Env::default();

    // These cases mirror cel-spec's fields.textproto map_has and
    // quoted_map_fields sections. `has` must inspect field presence without
    // turning absent map keys into ordinary evaluation errors.
    for (source, expected) in [
        ("has({'a': 1, 'b': 2}.a)", true),
        ("has({'a': 1, 'b': 2}.c)", false),
        ("has({}.a)", false),
        ("{'/api/v1': true, '/api/v2': false}.`/api/v1`", true),
        (
            "{'content-type': 'application/json', 'content-length': 145}.`content-type` == 'application/json'",
            true,
        ),
        ("has({'/api/v1': true, '/api/v2': false}.`/api/v3`)", false),
        (
            "has({'content-type': 'application/json', 'content-length': 145}.`content-type`)",
            true,
        ),
        ("has({'foo.txt': 32, 'bar.csv': 1024}.`foo.txt`)", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    assert_eq!(
        eval(&env, "{'foo.txt': 32, 'bar.csv': 1024}.`foo.txt`"),
        Value::Int(32)
    );
}

#[test]
fn evals_explicit_message_literals_and_parse_whitespace_from_cel_spec() {
    let env = Env::default();

    // cel-spec parse.repeat.message_literal selects an explicitly initialized
    // protobuf field. Descriptor-free defaults below are intentionally scoped
    // to the proto3 conformance messages used by parser/proto empty-field
    // fixtures.
    assert_eq!(
        eval(
            &env,
            "TestAllTypes{single_int32: 5, single_sint64: 30}.single_sint64",
        ),
        Value::Int(30)
    );

    // cel-spec parse.struct_field_names allows reserved identifiers as message
    // field names as long as the grammar position is a struct field.
    assert_eq!(
        eval(&env, "TestAllTypes{as: true, while: false}.as"),
        Value::Bool(true)
    );

    let namespaced = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();
    assert_eq!(
        eval(
            &namespaced,
            "TestAllTypes{single_float: 3.1416}.single_float",
        ),
        Value::Double(f64::from(f32::from_bits(0x4049_0ff9)))
    );

    // cel-spec parse.struct_field_names compares the object literal result
    // against the fully-qualified protobuf message name from the environment
    // container even when the CEL source uses an unqualified type name.
    assert_eq!(
        eval(&namespaced, "TestAllTypes{as: true}"),
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: vec![("as".to_owned(), Value::Bool(true))],
        }
    );
    let imported = Env::builder()
        .with_type_import("cel.expr.conformance.proto3.TestAllTypes")
        .build();
    assert_eq!(
        eval(&imported, "TestAllTypes{single_int64: 7}.single_int64"),
        Value::Int(7)
    );

    // cel-spec parse.nest.message_literal and parse.repeat.select exercise
    // default proto3 message/scalar selection through deeply nested message
    // literals. The explicitly initialized child payload is not selected by
    // the outer `.payload` expression, so the proto3 default int64 is returned.
    let nested_payload = "NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{payload: TestAllTypes{single_int64: 137}}}}}}}}}}}}.payload.single_int64";
    assert_eq!(eval(&namespaced, nested_payload), Value::Int(0));
    assert_eq!(
        eval(
            &namespaced,
            "NestedTestAllTypes{}.child.child.child.child.child.child.child.child.child.child.payload.single_int32"
        ),
        Value::Int(0)
    );

    // cel-spec proto3.empty_field and dynamic.* unset-field cases define the
    // default values for the currently modeled descriptor-free proto3 fields.
    for (source, expected) in [
        ("TestAllTypes{}.single_fixed32", Value::Uint(0)),
        ("TestAllTypes{}.single_nested_message.bb", Value::Int(0)),
        ("TestAllTypes{}.repeated_int64", Value::List(Vec::new())),
        (
            "TestAllTypes{}.repeated_nested_enum",
            Value::List(Vec::new()),
        ),
        (
            "TestAllTypes{}.repeated_nested_message",
            Value::List(Vec::new()),
        ),
        ("TestAllTypes{}.map_string_string", Value::Map(Vec::new())),
        ("TestAllTypes{}.map_bool_int64", Value::Map(Vec::new())),
        ("TestAllTypes{}.map_int32_enum", Value::Map(Vec::new())),
        ("TestAllTypes{}.list_value", Value::List(Vec::new())),
        ("TestAllTypes{}.single_struct", Value::Map(Vec::new())),
        ("TestAllTypes{}.single_value", Value::Null),
    ] {
        assert_eq!(eval(&namespaced, source), expected, "{source}");
    }

    // cel-spec parse.whitespace/comments permit whitespace and line comments
    // between any tokens, including absolute type names and message literals.
    let spaced = "[ . cel. expr .conformance. proto3. TestAllTypes { single_int64 : int ( 17 ) } . single_int64 ] [ 0 ] == ( 18 - 1 ) && ! false ? 1 : 2";
    assert_eq!(eval(&env, spaced), Value::Int(1));

    let commented = "[// @\n.// @\ncel.// @\nexpr// @\n.conformance.// @\nproto3.// @\nTestAllTypes// @\n{// @\nsingle_int64// @\n:// @\nint// @\n(// @\n17// @\n)// @\n}// @\n.// @\nsingle_int64// @\n]// @\n[// @\n0// @\n]// @\n==// @\n(// @\n18// @\n-// @\n1// @\n)// @\n&&// @\n!// @\nfalse// @\n?// @\n1// @\n:// @\n2";
    assert_eq!(eval(&env, commented), Value::Int(1));
}

#[test]
fn evals_qualified_identifier_resolution_from_cel_spec() {
    let env = Env::default();

    let mut namespace_qualified = Activation::new();
    namespace_qualified.insert("x.y", Value::Bool(true));
    assert_eq!(
        env.compile("x.y")
            .unwrap()
            .eval(&namespace_qualified)
            .unwrap(),
        Value::Bool(true)
    );

    let mut qualified = Activation::new();
    qualified.insert("a.b.c", Value::String("yeah".to_owned()));
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&qualified).unwrap(),
        Value::String("yeah".to_owned())
    );

    let mut map_prefix = Activation::new();
    map_prefix.insert(
        "a.b",
        Value::Map(vec![(
            Value::String("c".to_owned()),
            Value::String("yeah".to_owned()),
        )]),
    );
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&map_prefix).unwrap(),
        Value::String("yeah".to_owned())
    );

    map_prefix.insert("a.b.c", Value::String("longest".to_owned()));
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&map_prefix).unwrap(),
        Value::String("longest".to_owned())
    );

    let mut list_prefix = Activation::new();
    list_prefix.insert(
        "a.b",
        Value::List(vec![Value::String("pancakes".to_owned())]),
    );
    assert!(
        eval_error_with_activation(&env, "a.b.pancakes", &list_prefix).contains(
            "type 'list_type:<elem_type:<primitive:STRING > > ' does not support field selection"
        )
    );

    let mut int_binding = Activation::new();
    int_binding.insert("a", Value::Int(15));
    assert!(eval_error_with_activation(&env, "a.pancakes", &int_binding)
        .contains("type 'int64_type' does not support field selection"));

    assert!(eval_error(&env, "{3.3:15.15, 1.0: 5}[1.0]").contains("unsupported key type"));
    assert!(eval_error(&env, "{null:false}[null]").contains("unsupported key type"));
    assert!(eval_error(&env, "{'k':'v1', 'k':'v2'}").contains("Failed with repeated key"));
    assert!(eval_error(&env, "{1:'v1', 1u:'v2'}").contains("Failed with repeated key"));
}

#[test]
fn octal_byte_escapes_require_three_digits_and_byte_range() {
    let env = Env::default();

    assert!(env.compile(r#""\1""#).is_err());
    assert!(env.compile(r#""\12""#).is_err());
    assert!(env.compile(r#""\400""#).is_err());
    assert_eq!(
        env.compile(r#""\377""#)
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("\u{00ff}".to_owned())
    );
}
