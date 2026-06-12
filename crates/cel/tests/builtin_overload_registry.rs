//! Standard builtin overload registry catalog
//! (the `standard_builtin_overloads_expose_*` overload-id family).

use cel::Type;

#[test]
fn standard_builtin_overloads_expose_logical_operator_family() {
    let registry = cel::standard_builtin_function_overloads();

    let and = registry
        .get("_&&_")
        .expect("logical conjunction is registered");
    assert_eq!(
        and.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["logical_and"],
    );
    assert!(
        and.matching_overload_ids_for_call(&[Type::Int, Type::Bool], false)
            .is_empty(),
        "logical conjunction has no integer overload",
    );

    let or = registry
        .get("_||_")
        .expect("logical disjunction is registered");
    assert_eq!(
        or.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["logical_or"],
    );

    let not = registry.get("!_").expect("logical negation is registered");
    assert_eq!(
        not.matching_overload_ids_for_call(&[Type::Bool], false),
        vec!["logical_not"],
    );
    assert!(
        not.matching_overload_ids_for_call(&[Type::String], false)
            .is_empty(),
        "logical negation has no string overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_scalar_arithmetic_family() {
    let registry = cel::standard_builtin_function_overloads();

    let add = registry.get("_+_").expect("addition is registered");
    for (left, right, overload_id) in [
        (Type::Int, Type::Int, "add_int64"),
        (Type::Uint, Type::Uint, "add_uint64"),
        (Type::Double, Type::Double, "add_double"),
        (Type::String, Type::String, "add_string"),
        (Type::Bytes, Type::Bytes, "add_bytes"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&[left, right], false),
            vec![overload_id],
        );
    }
    // The list overload uses a `dyn` element type that matches any concrete
    // list element, reproducing the prior `[List(_), List(_)]` arm.
    assert_eq!(
        add.matching_overload_ids_for_call(
            &[
                Type::List(Box::new(Type::Int)),
                Type::List(Box::new(Type::String)),
            ],
            false,
        ),
        vec!["add_list"],
    );
    assert!(
        add.matching_overload_ids_for_call(&[Type::Int, Type::Double], false)
            .is_empty(),
        "addition has no mixed int/double overload",
    );

    let subtract = registry.get("_-_").expect("subtraction is registered");
    assert_eq!(
        subtract.matching_overload_ids_for_call(&[Type::Uint, Type::Uint], false),
        vec!["subtract_uint64"],
    );

    let modulo = registry.get("_%_").expect("modulo is registered");
    assert_eq!(
        modulo.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["modulo_int64"],
    );
    assert!(
        modulo
            .matching_overload_ids_for_call(&[Type::Double, Type::Double], false)
            .is_empty(),
        "modulo has no double overload",
    );

    let negate = registry.get("-_").expect("unary negation is registered");
    assert_eq!(
        negate.matching_overload_ids_for_call(&[Type::Int], false),
        vec!["negate_int64"],
    );
    assert_eq!(
        negate.matching_overload_ids_for_call(&[Type::Double], false),
        vec!["negate_double"],
    );
    assert!(
        negate
            .matching_overload_ids_for_call(&[Type::Uint], false)
            .is_empty(),
        "unary negation has no uint overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_time_arithmetic_family() {
    // Well-known types appear in two forms in the checker: `WellKnown("timestamp")`
    // (from the WellKnownType proto enum) and `Message("google.protobuf.Timestamp")`
    // (from a fully-qualified message name). Both forms must resolve to the correct
    // overload id via `match_declared_type`'s WKT dual-form equivalence.
    let registry = cel::standard_builtin_function_overloads();

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    let add = registry.get("_+_").expect("addition is registered");
    let subtract = registry.get("_-_").expect("subtraction is registered");

    // --- WellKnown form (canonical registry form) ---
    for (params, expected_id) in [
        (vec![ts_wkt(), dur_wkt()], "add_timestamp_duration"),
        (vec![dur_wkt(), ts_wkt()], "add_duration_timestamp"),
        (vec![dur_wkt(), dur_wkt()], "add_duration_duration"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_+_ WellKnown form for {expected_id}",
        );
    }
    for (params, expected_id) in [
        (vec![ts_wkt(), ts_wkt()], "subtract_timestamp_timestamp"),
        (vec![ts_wkt(), dur_wkt()], "subtract_timestamp_duration"),
        (vec![dur_wkt(), dur_wkt()], "subtract_duration_duration"),
    ] {
        assert_eq!(
            subtract.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_-_ WellKnown form for {expected_id}",
        );
    }

    // --- Message form (dual form — proves WKT-aware matching) ---
    // `match_declared_type` must treat `Message("google.protobuf.Timestamp")`
    // as equivalent to `WellKnown("timestamp")`, and similarly for duration.
    for (params, expected_id) in [
        (vec![ts_msg(), dur_msg()], "add_timestamp_duration"),
        (vec![dur_msg(), ts_msg()], "add_duration_timestamp"),
        (vec![dur_msg(), dur_msg()], "add_duration_duration"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_+_ Message form for {expected_id}",
        );
    }
    for (params, expected_id) in [
        (vec![ts_msg(), ts_msg()], "subtract_timestamp_timestamp"),
        (vec![ts_msg(), dur_msg()], "subtract_timestamp_duration"),
        (vec![dur_msg(), dur_msg()], "subtract_duration_duration"),
    ] {
        assert_eq!(
            subtract.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_-_ Message form for {expected_id}",
        );
    }

    // --- Cross-form (WellKnown × Message) — also equivalent ---
    assert_eq!(
        add.matching_overload_ids_for_call(&[ts_wkt(), dur_msg()], false),
        vec!["add_timestamp_duration"],
        "_+_ cross-form ts_wkt + dur_msg",
    );
    assert_eq!(
        subtract.matching_overload_ids_for_call(&[ts_msg(), dur_wkt()], false),
        vec!["subtract_timestamp_duration"],
        "_-_ cross-form ts_msg - dur_wkt",
    );

    // --- Negative: no overload for unrelated pairings ---
    assert!(
        add.matching_overload_ids_for_call(&[ts_wkt(), ts_wkt()], false)
            .is_empty(),
        "_+_ has no timestamp+timestamp overload",
    );
    assert!(
        subtract
            .matching_overload_ids_for_call(&[dur_wkt(), ts_wkt()], false)
            .is_empty(),
        "_-_ has no duration-timestamp overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_comparison_family() {
    // Well-known types appear in two forms: `WellKnown("timestamp")` and
    // `Message("google.protobuf.Timestamp")`. Both must resolve to the same
    // overload id via `match_declared_type`'s WKT dual-form equivalence.
    let registry = cel::standard_builtin_function_overloads();

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    // Each operator carries the same concrete type-pair matrix; ids are
    // uniformly `{prefix}_{suffix}`.
    for (function, prefix) in [
        ("_<_", "less"),
        ("_<=_", "less_equals"),
        ("_>_", "greater"),
        ("_>=_", "greater_equals"),
    ] {
        let decl = registry
            .get(function)
            .unwrap_or_else(|| panic!("{function} is registered"));
        for (left, right, suffix) in [
            (Type::Bool, Type::Bool, "bool"),
            (Type::Int, Type::Int, "int64"),
            (Type::Int, Type::Uint, "int64_uint64"),
            (Type::Int, Type::Double, "int64_double"),
            (Type::Uint, Type::Uint, "uint64"),
            (Type::Uint, Type::Int, "uint64_int64"),
            (Type::Uint, Type::Double, "uint64_double"),
            (Type::Double, Type::Double, "double"),
            (Type::Double, Type::Int, "double_int64"),
            (Type::Double, Type::Uint, "double_uint64"),
            (Type::String, Type::String, "string"),
            (Type::Bytes, Type::Bytes, "bytes"),
        ] {
            assert_eq!(
                decl.matching_overload_ids_for_call(&[left, right], false),
                vec![format!("{prefix}_{suffix}")],
                "{function}",
            );
        }

        // --- WellKnown form: timestamp and duration comparisons ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), ts_wkt()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} WellKnown timestamp pairs",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_wkt(), dur_wkt()], false),
            vec![format!("{prefix}_duration")],
            "{function} WellKnown duration pairs",
        );

        // --- Message form: proves WKT dual-form equivalence ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_msg(), ts_msg()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} Message form timestamp pairs",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_msg(), dur_msg()], false),
            vec![format!("{prefix}_duration")],
            "{function} Message form duration pairs",
        );

        // --- Cross-form (WellKnown × Message) ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), ts_msg()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} cross-form ts_wkt × ts_msg",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_msg(), dur_wkt()], false),
            vec![format!("{prefix}_duration")],
            "{function} cross-form dur_msg × dur_wkt",
        );

        // --- Negative: mixed timestamp/duration has no overload ---
        assert!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), dur_wkt()], false)
                .is_empty(),
            "{function} has no timestamp/duration mixed overload",
        );
    }
}

