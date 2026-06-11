//! Properties of the public API surface that make the `cel` crate idiomatic and
//! publishable: thread-safety of the key types, standard error-trait
//! integration, and the accessor-based shapes of the public structs.
//!
//! @see https://rust-lang.github.io/api-guidelines/ (C-CONV, C-GOOD-ERR, C-SEND-SYNC)

use std::error::Error;
use std::net::{IpAddr, Ipv4Addr};

use cel::{
    Activation, CelError, CelErrorKind, Cidr, Env, ErrorSet, Program, ProtoEnumConstant, Type,
    Value,
};

/// Compile-time assertion that `T: Send + Sync`. Instantiating this function
/// for a type fails to compile if that type is not thread-safe.
fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn core_public_types_are_send_and_sync() {
    // Activation previously leaked an `Rc`-based evaluator internal through its
    // binding enum, which made it `!Send + !Sync`. Lock in that it (and the
    // other long-lived public handles) stay thread-safe.
    assert_send_sync::<Activation>();
    assert_send_sync::<Env>();
    assert_send_sync::<Program>();
    assert_send_sync::<Value>();
    assert_send_sync::<ErrorSet>();
    assert_send_sync::<CelError>();
}

#[test]
fn error_set_propagates_into_boxed_std_error() -> Result<(), Box<dyn Error>> {
    // The `?` operator must convert an `ErrorSet` into `Box<dyn Error>`. This
    // only compiles if `ErrorSet: std::error::Error`, which is the headline
    // API-review finding this test guards against.
    fn run() -> Result<Value, Box<dyn Error>> {
        let env = Env::default();
        // A parse error exercises the fallible `compile` path.
        let program = env.compile("1 +")?;
        Ok(program.eval(&Activation::new())?)
    }

    let outcome = run();
    assert!(outcome.is_err(), "malformed source should fail to compile");
    Ok(())
}

#[test]
fn error_types_render_readable_display() {
    let error = CelError::new(CelErrorKind::Parse, "unexpected end of input");
    assert_eq!(error.to_string(), "parse error: unexpected end of input");

    // ErrorSet renders its single contained diagnostic directly.
    let env = Env::default();
    let set = env.compile("1 +").unwrap_err();
    assert!(
        !set.to_string().is_empty(),
        "ErrorSet Display must render the contained diagnostics"
    );

    // `Error::source` on an ErrorSet exposes the first contained CelError.
    let source = std::error::Error::source(&set);
    assert!(source.is_some(), "ErrorSet should expose a source error");
}

#[test]
fn cidr_uses_accessors_and_constructor() {
    let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 0, 0));
    let cidr = Cidr::new(ip, 24);
    assert_eq!(cidr.ip(), ip);
    assert_eq!(cidr.prefix_len(), 24);
}

#[test]
fn proto_enum_constant_uses_accessors_and_constructor() {
    let constant = ProtoEnumConstant::new("my.pkg.Color", 2);
    assert_eq!(constant.enum_type(), "my.pkg.Color");
    assert_eq!(constant.value(), 2);
}

#[test]
fn residual_expr_exposes_expr_accessor() {
    let env = Env::builder().with_variable("x", Type::Int).build();
    let program = env.compile("x + 1").unwrap();

    let mut activation = Activation::new();
    // Leave `x` unknown so the expression cannot fully fold.
    activation.insert_unknown("x", cel::UnknownSet::new(vec![1]));

    let (residual, _trace) = program.eval_residual(&activation);
    // The residual still references `x`, so it is not a bare literal. We only
    // assert that the accessors are reachable and agree with each other.
    let borrowed = residual.expr().clone();
    assert_eq!(borrowed, residual.into_expr());
}

#[test]
fn fixed_offset_and_utc_timezones_resolve() {
    // Fixed-offset and UTC timezone handling must work regardless of whether the
    // IANA timezone database feature is compiled in.
    let env = Env::default();

    let utc = env
        .compile(r#"timestamp("2009-02-13T23:31:30Z").getHours("UTC")"#)
        .unwrap()
        .eval(&Activation::new())
        .unwrap();
    assert_eq!(utc, Value::Int(23));

    let offset = env
        .compile(r#"timestamp("2009-02-13T23:31:30Z").getHours("+01:00")"#)
        .unwrap()
        .eval(&Activation::new())
        .unwrap();
    assert_eq!(offset, Value::Int(0));
}

#[cfg(feature = "timezones")]
#[test]
fn named_iana_timezone_resolves_with_feature() {
    let env = Env::default();
    let hours = env
        .compile(r#"timestamp("2009-02-13T23:31:30Z").getHours("America/New_York")"#)
        .unwrap()
        .eval(&Activation::new())
        .unwrap();
    // 23:31:30 UTC is 18:31:30 in America/New_York (EST, UTC-5) on this date.
    assert_eq!(hours, Value::Int(18));
}

#[cfg(not(feature = "timezones"))]
#[test]
fn named_iana_timezone_errors_without_feature() {
    let env = Env::default();
    let error = env
        .compile(r#"timestamp("2009-02-13T23:31:30Z").getHours("America/New_York")"#)
        .unwrap()
        .eval(&Activation::new())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("timezone database support disabled"),
        "expected a disabled-timezone error, got: {error}"
    );
}
