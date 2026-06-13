//! Static checker type deduction and declared-overload dispatch
//! (literal/initializer type deduction, declared function result types, host-function dispatch).

use cel::{
    Activation, Env, EnvBuilder, EvalResult, FunctionDecl, FunctionOverload, HostFunctionDecl,
    HostFunctionOverload, Type, UnknownSet, Value,
};

mod common;
use common::with_proto3_test_all_types;

#[test]
fn checks_cel_spec_type_deduction_literals_and_initializers() {
    let env = Env::default();
    let checked_type = |env: &Env, source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // cel-spec type_deduction.constant_literals defines the primitive and null
    // result types that the checker must report for source literals.
    for (source, expected) in [
        ("true", Type::Bool),
        ("42", Type::Int),
        ("42u", Type::Uint),
        ("0.1", Type::Double),
        (r#""test""#, Type::String),
        (r#"b"test""#, Type::Bytes),
        ("null", Type::Null),
    ] {
        assert_eq!(checked_type(&env, source), expected, "{source}");
    }

    // cel-spec type_deduction.complex_initializers covers homogeneous list
    // and map aggregate types plus descriptor-free protobuf message literals.
    assert_eq!(checked_type(&env, "[1]"), Type::List(Box::new(Type::Int)));
    assert_eq!(
        checked_type(&env, "{'abc': 123}"),
        Type::Map(Box::new(Type::String), Box::new(Type::Int))
    );
    let proto3 =
        with_proto3_test_all_types(Env::builder().with_container("cel.expr.conformance.proto3"))
            .build();
    assert_eq!(
        checked_type(&proto3, "TestAllTypes{single_int64: 1}"),
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned())
    );
    let imported_proto3 = with_proto3_test_all_types(
        Env::builder().with_type_import("cel.expr.conformance.proto3.TestAllTypes"),
    )
    .build();
    assert_eq!(
        checked_type(
            &imported_proto3,
            "TestAllTypes{single_int64: 1}.single_int64"
        ),
        Type::Int
    );

    // These first field/index/function cases use stable TestAllTypes fields
    // and standard string receiver typing, so they can be checked before the
    // full declaration and overload registry exists.
    for (source, expected) in [
        ("TestAllTypes{single_int64: 1}.single_int64", Type::Int),
        (
            "TestAllTypes{}.repeated_int64",
            Type::List(Box::new(Type::Int)),
        ),
        (
            "TestAllTypes{}.map_bool_int64",
            Type::Map(Box::new(Type::Bool), Box::new(Type::Int)),
        ),
        ("TestAllTypes{}.standalone_enum", Type::Int),
        (
            "TestAllTypes{}.repeated_nested_enum",
            Type::List(Box::new(Type::Int)),
        ),
        (
            "TestAllTypes{}.map_int32_enum",
            Type::Map(Box::new(Type::Int), Box::new(Type::Int)),
        ),
    ] {
        assert_eq!(checked_type(&proto3, source), expected, "{source}");
    }
    assert_eq!(checked_type(&env, "['foo'][0]"), Type::String);
    assert_eq!(checked_type(&env, "{'abc': 123}['abc']"), Type::Int);
    let bool_error = env.check(env.parse("bool(1)").unwrap()).unwrap_err();
    assert!(
        bool_error.errors()[0]
            .message()
            .contains("found no matching overload for 'bool' applied to '(int)'"),
        "unexpected check error for bool(1): {:?}",
        bool_error.errors()
    );
    assert_eq!(checked_type(&env, "bool(dyn(1))"), Type::Bool);
    for (source, expected) in [
        (
            "bytes(1)",
            "found no matching overload for 'bytes' applied to '(int)'",
        ),
        (
            "double(true)",
            "found no matching overload for 'double' applied to '(bool)'",
        ),
        (
            "duration(1)",
            "found no matching overload for 'duration' applied to '(int)'",
        ),
        (
            "int(true)",
            "found no matching overload for 'int' applied to '(bool)'",
        ),
        (
            "timestamp(true)",
            "found no matching overload for 'timestamp' applied to '(bool)'",
        ),
        (
            "uint(true)",
            "found no matching overload for 'uint' applied to '(bool)'",
        ),
        (
            "string([1])",
            "found no matching overload for 'string' applied to '(list<int>)'",
        ),
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0].message().contains(expected),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    for (source, expected) in [
        ("bytes(dyn(1))", Type::Bytes),
        ("double(dyn(true))", Type::Double),
        ("duration(dyn(1))", Type::WellKnown("duration".to_owned())),
        ("int(dyn(true))", Type::Int),
        (
            "timestamp(dyn(true))",
            Type::WellKnown("timestamp".to_owned()),
        ),
        ("uint(dyn(true))", Type::Uint),
        ("string(dyn([1]))", Type::String),
    ] {
        assert_eq!(checked_type(&env, source), expected, "{source}");
    }
    assert_eq!(
        checked_type(&env, "('foo' + 'bar').startsWith('foo')"),
        Type::Bool
    );
    for (source, expected) in [
        (
            "1 + true",
            "found no matching overload for '_+_' applied to '(int, bool)'",
        ),
        (
            "1 - 'x'",
            "found no matching overload for '_-_' applied to '(int, string)'",
        ),
        (
            "[0] < [1]",
            "found no matching overload for '_<_' applied to '(list<int>, list<int>)'",
        ),
        (
            "1 <= 'x'",
            "found no matching overload for '_<=_' applied to '(int, string)'",
        ),
        (
            "true > 1",
            "found no matching overload for '_>_' applied to '(bool, int)'",
        ),
        (
            "null >= null",
            "found no matching overload for '_>=_' applied to '(null_type, null_type)'",
        ),
        (
            "1 && true",
            "found no matching overload for '_&&_' applied to '(int, bool)'",
        ),
        (
            "'x' || false",
            "found no matching overload for '_||_' applied to '(string, bool)'",
        ),
        (
            "1.0 && 2.0",
            "found no matching overload for '_&&_' applied to '(double, double)'",
        ),
        (
            "null || true",
            "found no matching overload for '_||_' applied to '(null_type, bool)'",
        ),
        (
            "!1",
            "found no matching overload for '!_' applied to '(int)'",
        ),
        (
            "1.0 % 2.0",
            "found no matching overload for '_%_' applied to '(double, double)'",
        ),
        (
            "1 % 'x'",
            "found no matching overload for '_%_' applied to '(int, string)'",
        ),
        (
            "-(42u)",
            "found no matching overload for '-_' applied to '(uint)'",
        ),
        (
            "-false",
            "found no matching overload for '-_' applied to '(bool)'",
        ),
        (
            "-'x'",
            "found no matching overload for '-_' applied to '(string)'",
        ),
        (
            "1.getDate()",
            "found no matching overload for 'getDate' applied to '(int)'",
        ),
        (
            "'abc'.getFullYear()",
            "found no matching overload for 'getFullYear' applied to '(string)'",
        ),
        (
            "duration('1s').getDate()",
            "found no matching overload for 'getDate' applied to '(duration)'",
        ),
        (
            "timestamp('2024-01-01T00:00:00Z').getHours(1)",
            "found no matching overload for 'getHours' applied to '(timestamp, int)'",
        ),
        (
            "duration('1s').getHours('America/Los_Angeles')",
            "found no matching overload for 'getHours' applied to '(duration, string)'",
        ),
        (
            "1 == 'x'",
            "found no matching overload for '_==_' applied to '(int, string)'",
        ),
        (
            "true != b'b'",
            "found no matching overload for '_!=_' applied to '(bool, bytes)'",
        ),
        (
            "null == 1",
            "found no matching overload for '_==_' applied to '(null_type, int)'",
        ),
        (
            "'x' in [1, 2, 3]",
            "found no matching overload for '@in' applied to '(string, list<int>)'",
        ),
        (
            "1 in {'a': 1}",
            "found no matching overload for '@in' applied to '(int, map<string,int>)'",
        ),
        (
            "1 in 'abc'",
            "found no matching overload for '@in' applied to '(int, string)'",
        ),
        (
            "true in true",
            "found no matching overload for '@in' applied to '(bool, bool)'",
        ),
        (
            "1[0]",
            "found no matching overload for '_[_]' applied to '(int, int)'",
        ),
        (
            "[1, 2, 3]['x']",
            "found no matching overload for '_[_]' applied to '(list<int>, string)'",
        ),
        (
            "{'a': 1}[true]",
            "found no matching overload for '_[_]' applied to '(map<string,int>, bool)'",
        ),
        (
            "'x' ? 1 : 2",
            "found no matching overload for '_?_:_' applied to '(string, int, int)'",
        ),
        (
            "1 ? 'yes' : 'no'",
            "found no matching overload for '_?_:_' applied to '(int, string, string)'",
        ),
        (
            "'hello'.charAt('x')",
            "found no matching overload for 'charAt' applied to '(string, string)'",
        ),
        (
            "'hello'.substring('x')",
            "found no matching overload for 'substring' applied to '(string, string)'",
        ),
        (
            "'hello'.indexOf(1)",
            "found no matching overload for 'indexOf' applied to '(string, int)'",
        ),
        (
            "'hello'.lastIndexOf('x', 'y')",
            "found no matching overload for 'lastIndexOf' applied to '(string, string, string)'",
        ),
        (
            "'hello'.replace(1, 'x')",
            "found no matching overload for 'replace' applied to '(string, int, string)'",
        ),
        (
            "'hello'.replace('a', 'b', 'c')",
            "found no matching overload for 'replace' applied to '(string, string, string, string)'",
        ),
        (
            "'hello'.split(1)",
            "found no matching overload for 'split' applied to '(string, int)'",
        ),
        (
            "'hello'.split('a', 'b')",
            "found no matching overload for 'split' applied to '(string, string, string)'",
        ),
        (
            "'hi'.format('x')",
            "found no matching overload for 'format' applied to '(string, string)'",
        ),
        (
            "[1, 2, 3].join()",
            "found no matching overload for 'join' applied to '(list<int>)'",
        ),
        (
            "['a', 'b'].join(1)",
            "found no matching overload for 'join' applied to '(list<string>, int)'",
        ),
        (
            "'x'.slice(0, 1)",
            "found no matching overload for 'slice' applied to '(string, int, int)'",
        ),
        (
            "[1, 2, 3].slice('a', 1)",
            "found no matching overload for 'slice' applied to '(list<int>, string, int)'",
        ),
        (
            "'abc'.distinct()",
            "found no matching overload for 'distinct' applied to '(string)'",
        ),
        (
            "1.sort()",
            "found no matching overload for 'sort' applied to '(int)'",
        ),
        (
            "[1, 2, 3].flatten('depth')",
            "found no matching overload for 'flatten' applied to '(list<int>, string)'",
        ),
        (
            "math.bitAnd('a', 1)",
            "found no matching overload for 'math.bitAnd' applied to '(string, int)'",
        ),
        (
            "math.bitOr(1, 2.0)",
            "found no matching overload for 'math.bitOr' applied to '(int, double)'",
        ),
        (
            "math.bitNot(1.0)",
            "found no matching overload for 'math.bitNot' applied to '(double)'",
        ),
        (
            "math.abs('x')",
            "found no matching overload for 'math.abs' applied to '(string)'",
        ),
        (
            "math.ceil(1)",
            "found no matching overload for 'math.ceil' applied to '(int)'",
        ),
        (
            "math.isFinite('x')",
            "found no matching overload for 'math.isFinite' applied to '(string)'",
        ),
        (
            "math.sqrt(true)",
            "found no matching overload for 'math.sqrt' applied to '(bool)'",
        ),
        (
            "regex.extract(1, 'p')",
            "found no matching overload for 'regex.extract' applied to '(int, string)'",
        ),
        (
            "regex.replace('s', 'p', 1)",
            "found no matching overload for 'regex.replace' applied to '(string, string, int)'",
        ),
        (
            "sets.contains([1], 'x')",
            "found no matching overload for 'sets.contains' applied to '(list<int>, string)'",
        ),
        (
            "base64.encode('s')",
            "found no matching overload for 'base64.encode' applied to '(string)'",
        ),
        (
            "base64.decode(b'data')",
            "found no matching overload for 'base64.decode' applied to '(bytes)'",
        ),
        (
            "strings.quote(1)",
            "found no matching overload for 'strings.quote' applied to '(int)'",
        ),
        (
            "lists.range('x')",
            "found no matching overload for 'lists.range' applied to '(string)'",
        ),
        (
            "ip.isCanonical(1)",
            "found no matching overload for 'ip.isCanonical' applied to '(int)'",
        ),
        (
            "optional.of()",
            "found no matching overload for 'optional.of' applied to '()'",
        ),
        (
            "optional.of(1, 2)",
            "found no matching overload for 'optional.of' applied to '(int, int)'",
        ),
        (
            "optional.none(1)",
            "found no matching overload for 'optional.none' applied to '(int)'",
        ),
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0].message().contains(expected),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic relation operands preserve gradual typing: the checker records a
    // bool result and leaves concrete no-overload failures to runtime dispatch.
    assert_eq!(checked_type(&env, "dyn([0]) < [1]"), Type::Bool);
    // Dynamic logical operands also preserve gradual typing: the checker can
    // still infer the bool result, and runtime dispatch handles the concrete
    // short-circuit semantics.
    assert_eq!(checked_type(&env, "dyn(1) && true"), Type::Bool);
    assert_eq!(checked_type(&env, "false || dyn('x')"), Type::Bool);
    assert_eq!(checked_type(&env, "!dyn(1)"), Type::Bool);
    for source in [
        "'abc'.matches(1)",
        "'abc'.contains(1)",
        "1.matches('a')",
        "'abc'.startsWith('a', 'b')",
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0]
                .message()
                .contains("found no matching overload"),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic predicate arguments preserve gradual typing: the checker can
    // still infer the predicate result for a known string receiver, and runtime
    // overload dispatch remains responsible for the concrete value check.
    assert_eq!(checked_type(&env, "'abc'.matches(dyn(1))"), Type::Bool);
    assert_eq!(checked_type(&env, "size([1, 2])"), Type::Int);
    assert_eq!(checked_type(&env, "'suite'.size()"), Type::Int);
    for source in ["size(1)", "1.size()"] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0]
                .message()
                .contains("found no matching overload for 'size' applied to '(int)'"),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic arguments keep CEL's gradual-typing behavior: the checker cannot
    // pick a static size overload, so evaluation remains responsible for the
    // final no-overload diagnostic.
    assert_eq!(checked_type(&env, "size(dyn(1))"), Type::Int);
    assert_eq!(checked_type(&env, "strings.quote('suite')"), Type::String);
    assert_eq!(checked_type(&env, "'%s'.format(['suite'])"), Type::String);
}