#[test]
fn standard_builtin_overloads_expose_conversion_family() {
    let registry = cel::standard_builtin_function_overloads();

    // bool: concrete Bool and String sources resolve through the registry.
    let bool_decl = registry.get("bool").expect("bool is registered");
    assert_eq!(
        bool_decl.matching_overload_ids_for_call(&[Type::Bool], false),
        vec!["bool_to_bool"],
    );
    assert_eq!(
        bool_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_bool"],
    );

    // bytes: concrete Bytes and String sources.
    let bytes_decl = registry.get("bytes").expect("bytes is registered");
    assert_eq!(
        bytes_decl.matching_overload_ids_for_call(&[Type::Bytes], false),
        vec!["bytes_to_bytes"],
    );
    assert_eq!(
        bytes_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_bytes"],
    );

    // double: concrete Double, Int, Uint, String sources.
    let double_decl = registry.get("double").expect("double is registered");
    for (src, id) in [
        (Type::Double, "double_to_double"),
        (Type::Int, "int64_to_double"),
        (Type::Uint, "uint64_to_double"),
        (Type::String, "string_to_double"),
    ] {
        assert_eq!(
            double_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "double({id})",
        );
    }

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    // duration: String → duration and duration → duration both resolve through
    // the registry (WKT dual-form matching confirms both WellKnown and Message
    // forms resolve to duration_to_duration).
    let duration_decl = registry.get("duration").expect("duration is registered");
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_duration"],
    );
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_duration"],
        "duration(WellKnown duration)",
    );
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_duration"],
        "duration(Message duration)",
    );

    // int: concrete Int, Uint, Double, String plus WKT timestamp and duration
    // sources — all resolve through the registry.
    let int_decl = registry.get("int").expect("int is registered");
    for (src, id) in [
        (Type::Int, "int64_to_int64"),
        (Type::Uint, "uint64_to_int64"),
        (Type::Double, "double_to_int64"),
        (Type::String, "string_to_int64"),
    ] {
        assert_eq!(
            int_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "int({id})",
        );
    }
    // WKT timestamp/duration — WellKnown and Message forms both resolve.
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_int64"],
        "int(WellKnown timestamp)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_int64"],
        "int(WellKnown duration)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_int64"],
        "int(Message timestamp)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_int64"],
        "int(Message duration)",
    );

    // string: concrete String, Bool, Bytes, Double, Int, Uint plus WKT
    // timestamp and duration — all resolve through the registry.
    let string_decl = registry.get("string").expect("string is registered");
    for (src, id) in [
        (Type::String, "string_to_string"),
        (Type::Bool, "bool_to_string"),
        (Type::Bytes, "bytes_to_string"),
        (Type::Double, "double_to_string"),
        (Type::Int, "int64_to_string"),
        (Type::Uint, "uint64_to_string"),
    ] {
        assert_eq!(
            string_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "string({id})",
        );
    }
    // WKT timestamp/duration — WellKnown and Message forms both resolve.
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_string"],
        "string(WellKnown timestamp)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_string"],
        "string(WellKnown duration)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_string"],
        "string(Message timestamp)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_string"],
        "string(Message duration)",
    );

    // timestamp: concrete Int and String plus WKT timestamp → timestamp.
    let timestamp_decl = registry.get("timestamp").expect("timestamp is registered");
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[Type::Int], false),
        vec!["int64_to_timestamp"],
    );
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_timestamp"],
    );
    // WKT timestamp — WellKnown and Message forms both resolve.
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_timestamp"],
        "timestamp(WellKnown timestamp)",
    );
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_timestamp"],
        "timestamp(Message timestamp)",
    );

    // uint: concrete Uint, Int, Double, String sources.
    let uint_decl = registry.get("uint").expect("uint is registered");
    for (src, id) in [
        (Type::Uint, "uint64_to_uint64"),
        (Type::Int, "int64_to_uint64"),
        (Type::Double, "double_to_uint64"),
        (Type::String, "string_to_uint64"),
    ] {
        assert_eq!(
            uint_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "uint({id})",
        );
    }
}

