//! CEL extension libraries
//! (string, strings.quote, string.format, math, network, encoders, timestamp/duration).

use cel::{Activation, Env, Value};

mod common;
use common::{eval, eval_error};

#[test]
fn evals_cel_spec_base64_encoder_extension() {
    let env = Env::default();

    // These cases mirror encoders_ext.textproto and cover the extension's
    // qualified-function form rather than receiver-method dispatch.
    for (source, expected) in [
        (
            "base64.encode(b'hello')",
            Value::String("aGVsbG8=".to_owned().into()),
        ),
        (
            "base64.decode('aGVsbG8=')",
            Value::Bytes(b"hello".to_vec().into()),
        ),
        (
            "base64.decode('aGVsbG8')",
            Value::Bytes(b"hello".to_vec().into()),
        ),
        (
            "base64.decode(base64.encode(b'Hello World!'))",
            Value::Bytes(b"Hello World!".to_vec().into()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn string_extension_type_errors_report_no_such_overload() {
    let env = Env::default();

    for source in [
        "42.charAt(2) == ''",
        "'hello'.charAt(true) == ''",
        "24.indexOf('2') == 0",
        "42.indexOf('4', 0) == 0",
        "'hello'.indexOf(true) == 1",
        "'42'.indexOf(4, 0) == 0",
        "'42'.indexOf('4', '0') == 0",
        "'42'.indexOf('4', 0, 1) == 0",
        "42.replace(2, 1) == '41'",
        "'42'.replace(2, 1) == '41'",
        "'42'.replace('2', 1) == '41'",
        "42.replace('2', '1', 1) == '41'",
        "'42'.replace(2, '1', 1) == '41'",
        "'42'.replace('2', 1, 1) == '41'",
        "'42'.replace('2', '1', '1') == '41'",
        "'42'.replace('2', '1', 1, false) == '41'",
        "42.split('2') == ['4']",
        "42.split('') == ['4', '2']",
        "42.split('2', '1') == ['4']",
        "'42'.split(2) == ['4']",
        "'42'.split(2, 1) == ['4']",
        "'42'.split('2', '1') == ['4']",
        "'42'.split('2', 1, 1) == ['4']",
        "'hello'.substring(1, 2, 3) == ''",
        "30.substring(true, 3) == ''",
        "'tacocat'.substring(true, 3) == ''",
        "'tacocat'.substring(0, false) == ''",
    ] {
        // These cases historically failed at runtime with no_such_overload;
        // checker-time validation may catch the same incompatibility earlier
        // with a "no matching overload" diagnostic. Either source of the
        // error is acceptable for this regression check.
        let error = match env.compile(source) {
            Ok(program) => program
                .eval(&Activation::new())
                .err()
                .map(|set| {
                    set.errors()
                        .iter()
                        .map(|error| error.message())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            Err(set) => set
                .errors()
                .iter()
                .map(|error| error.message())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        assert!(
            error.contains("no_such_overload") || error.contains("no matching overload"),
            "{source}: expected a no-overload diagnostic, got {error}"
        );
    }
}

#[test]
fn evals_cel_spec_string_extension_scalar_methods() {
    let env = Env::default();

    // These assertions mirror cel-spec string_ext.textproto cases for the
    // scalar string extension methods that do not require list formatting or
    // namespace libraries.
    for (source, expected) in [
        ("'tacocat'.charAt(3)", Value::String("o".to_owned().into())),
        ("'tacocat'.charAt(7)", Value::String(String::new().into())),
        (
            "'©αT'.charAt(0) == '©' && '©αT'.charAt(1) == 'α' && '©αT'.charAt(2) == 'T'",
            Value::Bool(true),
        ),
        ("'TacoCat'.lowerAscii() == 'tacocat'", Value::Bool(true)),
        ("'TacoCÆt'.lowerAscii() == 'tacocÆt'", Value::Bool(true)),
        (
            "'TacoCÆt Xii'.lowerAscii() == 'tacocÆt xii'",
            Value::Bool(true),
        ),
        ("'tacoCat'.upperAscii() == 'TACOCAT'", Value::Bool(true)),
        ("'tacoCαt'.upperAscii() == 'TACOCαT'", Value::Bool(true)),
        (
            "'TacoCÆt Xii'.upperAscii() == 'TACOCÆT XII'",
            Value::Bool(true),
        ),
        ("'tacocat'.substring(4) == 'cat'", Value::Bool(true)),
        ("'tacocat'.substring(7) == ''", Value::Bool(true)),
        ("'tacocat'.substring(0, 4) == 'taco'", Value::Bool(true)),
        ("'tacocat'.substring(4, 4) == ''", Value::Bool(true)),
        ("'ta©o©αT'.substring(2, 6) == '©o©α'", Value::Bool(true)),
        ("'ta©o©αT'.substring(7, 7) == ''", Value::Bool(true)),
        (r#"' \f\n\r\t\vtext  '.trim() == 'text'"#, Value::Bool(true)),
        (
            r#"'\u0085\u00a0\u1680text'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'text\u2000\u2001\u2002\u2003\u2004\u2004\u2006\u2007\u2008\u2009'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'\u200atext\u2028\u2029\u202F\u205F\u3000'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'\u180etext\u200b\u200c\u200d\u2060\ufeff'.trim() == '\u180etext\u200b\u200c\u200d\u2060\ufeff'"#,
            Value::Bool(true),
        ),
        ("''.reverse() == ''", Value::Bool(true)),
        ("'☺'.reverse() == '☺'", Value::Bool(true)),
        ("'Ta©oCαt'.reverse() == 'tαCo©aT'", Value::Bool(true)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_cel_spec_strings_quote_extension() {
    let env = Env::default();

    // These cases mirror the string_ext/quote section and pin CEL's quoted
    // literal spelling for control characters, quotes, slashes, and printable
    // Unicode.
    for (source, expected) in [
        (r#"strings.quote("first\nsecond")"#, r#""first\nsecond""#),
        (r#"strings.quote("bell\a")"#, r#""bell\a""#),
        (r#"strings.quote("\bbackspace")"#, r#""\bbackspace""#),
        (r#"strings.quote("\fform feed")"#, r#""\fform feed""#),
        (
            r#"strings.quote("carriage \r return")"#,
            r#""carriage \r return""#,
        ),
        (
            r#"strings.quote("horizontal tab\t")"#,
            r#""horizontal tab\t""#,
        ),
        (
            r#"strings.quote("vertical \v tab")"#,
            r#""vertical \v tab""#,
        ),
        (
            r#"strings.quote("double \\ slash")"#,
            r#""double \\ slash""#,
        ),
        (r#"strings.quote("ends with \\")"#, r#""ends with \\""#),
        (r#"strings.quote("\\ starts with")"#, r#""\\ starts with""#),
        (
            r#"strings.quote("mid string \" quote")"#,
            r#""mid string \" quote""#,
        ),
        (
            r#"strings.quote("printable unicode😀")"#,
            r#""printable unicode😀""#,
        ),
        (r#"strings.quote("завтра")"#, r#""завтра""#),
        (r#"strings.quote("")"#, r#""""#),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned().into()),
            "{source}"
        );
    }
}

#[test]
fn evals_cel_spec_string_format_extension_core_clauses() {
    let env = Env::default();

    // These cases mirror the string_ext.format conformance section. This
    // first slice covers literal templates, escaped percent signs, primitive
    // string substitution, integer formatting clauses, and CEL's fixed/science
    // floating-point spellings.
    for (source, expected) in [
        (r#""no substitution".format([])"#, "no substitution"),
        (r#""%% and also %%".format([])"#, "% and also %"),
        (
            r#""str is %s and some more".format(["filler"])"#,
            "str is filler and some more",
        ),
        (r#""%%%s%%".format(["text"])"#, "%text%"),
        (
            r#""%d %d %d, %s %s %s".format([1, 2, 3, "A", "B", "C"])"#,
            "1 2 3, A B C",
        ),
        (
            r#""this is 5 in binary: %b".format([5])"#,
            "this is 5 in binary: 101",
        ),
        (
            r#""unsigned 64 in binary: %b".format([uint(64)])"#,
            "unsigned 64 in binary: 1000000",
        ),
        (
            r#""bit set from bool: %b".format([true])"#,
            "bit set from bool: 1",
        ),
        (r#""%o".format([11])"#, "13"),
        (
            r#""%x is 20 in hexadecimal".format([30])"#,
            "1e is 20 in hexadecimal",
        ),
        (
            r#""%X is 20 in hexadecimal".format([30])"#,
            "1E is 20 in hexadecimal",
        ),
        (
            r#""%x".format(["Hello world!"])"#,
            "48656c6c6f20776f726c6421",
        ),
        (r#""%X".format([b"byte string"])"#, "6279746520737472696E67"),
        (r#""%.3f".format([1.2345])"#, "1.234"),
        (r#""%f".format([2.71828])"#, "2.718280"),
        (r#""%.0f".format([2.5])"#, "2"),
        (r#""%.5f".format([-1.2])"#, "-1.20000"),
        (r#""%.6e".format([1052.032911275])"#, "1.052033e+03"),
        (r#""%e".format([3u])"#, "3.000000e+00"),
        (r#""%s".format([type("test string")])"#, "string"),
        (r#""%s".format([null])"#, "null"),
        (r#""%d".format([double("NaN")])"#, "NaN"),
        (r#""%e".format([double("-Infinity")])"#, "-Infinity"),
        (
            r#""%s".format([[6, 4.2, "a string"]])"#,
            "[6, 4.2, a string]",
        ),
        (
            r#""%s".format([{1: "value1", uint(2): "value2", true: double("NaN")}])"#,
            "{1: value1, 2: value2, true: NaN}",
        ),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned().into()),
            "{source}"
        );
    }

    let mut activation = Activation::new();
    activation.insert("str_var", Value::String("%%%s%%".to_owned().into()));
    assert_eq!(
        env.compile(r#"str_var.format(["text"])"#)
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::String("%text%".to_owned().into())
    );

    assert!(eval_error(&env, r#""%a".format([1])"#).contains("unrecognized formatting clause"));
    assert!(eval_error(&env, r#""%d %d %d".format([0, 1])"#).contains("index 2 out of range"));
    assert!(
        eval_error(&env, r#""string is %b".format(["abc"])"#).contains("only integers and bools")
    );
    assert!(eval_error(&env, r#""double is %x".format([0.5])"#)
        .contains("only integers, byte buffers, and strings"));
    assert!(eval_error(
        &env,
        r#""object is %s".format([cel.expr.conformance.proto3.TestAllTypes{}])"#
    )
    .contains("cel.expr.conformance.proto3.TestAllTypes"));
}

#[test]
fn evals_cel_spec_math_extension_scalar_functions() {
    let env = Env::default();

    // These cases mirror math_ext scalar functions: rounding functions accept
    // doubles only, abs/sign preserve the numeric domain, and predicates report
    // IEEE-754 NaN/infinity/finite state.
    for (source, expected) in [
        ("math.abs(1u)", Value::Uint(1)),
        ("math.abs(-11)", Value::Int(11)),
        ("math.abs(-11.5)", Value::Double(11.5)),
        ("math.sign(100u)", Value::Uint(1)),
        ("math.sign(0u)", Value::Uint(0)),
        ("math.sign(-11)", Value::Int(-1)),
        ("math.sign(0)", Value::Int(0)),
        ("math.sign(100.5)", Value::Double(1.0)),
        ("math.sign(-32.0)", Value::Double(-1.0)),
        ("math.sign(0.0)", Value::Double(0.0)),
        ("math.ceil(-1.2)", Value::Double(-1.0)),
        ("math.ceil(1.2)", Value::Double(2.0)),
        ("math.floor(-1.2)", Value::Double(-2.0)),
        ("math.floor(1.2)", Value::Double(1.0)),
        ("math.sqrt(81)", Value::Double(9.0)),
        ("math.sqrt(81u)", Value::Double(9.0)),
        ("math.sqrt(81.0)", Value::Double(9.0)),
        ("math.round(-1.6)", Value::Double(-2.0)),
        ("math.round(-1.4)", Value::Double(-1.0)),
        ("math.round(-1.5)", Value::Double(-2.0)),
        ("math.round(1.2)", Value::Double(1.0)),
        ("math.round(1.5)", Value::Double(2.0)),
        ("math.trunc(-1.2)", Value::Double(-1.0)),
        ("math.trunc(1.2)", Value::Double(1.0)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "math.isNaN(0.0/0.0)",
        "!math.isNaN(1.0/0.0)",
        "math.isInf(1.0/0.0)",
        "!math.isInf(0.0/0.0)",
        "math.isFinite(1.0/1.5)",
        "!math.isFinite(0.0/0.0)",
        "!math.isFinite(-1.0/0.0)",
        "math.isNaN(math.round(0.0/0.0))",
        "math.isNaN(math.trunc(0.0/0.0))",
        "math.isNaN(math.sign(0.0/0.0))",
        "math.isNaN(math.sqrt(-1))",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }

    assert!(eval_error(&env, "math.abs(-9223372036854775808)").contains("overflow"));
    assert!(eval_error(&env, "math.sqrt(dyn(true))").contains("no such overload"));
    assert!(eval_error(&env, "math.ceil(dyn(1))").contains("no such overload"));
    assert!(eval_error(&env, "math.sign(dyn(true))").contains("no such overload"));
    assert!(eval_error(&env, "math.isNaN(dyn(true))").contains("no such overload"));
}

#[test]
fn evals_cel_spec_math_extension_bit_functions() {
    let env = Env::default();

    // math_ext bit functions operate on homogeneous int or uint arguments and
    // use logical right shift for signed integers, as required by the CEL
    // extension conformance fixtures.
    for (source, expected) in [
        ("math.bitAnd(1, 2)", Value::Int(0)),
        ("math.bitAnd(1, -1)", Value::Int(1)),
        ("math.bitAnd(1u, 3u)", Value::Uint(1)),
        ("math.bitOr(4, -2)", Value::Int(-2)),
        ("math.bitOr(1u, 4u)", Value::Uint(5)),
        ("math.bitXor(4, -2)", Value::Int(-6)),
        ("math.bitXor(1u, 3u)", Value::Uint(2)),
        ("math.bitNot(1)", Value::Int(-2)),
        ("math.bitNot(0u)", Value::Uint(u64::MAX)),
        ("math.bitShiftLeft(1, 2)", Value::Int(4)),
        ("math.bitShiftLeft(1, 200)", Value::Int(0)),
        ("math.bitShiftLeft(1u, 2)", Value::Uint(4)),
        ("math.bitShiftRight(1024, 2)", Value::Int(256)),
        (
            "math.bitShiftRight(-1024, 3)",
            Value::Int(2305843009213693824),
        ),
        ("math.bitShiftRight(1024u, 200)", Value::Uint(0)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert!(eval_error(&env, "math.bitShiftLeft(1u, -1)").contains("negative offset"));
    assert!(eval_error(&env, "math.bitAnd(2u, dyn(''))").contains("no such overload"));
    assert!(eval_error(&env, "math.bitNot(dyn(''))").contains("no such overload"));
}

#[test]
fn evals_cel_spec_math_extension_least_and_greatest() {
    let env = Env::default();

    // least/greatest accept either varargs or a single list, compare across CEL
    // numeric domains, and return the selected operand with its original type.
    for (source, expected) in [
        ("math.greatest(-5)", Value::Int(-5)),
        ("math.greatest(-7, 5)", Value::Int(5)),
        (
            "math.greatest(18446744073709551615u, 1u)",
            Value::Uint(u64::MAX),
        ),
        ("math.greatest([5.4, 10, 3u, -5.0, 3.5])", Value::Int(10)),
        (
            "math.greatest([dyn(5.4), dyn(10u), dyn(3u), dyn(-5.0), dyn(3.5)])",
            Value::Uint(10),
        ),
        ("math.least(5)", Value::Int(5)),
        ("math.least(5, -7)", Value::Int(-7)),
        (
            "math.least(-1.797693e308, 1.5)",
            Value::Double(-1.797693e308),
        ),
        ("math.least([5.4, 10u, 3u, 1u, 3.5])", Value::Uint(1)),
        (
            "math.least([dyn(5.4), dyn(10), dyn(3u), dyn(-5.0), dyn(3.5)])",
            Value::Double(-5.0),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "math.greatest(1, 1.0) == 1",
        "math.greatest(5.4, 10, 3u, -5.0, 9223372036854775807) == 9223372036854775807",
        "math.least(1u, 1.0, 1.0) == 1u",
        "math.least(5.4, 10, 3u, -5.0, 1.797693e308) == -5.0",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }
}

#[test]
fn evals_cel_spec_network_extension_ip_values() {
    let env = Env::builder().build();

    // These assertions mirror the `network_ext/ip_type`, `network_ext/ipv4`,
    // and `network_ext/ipv6` conformance sections. They pin the extension as a
    // runtime library until the checker grows first-class opaque type support.
    for (source, expected) in [
        ("string(ip('192.168.0.1'))", "192.168.0.1"),
        ("string(ip('2001:db8::68'))", "2001:db8::68"),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned().into())
        );
    }

    for (source, expected) in [
        ("isIP('192.168.0.1')", true),
        ("isIP('192.168.0.1.0')", false),
        ("ip.isCanonical('127.0.0.1')", true),
        ("ip.isCanonical('2001:DB8::68')", false),
        ("type(ip('192.168.0.1')) == net.IP", true),
        ("ip('127.0.0.1') == ip('127.0.0.1')", true),
        ("ip('127.0.0.1') == ip('10.0.0.1')", false),
        ("ip('::ffff:c0a8:1') == ip('192.168.0.1')", true),
        ("ip('2001:db8::1') == ip('2001:DB8::1')", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected) in [
        ("ip('192.168.0.1').family()", 4),
        ("ip('2001:db8::68').family()", 6),
    ] {
        assert_eq!(eval(&env, source), Value::Int(expected), "{source}");
    }

    for (source, expected) in [
        ("ip('0.0.0.0').isUnspecified()", true),
        ("ip('127.0.0.1').isUnspecified()", false),
        ("ip('127.0.0.1').isLoopback()", true),
        ("ip('1.2.3.4').isLoopback()", false),
        ("ip('192.168.0.1').isGlobalUnicast()", true),
        ("ip('255.255.255.255').isGlobalUnicast()", false),
        ("ip('224.0.0.1').isLinkLocalMulticast()", true),
        ("ip('224.0.1.1').isLinkLocalMulticast()", false),
        ("ip('169.254.169.254').isLinkLocalUnicast()", true),
        ("ip('192.168.0.1').isLinkLocalUnicast()", false),
        ("ip('::').isUnspecified()", true),
        ("ip('::1').isLoopback()", true),
        ("ip('2001:db8::abcd').isGlobalUnicast()", true),
        ("ip('ff00::1').isGlobalUnicast()", false),
        ("ip('ff02::1').isLinkLocalMulticast()", true),
        ("ip('fd00::1').isLinkLocalMulticast()", false),
        ("ip('fe80::1').isLinkLocalUnicast()", true),
        ("ip('fd80::1').isLinkLocalUnicast()", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected_error) in [
        (
            "ip('192.168.0.1.0')",
            "IP Address '192.168.0.1.0' parse error during conversion from string",
        ),
        (
            "ip('2001:db8:::68')",
            "IP Address '2001:db8:::68' parse error",
        ),
        (
            "ip('fe80::1%en0')",
            "IP Address with zone value is not allowed",
        ),
        (
            "ip('::ffff:192.168.0.1')",
            "IPv4-mapped IPv6 address is not allowed",
        ),
        (
            "ip.isCanonical('127.0.0.1.0')",
            "IP Address '127.0.0.1.0' parse error during conversion from string",
        ),
        (
            "isIP(cidr('192.168.0.0/24'))",
            "found no matching overload for 'isIP' applied to '(net.CIDR)'",
        ),
    ] {
        assert!(
            eval_error(&env, source).contains(expected_error),
            "{source} should contain {expected_error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_network_extension_cidr_values() {
    let env = Env::builder().build();

    // The CIDR cases come from `network_ext/cidr`: parsing, type reflection,
    // equality, IP/CIDR containment, masked network conversion, and selectors.
    for (source, expected) in [
        ("string(cidr('2001:db8::/32'))", "2001:db8::/32"),
        ("string(cidr('192.168.0.0/24'))", "192.168.0.0/24"),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned().into())
        );
    }

    for (source, expected) in [
        ("type(cidr('192.168.0.0/24')) == net.CIDR", true),
        ("cidr('127.0.0.1/24') == cidr('127.0.0.1/24')", true),
        ("cidr('192.0.0.1/32') == cidr('10.0.0.1/8')", false),
        ("cidr('2001:db8::/32') == cidr('10.0.0.1/32')", false),
        ("cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))", true),
        (
            "cidr('192.168.0.0/24').containsIP(ip('192.168.1.1'))",
            false,
        ),
        ("cidr('192.168.0.0/24').containsIP('192.168.0.1')", true),
        ("cidr('192.168.0.0/24').containsIP('192.168.1.1')", false),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/25'))",
            true,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.1/32'))",
            true,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/23'))",
            false,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR('192.168.0.0/25')",
            true,
        ),
        ("cidr('10.0.0.0/8').containsCIDR(cidr('10.0.0.0/8'))", true),
        ("cidr('10.0.0.0/8').containsCIDR('10.0.0.0/8')", true),
        ("cidr('2001:db8::/32').containsIP(ip('192.168.1.1'))", false),
        (
            "cidr('192.168.1.1/32').containsIP(ip('2001:db8::1'))",
            false,
        ),
        ("cidr('192.168.0.0/24').ip() == ip('192.168.0.0')", true),
        (
            "cidr('192.168.0.1/24').masked() == cidr('192.168.0.0/24')",
            true,
        ),
        ("cidr('2001:db8::/32').containsIP(ip('2001:db8::1'))", true),
        (
            "cidr('2001:db8::/32').containsCIDR(cidr('2001:db8::/33'))",
            true,
        ),
        ("cidr('2001:db8::/32').ip() == ip('2001:db8::')", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected) in [
        ("cidr('192.168.0.0/24').prefixLength()", 24),
        ("cidr('2001:db8::/32').prefixLength()", 32),
    ] {
        assert_eq!(eval(&env, source), Value::Int(expected), "{source}");
    }

    for (source, expected_error) in [
        (
            "cidr('192.168.0.0/')",
            "network address parse error during conversion from string",
        ),
        (
            "cidr('fe80::1%en0/24')",
            "CIDR with zone value is not allowed",
        ),
        (
            "cidr('::ffff:192.168.0.1/24')",
            "IPv4-mapped IPv6 address is not allowed",
        ),
    ] {
        assert!(
            eval_error(&env, source).contains(expected_error),
            "{source} should contain {expected_error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_string_extension_search_replace_split_and_join() {
    let env = Env::default();

    // These cases mirror cel-spec string_ext.textproto sections for the
    // receiver functions that only depend on strings and lists of strings.
    for (source, expected) in [
        ("'tacocat'.indexOf('')", Value::Int(0)),
        ("'tacocat'.indexOf('ac')", Value::Int(1)),
        ("'tacocat'.indexOf('none') == -1", Value::Bool(true)),
        ("'tacocat'.indexOf('', 3) == 3", Value::Bool(true)),
        ("'tacocat'.indexOf('a', 3) == 5", Value::Bool(true)),
        ("'tacocat'.indexOf('at', 3) == 5", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©') == 2", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©', 3) == 4", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©αT', 3) == 4", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©α', 5) == -1", Value::Bool(true)),
        ("'ijk'.indexOf('k') == 2", Value::Bool(true)),
        (
            "'hello wello'.indexOf('hello wello') == 0",
            Value::Bool(true),
        ),
        ("'hello wello'.indexOf('ello', 6) == 7", Value::Bool(true)),
        (
            "'hello wello'.indexOf('elbo room!!') == -1",
            Value::Bool(true),
        ),
        ("''.lastIndexOf('@@') == -1", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('') == 7", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('at') == 5", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('none') == -1", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('', 3) == 3", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('a', 3) == 1", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©') == 4", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©', 3) == 2", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©α', 4) == 4", Value::Bool(true)),
        (
            "'hello wello'.lastIndexOf('ello', 6) == 1",
            Value::Bool(true),
        ),
        ("'hello wello'.lastIndexOf('low') == -1", Value::Bool(true)),
        (
            "'hello wello'.lastIndexOf('elbo room!!') == -1",
            Value::Bool(true),
        ),
        (
            "'hello wello'.lastIndexOf('hello wello') == 0",
            Value::Bool(true),
        ),
        (
            "'bananananana'.lastIndexOf('nana', 7) == 6",
            Value::Bool(true),
        ),
        (
            "'12 days 12 hours'.replace('{0}', '2') == '12 days 12 hours'",
            Value::Bool(true),
        ),
        (
            "'{0} days {0} hours'.replace('{0}', '2') == '2 days 2 hours'",
            Value::Bool(true),
        ),
        (
            "'{0} days {0} hours'.replace('{0}', '2', 1).replace('{0}', '23') == '2 days 23 hours'",
            Value::Bool(true),
        ),
        (
            "'1 ©αT taco'.replace('αT', 'o©α') == '1 ©o©α taco'",
            Value::Bool(true),
        ),
        (
            "'hello world'.split(' ') == ['hello', 'world']",
            Value::Bool(true),
        ),
        (
            "'hello world events!'.split(' ', 0) == []",
            Value::Bool(true),
        ),
        (
            "'hello world events!'.split(' ', 1) == ['hello world events!']",
            Value::Bool(true),
        ),
        (
            "'o©o©o©o'.split('©', -1) == ['o', 'o', 'o', 'o']",
            Value::Bool(true),
        ),
        ("['x', 'y'].join() == 'xy'", Value::Bool(true)),
        ("['x', 'y'].join('-') == 'x-y'", Value::Bool(true)),
        ("[].join() == ''", Value::Bool(true)),
        ("[].join('-') == ''", Value::Bool(true)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn string_extension_value_errors_match_cel_spec_messages() {
    let env = Env::default();

    for (source, expected) in [
        ("'tacocat'.charAt(30) == ''", "index out of range: 30"),
        ("'tacocat'.indexOf('a', 30) == -1", "index out of range: 30"),
        (
            "'tacocat'.lastIndexOf('a', -1) == -1",
            "index out of range: -1",
        ),
        (
            "'tacocat'.lastIndexOf('a', 30) == -1",
            "index out of range: 30",
        ),
        ("'tacocat'.substring(40) == 'cat'", "index out of range: 40"),
        ("'tacocat'.substring(-1) == 'cat'", "index out of range: -1"),
        (
            "'tacocat'.substring(1, 50) == 'cat'",
            "index out of range: 50",
        ),
        (
            "'tacocat'.substring(49, 50) == 'cat'",
            "index out of range: 49",
        ),
        (
            "'tacocat'.substring(4, 3) == ''",
            "invalid substring range. start: 4, end: 3",
        ),
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains(expected),
            "{source}: expected {expected:?}, got {error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_timestamp_duration_core_clauses() {
    let env = Env::default();

    for (source, expected) in [
        (
            "int(timestamp('2009-02-13T23:31:30Z'))",
            Value::Int(1_234_567_890),
        ),
        (
            "string(timestamp('9999-12-31T23:59:59.999999999Z'))",
            Value::String("9999-12-31T23:59:59.999999999Z".to_owned().into()),
        ),
        (
            "type(timestamp('2009-02-13T23:31:30Z'))",
            Value::Type("google.protobuf.Timestamp".to_owned()),
        ),
        (
            "timestamp(timestamp(1000000000)) == timestamp(1000000000)",
            Value::Bool(true),
        ),
        (
            "google.protobuf.Timestamp == type(timestamp('2009-02-13T23:31:30Z'))",
            Value::Bool(true),
        ),
        (
            "string(duration('1000000s'))",
            Value::String("1000000s".to_owned().into()),
        ),
        (
            "type(duration('1000000s'))",
            Value::Type("google.protobuf.Duration".to_owned()),
        ),
        (
            "google.protobuf.Duration == type(duration('1000000s'))",
            Value::Bool(true),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getDayOfMonth()",
            Value::Int(12),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getDayOfWeek('UTC')",
            Value::Int(5),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getHours('02:00')",
            Value::Int(1),
        ),
        (
            "duration('10000s').getHours()",
            Value::Int(2),
        ),
        (
            "duration('3730s').getMinutes()",
            Value::Int(62),
        ),
        (
            "timestamp('2009-02-13T23:00:00Z') + duration('240s') == timestamp('2009-02-13T23:04:00Z')",
            Value::Bool(true),
        ),
        (
            "timestamp('2009-02-13T23:31:00Z') - timestamp('2009-02-13T23:29:00Z') == duration('120s')",
            Value::Bool(true),
        ),
        (
            "duration('200s') < duration('300s')",
            Value::Bool(true),
        ),
        (
            "duration('60s') == duration('3600s')",
            Value::Bool(false),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "timestamp('0000-01-01T00:00:00Z')",
        "timestamp('9999-12-31T23:59:59.999999999Z') + duration('1ns')",
        "timestamp('9999-12-31T23:59:59Z') - timestamp('0001-01-01T00:00:00Z')",
        "duration('320000000000s')",
        "duration('200000000000s') + duration('200000000000s')",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("range"),
            "{source}: expected range error, got {error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_timestamp_duration_formatting_clauses() {
    let env = Env::default();

    for (source, expected) in [
        (
            "'%s'.format([timestamp('2023-02-03T23:31:20Z')])",
            Value::String("2023-02-03T23:31:20Z".to_owned().into()),
        ),
        (
            "'%s'.format([duration('6347s')])",
            Value::String("6347s".to_owned().into()),
        ),
        (
            "'%s'.format([[\"abc\", 3.14, null, [9, 8, 7, 6], timestamp('2023-02-03T23:31:20Z')]])",
            Value::String("[abc, 3.14, null, [9, 8, 7, 6], 2023-02-03T23:31:20Z]".to_owned().into()),
        ),
        (
            "'%s'.format([{'key1': 'xyz', 'key2': duration('7200s'), 'key3': 2.71828, 'key4': true, 'key5': null}])",
            Value::String("{key1: xyz, key2: 7200s, key3: 2.71828, key4: true, key5: null}".to_owned().into()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    let error = eval_error(&env, "'%d'.format([duration('123s')])");
    assert!(
        error.contains("was given google.protobuf.Duration"),
        "expected duration type in format error, got {error:?}"
    );
}