#[test]
fn checks_cel_spec_network_extension_type_deduction() {
    let env = Env::default();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let net_ip = Type::Abstract {
        name: "net.IP".to_owned(),
        parameters: Vec::new(),
    };
    let net_cidr = Type::Abstract {
        name: "net.CIDR".to_owned(),
        parameters: Vec::new(),
    };

    // cel-spec network_ext asserts that IP and CIDR constructors produce
    // first-class `net.IP` and `net.CIDR` values. The checker should preserve
    // those opaque extension types rather than reporting the native subset as
    // dyn-only metadata.
    assert_eq!(checked_type("ip('192.168.0.1')"), net_ip);
    assert_eq!(checked_type("cidr('192.168.0.0/24')"), net_cidr);
    assert_eq!(
        checked_type("net.IP"),
        Type::Type(Box::new(Type::Abstract {
            name: "net.IP".to_owned(),
            parameters: Vec::new(),
        }))
    );
    assert_eq!(
        checked_type("net.CIDR"),
        Type::Type(Box::new(Type::Abstract {
            name: "net.CIDR".to_owned(),
            parameters: Vec::new(),
        }))
    );

    // The promoted network_ext cases also cover the bool/int receiver methods
    // and CIDR-to-IP/CIDR accessors used by the service checked-AST metadata.
    for source in [
        "isIP('192.168.0.1')",
        "ip.isCanonical('127.0.0.1')",
        "ip('127.0.0.1').isLoopback()",
        "cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))",
        "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/25'))",
    ] {
        assert_eq!(checked_type(source), Type::Bool, "{source}");
    }
    assert_eq!(checked_type("ip('192.168.0.1').family()"), Type::Int);
    assert_eq!(checked_type("cidr('192.168.0.0/24').ip()"), {
        Type::Abstract {
            name: "net.IP".to_owned(),
            parameters: Vec::new(),
        }
    });
    assert_eq!(checked_type("cidr('192.168.0.1/24').masked()"), {
        Type::Abstract {
            name: "net.CIDR".to_owned(),
            parameters: Vec::new(),
        }
    });
    assert_eq!(
        checked_type("cidr('192.168.0.0/24').prefixLength()"),
        Type::Int
    );
}