#[test]
fn standard_builtin_overloads_expose_membership_and_index_families() {
    let registry = cel::standard_builtin_function_overloads();

    // @in: element in list → in_list; element in map → in_map.
    let in_decl = registry.get("@in").expect("@in is registered");
    assert_eq!(
        in_decl
            .matching_overload_ids_for_call(&[Type::Int, Type::List(Box::new(Type::Int))], false,),
        vec!["in_list"],
        "@in list",
    );
    assert_eq!(
        in_decl.matching_overload_ids_for_call(
            &[
                Type::String,
                Type::Map(Box::new(Type::String), Box::new(Type::Int)),
            ],
            false,
        ),
        vec!["in_map"],
        "@in map",
    );
    assert!(
        in_decl
            .matching_overload_ids_for_call(&[Type::Int, Type::Int], false)
            .is_empty(),
        "@in with non-collection second arg returns no overload",
    );

    // _[_]: list[index] → index_list; map[key] → index_map.
    let index_decl = registry.get("_[_]").expect("_[_] is registered");
    assert_eq!(
        index_decl
            .matching_overload_ids_for_call(&[Type::List(Box::new(Type::Int)), Type::Int], false,),
        vec!["index_list"],
        "_[_] list",
    );
    assert_eq!(
        index_decl.matching_overload_ids_for_call(
            &[
                Type::Map(Box::new(Type::String), Box::new(Type::Int)),
                Type::String,
            ],
            false,
        ),
        vec!["index_map"],
        "_[_] map",
    );
}

#[test]
fn standard_builtin_overloads_expose_equality_family() {
    let registry = cel::standard_builtin_function_overloads();

    // _==_: CEL uses a single overload id (`equals`) for all type pairs.
    // The overload is declared with [Dyn, Dyn] parameters, making it a wildcard
    // that matches any two arguments — homogeneous or heterogeneous.
    let eq_decl = registry.get("_==_").expect("_==_ is registered");
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["equals"],
        "_==_ homogeneous int pair",
    );
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Int, Type::String], false),
        vec!["equals"],
        "_==_ heterogeneous pair still resolves (wildcard overload)",
    );
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["equals"],
        "_==_ bool pair",
    );

    // _!=_: same pattern, overload id is `not_equals`.
    let ne_decl = registry.get("_!=_").expect("_!=_ is registered");
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["not_equals"],
        "_!=_ homogeneous int pair",
    );
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::Int, Type::String], false),
        vec!["not_equals"],
        "_!=_ heterogeneous pair still resolves (wildcard overload)",
    );
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::String, Type::String], false),
        vec!["not_equals"],
        "_!=_ string pair",
    );
}