#[test]
fn checks_cel_spec_type_deduction_check_only_optionals_and_empty_lists() {
    let env = Env::default();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let optional_int = Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![Type::Int],
    };
    let optional_dyn = Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![Type::Dyn],
    };
    let nested_empty_list_type = (0..5).fold(Type::Dyn, |inner, _| Type::List(Box::new(inner)));

    // cel-spec type_deduction.flexible_type_parameter_assignment requires
    // empty list literals to adopt the deepest compatible list type in a
    // homogeneous aggregate.
    assert_eq!(
        checked_type("[[], [[]], [[[]]], [[[[]]]]]"),
        nested_empty_list_type
    );
    assert_eq!(
        checked_type("[[[[[]]]], [], [[[]]]]"),
        nested_empty_list_type
    );

    // The optional.none() call carries an unconstrained type variable, so list
    // and ternary unification should adopt a concrete optional parameter when
    // one is available but preserve dyn when a dyn() operand participates.
    assert_eq!(checked_type("[optional.none(), optional.of(1)]"), {
        Type::List(Box::new(optional_int.clone()))
    });
    assert_eq!(
        checked_type("[optional.of(1), optional.none()]"),
        Type::List(Box::new(optional_int.clone()))
    );
    assert_eq!(
        checked_type("[optional.of(1), optional.of(dyn(1))]"),
        Type::List(Box::new(optional_dyn.clone()))
    );
    assert_eq!(
        checked_type("[optional.of(dyn(1)), optional.of(1)]"),
        Type::List(Box::new(optional_dyn.clone()))
    );
    assert_eq!(
        checked_type("true ? optional.of(dyn(1)) : optional.of(1)"),
        optional_dyn
    );
    assert_eq!(checked_type("[optional.of(1), null][0]"), optional_int);
    assert_eq!(checked_type("([].map(x, x))[0].foo"), Type::Dyn);
    assert_eq!(
        checked_type("[?optional.of(1), ?optional.none()]"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("{?'a': optional.of(1), ?'b': optional.none()}"),
        Type::Map(Box::new(Type::String), Box::new(Type::Int))
    );

    // Reference optional libraries type `hasValue` as bool, `value` as the
    // optional payload type, and short-circuiting fallback receivers according
    // to the optional payloads they can produce.
    assert_eq!(
        checked_type("optional.ofNonZeroValue(0).hasValue()"),
        Type::Bool
    );
    assert_eq!(checked_type("optional.of(1).value()"), Type::Int);
    assert_eq!(
        checked_type("optional.none().or(optional.of(1))"),
        optional_int.clone()
    );
    assert_eq!(checked_type("optional.of(1).orValue(2)"), Type::Int);
    assert_eq!(
        checked_type("optional.of(1).optMap(x, x + 1)"),
        optional_int.clone()
    );

    // CEL optional library v2 list helpers are mined from the reference
    // implementations. `first` and `last` wrap a list element into an optional,
    // while unwrap helpers discard absent optionals and return the payload list.
    assert_eq!(checked_type("[1, 2].first()"), optional_int.clone());
    assert_eq!(checked_type("[1, 2].last()"), optional_int.clone());
    assert_eq!(
        checked_type("optional.unwrap([optional.of(1), optional.none()])"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("[optional.of(1), optional.none()].unwrapOpt()"),
        Type::List(Box::new(Type::Int))
    );
}

#[test]
fn checks_cel_spec_type_deduction_type_env_wrapper_fields() {
    let env = with_proto3_test_all_types(Env::builder().with_variable(
        "msg",
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
    ))
    .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let wrapper_int = Type::Wrapper(Box::new(Type::Int));

    // cel-spec type_deduction.wrappers declares msg as TestAllTypes through
    // type_env and requires wrapper fields to unify with their primitive
    // payload type without losing wrapper/null assignability.
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_int64]"),
        Type::List(Box::new(wrapper_int.clone()))
    );
    assert_eq!(
        checked_type("[msg.single_int64, msg.single_int64_wrapper]"),
        Type::List(Box::new(wrapper_int.clone()))
    );
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_int64, dyn(1)]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(
        checked_type("[dyn(1), msg.single_int64_wrapper, msg.single_int64]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_string_wrapper]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(checked_type("msg.single_int64_wrapper + 1"), Type::Int);
    assert_eq!(checked_type("msg.single_int64_wrapper == null"), Type::Bool);
    assert_eq!(
        checked_type("false ? msg.single_int64_wrapper : null"),
        wrapper_int
    );
    assert_eq!(
        checked_type("true ? msg.single_int64_wrapper : 42"),
        Type::Wrapper(Box::new(Type::Int))
    );
}

#[test]
fn checks_cel_spec_type_deduction_nested_message_aliasing() {
    let env = with_proto3_test_all_types(Env::builder().with_variable(
        "msg",
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
    ))
    .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let nested_message =
        Type::Message("cel.expr.conformance.proto3.TestAllTypes.NestedMessage".to_owned());

    // cel-spec type_deduction.flexible_type_parameter_assignment requires
    // comprehension variables and list-add overloads to preserve the nested
    // message element type long enough for the `bb` field to check as int.
    assert_eq!(
        checked_type("msg.repeated_nested_message"),
        Type::List(Box::new(nested_message.clone()))
    );
    assert_eq!(checked_type("msg.repeated_nested_message[0].bb"), Type::Int);
    assert_eq!(
        checked_type("msg.repeated_nested_message.map(x, x).map(y, y.bb)"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("([] + msg.repeated_nested_message + [])[0].bb"),
        Type::Int
    );
}

#[test]
fn checks_descriptor_backed_message_field_types() {
    let env = Env::builder()
        .with_variable("ctx", Type::Message("example.Context".to_owned()))
        .with_message_type_fields(
            "example.Context",
            [
                ("score".to_owned(), Type::Int),
                (
                    "labels".to_owned(),
                    Type::Map(Box::new(Type::String), Box::new(Type::String)),
                ),
                (
                    "nested".to_owned(),
                    Type::Message("example.Context.Nested".to_owned()),
                ),
            ]
            .into(),
        )
        .with_message_type_fields(
            "example.Context.Nested",
            [("enabled".to_owned(), Type::Bool)].into(),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // env_config.proto message_type_extension provides descriptors for message
    // types outside the built-in conformance fixtures. The checker should use
    // descriptor-derived field metadata instead of collapsing these selects to
    // dyn.
    assert_eq!(checked_type("ctx.score + 1"), Type::Int);
    assert_eq!(checked_type("ctx.labels['tier']"), Type::String);
    assert_eq!(checked_type("ctx.nested.enabled"), Type::Bool);
}

#[test]
fn checks_size_on_json_wkt_field_types() {
    // Regression: size() was rejected by the checker when applied to fields
    // typed as WellKnown("value"), WellKnown("list_value"), or WellKnown("struct").
    // These WellKnown names are kept by the runtime decoder for dispatch, but
    // size() must accept them with their CEL semantic equivalents:
    //   WellKnown("value")      ≡ Dyn   → size() accepted (gradual typing)
    //   WellKnown("list_value") ≡ List  → size() accepted, overload size_list
    //   WellKnown("struct")     ≡ Map   → size() accepted, overload size_map
    let env = Env::builder()
        .with_variable("msg", Type::Message("example.JsonWkt".to_owned()))
        .with_message_type_fields(
            "example.JsonWkt",
            [
                ("v".to_owned(), Type::WellKnown("value".to_owned())),
                ("lv".to_owned(), Type::WellKnown("list_value".to_owned())),
                ("st".to_owned(), Type::WellKnown("struct".to_owned())),
            ]
            .into(),
        )
        .build();

    let check_passes = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap_or_else(|err| panic!("checker rejected '{source}': {:?}", err.errors()))
            .output_type()
            .clone()
    };

    // All three WKT field types must pass the size() checker gate.
    assert_eq!(check_passes("size(msg.v)"), Type::Int);
    assert_eq!(check_passes("size(msg.lv)"), Type::Int);
    assert_eq!(check_passes("size(msg.st)"), Type::Int);

    // Receiver-style is also supported.
    assert_eq!(check_passes("msg.lv.size()"), Type::Int);
    assert_eq!(check_passes("msg.st.size()"), Type::Int);
}

#[test]
fn checks_cel_spec_type_deduction_declared_function_result_types() {
    let tuple_type = |parameters: Vec<Type>| Type::Abstract {
        name: "tuple".to_owned(),
        parameters,
    };
    let t = Type::TypeParam("T".to_owned());
    let u = Type::TypeParam("U".to_owned());
    let v = Type::TypeParam("V".to_owned());
    let env = Env::builder()
        .with_function(
            "fn",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![Type::String, Type::Int],
                Type::String,
            )]),
        )
        .with_function(
            "tuple",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![t.clone(), u.clone(), v.clone()],
                tuple_type(vec![t.clone(), u.clone(), v.clone()]),
            )]),
        )
        .with_function(
            "sort",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![tuple_type(vec![t.clone(), t.clone(), t.clone()])],
                tuple_type(vec![t.clone(), t.clone(), t.clone()]),
            )]),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let tuple_dyn = tuple_type(vec![Type::Dyn, Type::Dyn, Type::Dyn]);

    // cel-spec type_deduction.functions and type_parameters declare functions
    // in type_env blocks. The checker must instantiate overload result types
    // from call arguments, including repeated flexible parameters that widen to
    // dyn when any argument is dyn.
    assert_eq!(checked_type("fn('abc', 123)"), Type::String);
    assert_eq!(
        checked_type("[tuple(1, 2u, 3.0), tuple(dyn(1), dyn(2u), dyn(3.0))][0]"),
        tuple_dyn
    );
    assert_eq!(
        checked_type("sort(tuple(dyn(1), 2u, 3.0))"),
        tuple_type(vec![Type::Dyn, Type::Dyn, Type::Dyn])
    );
    assert_eq!(
        checked_type("tuple(1, 2u, 3.0) == tuple(1, dyn(2u), dyn(3.0))"),
        Type::Bool
    );
    assert_eq!(
        checked_type("tuple(dyn(1), dyn(2u), 3.0) == tuple(1, 2u, 3.0)"),
        Type::Bool
    );

    let mismatch = env.check(env.parse("fn(123, 'abc')").unwrap()).unwrap_err();
    assert!(
        mismatch.errors()[0]
            .message()
            .contains("found no matching overload for 'fn' applied to '(int, string)'"),
        "unexpected check error: {:?}",
        mismatch.errors()
    );

    let list_env = EnvBuilder::new()
        .with_function(
            "collect",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![Type::List(Box::new(Type::Int))],
                Type::Int,
            )
            .with_overload_id("collect_int_list")]),
        )
        .build();
    assert_eq!(
        list_env
            .check(list_env.parse("collect([])").unwrap())
            .unwrap()
            .output_type(),
        &Type::Int
    );
}

#[test]
fn host_function_dispatch_uses_declared_overload_types() {
    fn label_int(args: &[Value]) -> EvalResult {
        match args {
            [Value::Int(value)] => EvalResult::Value(Value::String(format!("int:{value}").into())),
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "label_int received unexpected args: {other:?}"
            ))),
        }
    }

    fn label_string(args: &[Value]) -> EvalResult {
        match args {
            [Value::String(value)] => {
                EvalResult::Value(Value::String(format!("string:{value}").into()))
            }
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "label_string received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_host_function(
            "label",
            HostFunctionDecl::new(vec![
                HostFunctionOverload::new(vec![Type::Int], Type::String, label_int)
                    .with_overload_id("label_int"),
                HostFunctionOverload::new(vec![Type::String], Type::String, label_string)
                    .with_overload_id("label_string"),
            ]),
        )
        .build();

    // Host functions use the same declared overload types as checked
    // type_env functions. That keeps the runtime path aligned with the
    // checker-owned overload-resolution model used by CEL conformance
    // services.
    assert_eq!(
        env.check(env.parse("label(7)").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );
    assert_eq!(
        env.compile("label(7)")
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("int:7".to_owned().into())
    );
    assert_eq!(
        env.compile("label('x')")
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("string:x".to_owned().into())
    );

    let no_overload = env.check(env.parse("label(true)").unwrap()).unwrap_err();
    assert!(
        no_overload.errors()[0]
            .message()
            .contains("found no matching overload for 'label' applied to '(bool)'"),
        "bool should not match the int or string host overloads, got {no_overload:?}"
    );

    let declared_only = env.with_function(
        "label",
        FunctionDecl::new(vec![FunctionOverload::new(vec![Type::Bool], Type::Bool)]),
    );
    assert_eq!(
        declared_only
            .check(declared_only.parse("label(true)").unwrap())
            .unwrap()
            .output_type(),
        &Type::Bool,
        "redeclaring a function should update checker metadata"
    );
    assert!(
        matches!(
            declared_only
                .compile("label(true)")
                .unwrap()
                .eval_result(&Activation::new()),
            EvalResult::Error(_)
        ),
        "a declaration without a host callback must not retain the previous runtime implementation"
    );
}

#[test]
fn host_receiver_functions_dispatch_and_preserve_unknowns() {
    fn suffix(args: &[Value]) -> EvalResult {
        match args {
            [Value::String(target), Value::String(suffix)] => {
                EvalResult::Value(Value::String(format!("{target}{suffix}").into()))
            }
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "suffix received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_variable("s", Type::String)
        .with_host_function(
            "suffix",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::String, Type::String],
                Type::String,
                suffix,
            )
            .with_instance_function()
            .with_overload_id("string_suffix_string")]),
        )
        .build();

    assert_eq!(
        env.check(env.parse("s.suffix('!')").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );

    let mut activation = Activation::new();
    activation.insert("s", Value::String("go".to_owned().into()));
    assert_eq!(
        env.compile("s.suffix('!')")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::String("go!".to_owned().into())
    );

    let mut partial = Activation::new();
    partial.insert_unknown("s", UnknownSet::new(vec![42]));
    assert_eq!(
        env.compile("s.suffix('!')").unwrap().eval_result(&partial),
        EvalResult::Unknown(UnknownSet::new(vec![42])),
        "unknown receiver values should propagate through host receiver calls once arity is valid"
    );
}

#[test]
fn host_function_unknown_results_propagate_with_stable_ids() {
    fn redact(args: &[Value]) -> EvalResult {
        match args {
            [Value::Int(_)] => EvalResult::Unknown(UnknownSet::new(vec![99, 77, 99])),
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "redact received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_variable("x", Type::Int)
        .with_host_function(
            "redact",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::Int],
                Type::Int,
                redact,
            )
            .with_overload_id("redact_int")]),
        )
        .build();

    // CEL partial evaluation lets host functions defer work by returning an
    // unknown result. The expression ids supplied by the host must remain
    // stable and merge with other unknown contributors as evaluation proceeds.
    assert_eq!(
        env.compile("redact(1)")
            .unwrap()
            .eval_result(&Activation::new()),
        EvalResult::Unknown(UnknownSet::new(vec![77, 99]))
    );

    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![5]));
    assert_eq!(
        env.compile("redact(1) + x")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![5, 77, 99]))
    );
    assert_eq!(
        env.compile("redact(1) == 0 || true")
            .unwrap()
            .eval_result(&Activation::new()),
        EvalResult::Value(Value::Bool(true)),
        "ordinary CEL logical short-circuiting may suppress a function-result unknown"
    );
}

#[test]
fn checks_cel_spec_type_deduction_legacy_nullable_message_and_time_types() {
    let env = with_proto3_test_all_types(Env::builder().with_variable(
        "msg",
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
    ))
    .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // cel-spec type_deduction.legacy_nullable_types keeps historical checker
    // behavior where message and well-known protobuf types remain nullable
    // candidates in aggregate unification.
    assert_eq!(
        checked_type("[msg, null][0]"),
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned())
    );
    assert_eq!(
        checked_type("[msg.single_duration, null][0]"),
        Type::WellKnown("duration".to_owned())
    );
    assert_eq!(
        checked_type("[msg.single_timestamp, null][0]"),
        Type::WellKnown("timestamp".to_owned())
    );

    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: Vec::new().into(),
        },
    );

    assert_eq!(
        env.compile("[msg, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: Vec::new().into(),
        }
    );
    assert_eq!(
        env.compile("[msg.single_duration, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Duration {
            seconds: 0,
            nanos: 0,
        }
    );
    assert_eq!(
        env.compile("[msg.single_timestamp, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Timestamp {
            seconds: 0,
            nanos: 0,
        }
    );
}
