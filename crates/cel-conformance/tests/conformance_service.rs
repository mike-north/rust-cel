use std::collections::{BTreeSet, HashMap};

use cel_conformance::matcher::{
    assert_match, ConformanceOutcome, ConformanceValue, ExpectedResult,
};
use cel_conformance::pb;
use cel_conformance::runner::{
    assert_expected_match, case_has_suite_extension_version_preflight, CaseExecutor,
    NativeCelExecutor,
};
use cel_conformance::NativeConformanceService;
use cel_conformance::{load_corpus, workspace_root, SimpleTestCase};
use protobuf::descriptor::field_descriptor_proto;
use protobuf::well_known_types::any::Any;
use protobuf::well_known_types::duration::Duration;
use protobuf::well_known_types::empty::Empty;
use protobuf::well_known_types::struct_::{
    value as pb_struct_value, ListValue as PbListValue, NullValue, Struct as PbStruct,
    Value as PbJsonValue,
};
use protobuf::well_known_types::timestamp::Timestamp;
use protobuf::Message;

const DURATION_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Duration";
const TIMESTAMP_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Timestamp";
const EMPTY_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Empty";
const PROTOBUF_ANY: &str = "google.protobuf.Any";
const TYPE_URL_PREFIX: &str = "type.googleapis.com/";
const PROTO2_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto2.TestAllTypes";
const PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto2.TestAllTypes.NestedMessage";
const PROTO3_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto3.TestAllTypes";
const PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto3.TestAllTypes.NestedMessage";
const PROTO3_NESTED_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto3.NestedTestAllTypes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proto2ExtensionKind {
    Int32,
    Int64,
    Message,
    Enum,
    RepeatedMessage,
}

fn int_expr_value(value: i64) -> pb::eval::ExprValue {
    let mut pb_value = pb::value::Value::new();
    pb_value.set_int64_value(value);

    let mut expr_value = pb::eval::ExprValue::new();
    expr_value.set_value(pb_value);
    expr_value
}

fn expr_value_from_value(value: &cel::Value) -> pb::eval::ExprValue {
    let mut expr_value = pb::eval::ExprValue::new();
    expr_value.set_value(value_to_proto(value));
    expr_value
}

fn value_to_proto(value: &cel::Value) -> pb::value::Value {
    let mut pb_value = pb::value::Value::new();
    match value {
        cel::Value::Null => pb_value.set_null_value(NullValue::NULL_VALUE),
        cel::Value::Bool(value) => pb_value.set_bool_value(*value),
        cel::Value::Int(value) => pb_value.set_int64_value(*value),
        cel::Value::Uint(value) => pb_value.set_uint64_value(*value),
        cel::Value::Double(value) => pb_value.set_double_value(*value),
        cel::Value::String(value) => pb_value.set_string_value(value.to_string()),
        cel::Value::Bytes(value) => pb_value.set_bytes_value(value.to_vec()),
        cel::Value::Enum { type_name, value } => {
            let mut enum_value = pb::value::EnumValue::new();
            enum_value.type_ = type_name.clone();
            enum_value.value = *value;
            pb_value.set_enum_value(enum_value);
        }
        cel::Value::List(values) => {
            let mut list = pb::value::ListValue::new();
            list.values = values.iter().map(value_to_proto).collect();
            pb_value.set_list_value(list);
        }
        cel::Value::Map(entries) => {
            let mut map = pb::value::MapValue::new();
            for (key, value) in entries.iter() {
                let mut entry = pb::value::map_value::Entry::new();
                entry.key = protobuf::MessageField::some(value_to_proto(key));
                entry.value = protobuf::MessageField::some(value_to_proto(value));
                map.entries.push(entry);
            }
            pb_value.set_map_value(map);
        }
        cel::Value::Type(value) => pb_value.set_type_value(value.clone()),
        cel::Value::Timestamp { seconds, nanos } => pb_value.set_object_value(timestamp_any(
            *seconds,
            i32::try_from(*nanos).expect("timestamp nanos fit protobuf int32"),
        )),
        cel::Value::Duration { seconds, nanos } => {
            pb_value.set_object_value(duration_any(*seconds, *nanos))
        }
        cel::Value::Object { type_name, fields } if is_conformance_test_all_types(type_name) => {
            pb_value.set_object_value(conformance_test_all_types_any(type_name, fields));
        }
        cel::Value::Object { type_name, fields }
            if is_conformance_test_all_types_nested_message(type_name) =>
        {
            pb_value.set_object_value(conformance_test_all_types_nested_message_any(
                type_name, fields,
            ));
        }
        cel::Value::Object { type_name, fields }
            if type_name == "google.protobuf.Empty" && fields.is_empty() =>
        {
            pb_value.set_object_value(empty_any());
        }
        cel::Value::Object { fields, .. } => {
            // Suite-format message_type_extension descriptors are lowered into
            // CheckRequest declarations because the conformance service proto
            // has no descriptor-set field. Evaluation can still prove the same
            // selection semantics by transporting arbitrary suite message
            // bindings as their CEL map-shaped field projection.
            pb_value.set_map_value(generic_object_fields_to_map_value(fields));
        }
        other => panic!("test helper cannot encode service binding {other:?}"),
    }
    pb_value
}

fn generic_object_fields_to_map_value(fields: &[(String, cel::Value)]) -> pb::value::MapValue {
    let mut map = pb::value::MapValue::new();
    for (field, value) in fields {
        let mut entry = pb::value::map_value::Entry::new();
        let mut key = pb::value::Value::new();
        key.set_string_value(field.clone());
        entry.key = protobuf::MessageField::some(key);
        entry.value = protobuf::MessageField::some(value_to_proto(value));
        map.entries.push(entry);
    }
    map
}

fn duration_any(seconds: i64, nanos: i32) -> Any {
    let mut duration = Duration::new();
    duration.seconds = seconds;
    duration.nanos = nanos;
    any_from_message(DURATION_TYPE_URL, &duration)
}

fn timestamp_any(seconds: i64, nanos: i32) -> Any {
    let mut timestamp = Timestamp::new();
    timestamp.seconds = seconds;
    timestamp.nanos = nanos;
    any_from_message(TIMESTAMP_TYPE_URL, &timestamp)
}

fn empty_any() -> Any {
    any_from_message(EMPTY_TYPE_URL, &Empty::new())
}

fn any_from_message<M>(type_url: &str, message: &M) -> Any
where
    M: Message,
{
    let mut any = Any::new();
    any.type_url = type_url.to_owned();
    any.value = message.write_to_bytes().expect("well-known Any payload");
    any
}

fn outcome_from_expr_value(value: &pb::eval::ExprValue, strong_enums: bool) -> ConformanceOutcome {
    use pb::eval::expr_value::Kind;

    match value.kind.as_ref().expect("service result kind") {
        Kind::Value(value) => {
            ConformanceOutcome::Value(conformance_value_from_proto(value, strong_enums))
        }
        Kind::Error(error) => ConformanceOutcome::EvalError(
            error
                .errors
                .iter()
                .map(|status| status.message.as_str())
                .collect::<Vec<_>>()
                .join("; "),
        ),
        Kind::Unknown(unknown) => ConformanceOutcome::Unknown(unknown.exprs.clone()),
        other => panic!("test helper cannot decode service result {other:?}"),
    }
}

fn checked_expr_type_key(value: &pb::checked::CheckedExpr) -> String {
    let root_id = value.expr.as_ref().expect("checked expr root").id;
    checked_expr_type_key_for_id(value, root_id)
}

fn checked_expr_type_key_for_id(value: &pb::checked::CheckedExpr, expr_id: i64) -> String {
    type_key_from_proto(
        value
            .type_map
            .get(&expr_id)
            .unwrap_or_else(|| panic!("checked output type for expr {expr_id}")),
    )
}

fn checked_root_overload_ids(source: &str) -> Vec<String> {
    checked_root_overload_ids_with_type_env(source, Vec::new())
}

fn checked_root_overload_ids_with_type_env(
    source: &str,
    type_env: Vec<pb::checked::Decl>,
) -> Vec<String> {
    let service = NativeConformanceService::new();
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = source.to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "{source} parse issues: {:?}",
        parse_response.issues
    );

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = type_env;
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "{source} check issues: {:?}",
        check_response.issues
    );

    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    let root_id = checked_expr.expr.as_ref().expect("root expr").id;
    checked_expr
        .reference_map
        .get(&root_id)
        .unwrap_or_else(|| panic!("{source} root call reference"))
        .overload_id
        .clone()
}

fn assert_macro_call_ids_match_replacement(source: &str, type_env: Vec<pb::checked::Decl>) {
    let service = NativeConformanceService::new();
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = source.to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "{source} parse issues: {:?}",
        parse_response.issues
    );

    let parsed_expr = parse_response.parsed_expr.as_ref().expect("parsed expr");
    let root_id = parsed_expr.expr.as_ref().expect("root expr").id;
    let parse_macro_call = parsed_expr
        .source_info
        .as_ref()
        .expect("parse source info")
        .macro_calls
        .get(&root_id)
        .unwrap_or_else(|| panic!("{source} parse macro call metadata"));
    assert_eq!(
        parse_macro_call.id, root_id,
        "{source} parse macro call should retain the replaced expression id"
    );

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = protobuf::MessageField::some(parsed_expr.clone());
    check_request.type_env = type_env;
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "{source} check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    let checked_macro_call = checked_expr
        .source_info
        .as_ref()
        .expect("checked source info")
        .macro_calls
        .get(&root_id)
        .unwrap_or_else(|| panic!("{source} checked macro call metadata"));
    assert_eq!(
        checked_macro_call.id, root_id,
        "{source} checked macro call should retain the replaced expression id"
    );
}

fn assert_parse_macro_call_id_matches_replacement(source: &str) {
    let service = NativeConformanceService::new();
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = source.to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "{source} parse issues: {:?}",
        parse_response.issues
    );

    let parsed_expr = parse_response.parsed_expr.as_ref().expect("parsed expr");
    let root_id = parsed_expr.expr.as_ref().expect("root expr").id;
    let macro_call = parsed_expr
        .source_info
        .as_ref()
        .expect("parse source info")
        .macro_calls
        .get(&root_id)
        .unwrap_or_else(|| panic!("{source} parse macro call metadata"));
    assert_eq!(
        macro_call.id, root_id,
        "{source} parse macro call should retain the replaced expression id"
    );
}

fn checked_expr_with_type_env(
    source: &str,
    type_env: Vec<pb::checked::Decl>,
) -> pb::checked::CheckedExpr {
    let service = NativeConformanceService::new();
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = source.to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "{source} parse issues: {:?}",
        parse_response.issues
    );

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = type_env;
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "{source} check issues: {:?}",
        check_response.issues
    );

    check_response
        .checked_expr
        .as_ref()
        .expect("checked expr")
        .clone()
}

fn type_key_from_proto(value: &pb::checked::Type) -> String {
    use pb::checked::type_::{PrimitiveType, Type_kind, WellKnownType};

    match value.type_kind.as_ref().expect("type kind") {
        Type_kind::Dyn(_) => "dyn".to_owned(),
        Type_kind::Null(_) => "null".to_owned(),
        Type_kind::Primitive(primitive) => match primitive.enum_value_or_default() {
            PrimitiveType::BOOL => "bool".to_owned(),
            PrimitiveType::INT64 => "int".to_owned(),
            PrimitiveType::UINT64 => "uint".to_owned(),
            PrimitiveType::DOUBLE => "double".to_owned(),
            PrimitiveType::STRING => "string".to_owned(),
            PrimitiveType::BYTES => "bytes".to_owned(),
            PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED => "dyn".to_owned(),
        },
        Type_kind::Wrapper(primitive) => {
            format!(
                "wrapper<{}>",
                primitive_type_key(primitive.enum_value_or_default())
            )
        }
        Type_kind::WellKnown(well_known) => match well_known.enum_value_or_default() {
            WellKnownType::ANY => "well_known<any>".to_owned(),
            WellKnownType::TIMESTAMP => "well_known<timestamp>".to_owned(),
            WellKnownType::DURATION => "well_known<duration>".to_owned(),
            WellKnownType::WELL_KNOWN_TYPE_UNSPECIFIED => "dyn".to_owned(),
        },
        Type_kind::ListType(list) => {
            format!(
                "list<{}>",
                type_key_from_proto(list.elem_type.as_ref().expect("list element type"))
            )
        }
        Type_kind::MapType(map) => {
            let key = type_key_from_proto(map.key_type.as_ref().expect("map key type"));
            let value = type_key_from_proto(map.value_type.as_ref().expect("map value type"));
            format!("map<{key},{value}>")
        }
        Type_kind::MessageType(message) => format!("message<{message}>"),
        Type_kind::AbstractType(abstract_type) => {
            let params = abstract_type
                .parameter_types
                .iter()
                .map(type_key_from_proto)
                .collect::<Vec<_>>()
                .join(",");
            format!("abstract<{}:{params}>", abstract_type.name)
        }
        Type_kind::TypeParam(param) => format!("param<{param}>"),
        Type_kind::Type(inner) => format!("type<{}>", type_key_from_proto(inner)),
        Type_kind::Function(_) | Type_kind::Error(_) => "dyn".to_owned(),
        _ => "dyn".to_owned(),
    }
}

fn primitive_type_key(value: pb::checked::type_::PrimitiveType) -> &'static str {
    use pb::checked::type_::PrimitiveType;

    match value {
        PrimitiveType::BOOL => "bool",
        PrimitiveType::INT64 => "int",
        PrimitiveType::UINT64 => "uint",
        PrimitiveType::DOUBLE => "double",
        PrimitiveType::STRING => "string",
        PrimitiveType::BYTES => "bytes",
        PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED => "dyn",
    }
}

fn conformance_value_from_proto(value: &pb::value::Value, strong_enums: bool) -> ConformanceValue {
    use pb::value::value::Kind;

    match value.kind.as_ref().expect("value kind") {
        Kind::NullValue(_) => ConformanceValue::Null,
        Kind::BoolValue(value) => ConformanceValue::Bool(*value),
        Kind::Int64Value(value) => ConformanceValue::Int(*value),
        Kind::Uint64Value(value) => ConformanceValue::Uint(*value),
        Kind::DoubleValue(value) => ConformanceValue::Double(*value),
        Kind::StringValue(value) => ConformanceValue::String(value.clone()),
        Kind::BytesValue(value) => ConformanceValue::Bytes(value.clone()),
        Kind::EnumValue(value) => ConformanceValue::Enum {
            type_name: value.type_.clone(),
            value: value.value,
        },
        Kind::ListValue(value) => ConformanceValue::List(
            value
                .values
                .iter()
                .map(|value| conformance_value_from_proto(value, strong_enums))
                .collect(),
        ),
        Kind::MapValue(value) => ConformanceValue::Map(
            value
                .entries
                .iter()
                .map(|entry| {
                    (
                        conformance_value_from_proto(
                            entry.key.as_ref().expect("map key"),
                            strong_enums,
                        ),
                        conformance_value_from_proto(
                            entry.value.as_ref().expect("map value"),
                            strong_enums,
                        ),
                    )
                })
                .collect(),
        ),
        Kind::TypeValue(value) => ConformanceValue::Type(value.clone()),
        Kind::ObjectValue(value) => conformance_value_from_any(value, strong_enums),
        other => panic!("test helper cannot decode service value {other:?}"),
    }
}

fn conformance_value_from_any(value: &Any, strong_enums: bool) -> ConformanceValue {
    match value.type_url.as_str() {
        DURATION_TYPE_URL => {
            let duration = Duration::parse_from_bytes(&value.value).expect("duration Any");
            ConformanceValue::Duration {
                seconds: duration.seconds,
                nanos: duration.nanos,
            }
        }
        TIMESTAMP_TYPE_URL => {
            let timestamp = Timestamp::parse_from_bytes(&value.value).expect("timestamp Any");
            ConformanceValue::Timestamp {
                seconds: timestamp.seconds,
                nanos: timestamp.nanos.try_into().expect("timestamp nanos"),
            }
        }
        type_url if is_conformance_test_all_types_type_url(type_url) => {
            let type_name = type_url
                .strip_prefix(TYPE_URL_PREFIX)
                .expect("checked conformance type URL");
            conformance_test_all_types_from_wire(type_name, &value.value, strong_enums)
        }
        type_url if is_conformance_test_all_types_nested_message_type_url(type_url) => {
            let type_name = type_url
                .strip_prefix(TYPE_URL_PREFIX)
                .expect("checked nested message type URL");
            conformance_test_all_types_nested_message_from_wire(type_name, &value.value)
        }
        other => panic!("test helper cannot decode service object value {other}"),
    }
}

fn is_conformance_test_all_types_type_url(type_url: &str) -> bool {
    type_url
        .strip_prefix(TYPE_URL_PREFIX)
        .is_some_and(is_conformance_test_all_types)
}

fn is_conformance_test_all_types_nested_message_type_url(type_url: &str) -> bool {
    type_url
        .strip_prefix(TYPE_URL_PREFIX)
        .is_some_and(is_conformance_test_all_types_nested_message)
}

fn is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(type_name, PROTO2_TEST_ALL_TYPES | PROTO3_TEST_ALL_TYPES)
}

fn is_conformance_test_all_types_nested_message(type_name: &str) -> bool {
    matches!(
        type_name,
        PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE | PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE
    )
}

fn nested_message_type_name_for_test_all_types(type_name: &str) -> &'static str {
    match type_name {
        PROTO2_TEST_ALL_TYPES => PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE,
        PROTO3_TEST_ALL_TYPES => PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE,
        other => panic!("unsupported TestAllTypes parent type {other}"),
    }
}

fn proto2_extension_field(field: &str) -> Option<(u64, Proto2ExtensionKind)> {
    match field {
        "cel.expr.conformance.proto2.int32_ext" => Some((1000, Proto2ExtensionKind::Int32)),
        "cel.expr.conformance.proto2.nested_ext" => Some((1001, Proto2ExtensionKind::Message)),
        "cel.expr.conformance.proto2.test_all_types_ext" => {
            Some((1002, Proto2ExtensionKind::Message))
        }
        "cel.expr.conformance.proto2.nested_enum_ext" => Some((1003, Proto2ExtensionKind::Enum)),
        "cel.expr.conformance.proto2.repeated_test_all_types" => {
            Some((1004, Proto2ExtensionKind::RepeatedMessage))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext" => {
            Some((1005, Proto2ExtensionKind::Int64))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext" => {
            Some((1006, Proto2ExtensionKind::Message))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext" => {
            Some((1007, Proto2ExtensionKind::Enum))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types" => {
            Some((1008, Proto2ExtensionKind::RepeatedMessage))
        }
        _ => None,
    }
}

fn proto2_extension_field_name(number: u64) -> Option<(&'static str, Proto2ExtensionKind)> {
    match number {
        1000 => Some((
            "cel.expr.conformance.proto2.int32_ext",
            Proto2ExtensionKind::Int32,
        )),
        1001 => Some((
            "cel.expr.conformance.proto2.nested_ext",
            Proto2ExtensionKind::Message,
        )),
        1002 => Some((
            "cel.expr.conformance.proto2.test_all_types_ext",
            Proto2ExtensionKind::Message,
        )),
        1003 => Some((
            "cel.expr.conformance.proto2.nested_enum_ext",
            Proto2ExtensionKind::Enum,
        )),
        1004 => Some((
            "cel.expr.conformance.proto2.repeated_test_all_types",
            Proto2ExtensionKind::RepeatedMessage,
        )),
        1005 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext",
            Proto2ExtensionKind::Int64,
        )),
        1006 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext",
            Proto2ExtensionKind::Message,
        )),
        1007 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext",
            Proto2ExtensionKind::Enum,
        )),
        1008 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types",
            Proto2ExtensionKind::RepeatedMessage,
        )),
        _ => None,
    }
}

fn conformance_test_all_types_any(type_name: &str, fields: &[(String, cel::Value)]) -> Any {
    let mut any = Any::new();
    any.type_url = format!("{TYPE_URL_PREFIX}{type_name}");
    any.value = conformance_test_all_types_to_wire(type_name, fields);
    any
}

fn conformance_test_all_types_nested_message_any(
    type_name: &str,
    fields: &[(String, cel::Value)],
) -> Any {
    let mut any = Any::new();
    any.type_url = format!("{TYPE_URL_PREFIX}{type_name}");
    any.value = conformance_test_all_types_nested_message_to_wire(fields);
    any
}

fn conformance_test_all_types_from_wire(
    type_name: &str,
    bytes: &[u8],
    strong_enums: bool,
) -> ConformanceValue {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index).expect("field key");
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 0) => Some((
                "single_int32".to_owned(),
                ConformanceValue::Int(read_varint(bytes, &mut index).expect("int32") as i32 as i64),
            )),
            (2, 0) => Some((
                "single_int64".to_owned(),
                ConformanceValue::Int(read_varint(bytes, &mut index).expect("int64") as i64),
            )),
            (3, 0) => Some((
                "single_uint32".to_owned(),
                ConformanceValue::Uint(u64::from(
                    read_varint(bytes, &mut index).expect("uint32") as u32
                )),
            )),
            (4, 0) => Some((
                "single_uint64".to_owned(),
                ConformanceValue::Uint(read_varint(bytes, &mut index).expect("uint64")),
            )),
            (5, 0) => Some((
                "single_sint32".to_owned(),
                ConformanceValue::Int(decode_zigzag32(
                    read_varint(bytes, &mut index).expect("sint32"),
                ) as i64),
            )),
            (6, 0) => Some((
                "single_sint64".to_owned(),
                ConformanceValue::Int(decode_zigzag64(
                    read_varint(bytes, &mut index).expect("sint64"),
                )),
            )),
            (7, 5) => Some((
                "single_fixed32".to_owned(),
                ConformanceValue::Uint(u64::from(
                    read_fixed32(bytes, &mut index).expect("fixed32"),
                )),
            )),
            (8, 1) => Some((
                "single_fixed64".to_owned(),
                ConformanceValue::Uint(read_fixed64(bytes, &mut index).expect("fixed64")),
            )),
            (9, 5) => Some((
                "single_sfixed32".to_owned(),
                ConformanceValue::Int(i64::from(
                    read_fixed32(bytes, &mut index).expect("sfixed32") as i32,
                )),
            )),
            (10, 1) => Some((
                "single_sfixed64".to_owned(),
                ConformanceValue::Int(read_fixed64(bytes, &mut index).expect("sfixed64") as i64),
            )),
            (11, 5) => Some((
                "single_float".to_owned(),
                ConformanceValue::Double(f64::from(f32::from_bits(
                    read_fixed32(bytes, &mut index).expect("float"),
                ))),
            )),
            (12, 1) => Some((
                "single_double".to_owned(),
                ConformanceValue::Double(f64::from_bits(
                    read_fixed64(bytes, &mut index).expect("double"),
                )),
            )),
            (13, 0) => Some((
                "single_bool".to_owned(),
                ConformanceValue::Bool(read_varint(bytes, &mut index).expect("bool") != 0),
            )),
            (14, 2) => Some((
                "single_string".to_owned(),
                ConformanceValue::String(read_string(bytes, &mut index)),
            )),
            (15, 2) => Some((
                "single_bytes".to_owned(),
                ConformanceValue::Bytes(read_length_delimited_field(bytes, &mut index).to_vec()),
            )),
            (18, 0) => Some((
                "in".to_owned(),
                ConformanceValue::Bool(read_varint(bytes, &mut index).expect("in") != 0),
            )),
            (21, 2) => Some((
                "single_nested_message".to_owned(),
                conformance_test_all_types_nested_message_from_wire(
                    nested_message_type_name_for_test_all_types(type_name),
                    read_length_delimited_field(bytes, &mut index),
                ),
            )),
            (23, 2) => Some((
                "standalone_message".to_owned(),
                conformance_test_all_types_nested_message_from_wire(
                    nested_message_type_name_for_test_all_types(type_name),
                    read_length_delimited_field(bytes, &mut index),
                ),
            )),
            (24, 0) => Some((
                "standalone_enum".to_owned(),
                conformance_enum_value(
                    type_name,
                    read_varint(bytes, &mut index).expect("standalone enum") as i32,
                    strong_enums,
                ),
            )),
            (51, 2) => Some((
                "repeated_nested_message".to_owned(),
                ConformanceValue::List(vec![conformance_test_all_types_nested_message_from_wire(
                    nested_message_type_name_for_test_all_types(type_name),
                    read_length_delimited_field(bytes, &mut index),
                )]),
            )),
            (1000..=1008, _) => {
                if let Some((field_name, kind)) = proto2_extension_field_name(field_number) {
                    Some((
                        field_name.to_owned(),
                        read_proto2_extension_value(kind, bytes, &mut index, wire_type),
                    ))
                } else {
                    skip_wire_field(bytes, &mut index, wire_type);
                    None
                }
            }
            (100, 2) => Some((
                "single_any".to_owned(),
                conformance_google_protobuf_any_field(read_length_delimited_field(
                    bytes, &mut index,
                )),
            )),
            (101, 2) => Some((
                "single_duration".to_owned(),
                conformance_duration_value(read_length_delimited_field(bytes, &mut index)),
            )),
            (102, 2) => Some((
                "single_timestamp".to_owned(),
                conformance_timestamp_value(read_length_delimited_field(bytes, &mut index)),
            )),
            (103, 2) => Some((
                "single_struct".to_owned(),
                conformance_json_struct_value(read_length_delimited_field(bytes, &mut index)),
            )),
            (104, 2) => Some((
                "single_value".to_owned(),
                conformance_json_value(read_length_delimited_field(bytes, &mut index)),
            )),
            (52, 0) => Some((
                "repeated_nested_enum".to_owned(),
                ConformanceValue::List(vec![conformance_enum_value(
                    type_name,
                    read_varint(bytes, &mut index).expect("repeated enum") as i32,
                    strong_enums,
                )]),
            )),
            (61, 2) => Some((
                "map_string_string".to_owned(),
                read_map_string_string_entry(read_length_delimited_field(bytes, &mut index)),
            )),
            (78, 2) => Some((
                "map_int32_int64".to_owned(),
                read_map_int32_int64_entry(read_length_delimited_field(bytes, &mut index)),
            )),
            (105..=113, 2) => {
                let field_name = wrapper_field_name(field_number).expect("wrapper field");
                Some((
                    field_name.to_owned(),
                    read_wrapper_value(field_name, read_length_delimited_field(bytes, &mut index)),
                ))
            }
            (114, 2) => Some((
                "list_value".to_owned(),
                conformance_json_list_value(read_length_delimited_field(bytes, &mut index)),
            )),
            (400, 2) => Some((
                "oneof_type".to_owned(),
                ConformanceValue::Object {
                    type_name: PROTO3_NESTED_TEST_ALL_TYPES.to_owned(),
                    fields: nested_test_all_types_from_wire(
                        read_length_delimited_field(bytes, &mut index),
                        strong_enums,
                    ),
                },
            )),
            (500..=516, 0) => Some((
                reserved_bool_field_name(field_number)
                    .expect("reserved bool")
                    .to_owned(),
                ConformanceValue::Bool(read_varint(bytes, &mut index).expect("reserved bool") != 0),
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type);
                None
            }
        };
        if let Some((name, value)) = field {
            push_object_field(&mut fields, name, value);
        }
    }
    ConformanceValue::Object {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn nested_test_all_types_from_wire(
    bytes: &[u8],
    strong_enums: bool,
) -> Vec<(String, ConformanceValue)> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index).expect("nested field key");
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 2) => Some((
                "child".to_owned(),
                ConformanceValue::Object {
                    type_name: PROTO3_NESTED_TEST_ALL_TYPES.to_owned(),
                    fields: nested_test_all_types_from_wire(
                        read_length_delimited_field(bytes, &mut index),
                        strong_enums,
                    ),
                },
            )),
            (2, 2) => Some((
                "payload".to_owned(),
                conformance_test_all_types_from_wire(
                    PROTO3_TEST_ALL_TYPES,
                    read_length_delimited_field(bytes, &mut index),
                    strong_enums,
                ),
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type);
                None
            }
        };
        if let Some((name, value)) = field {
            push_object_field(&mut fields, name, value);
        }
    }
    fields
}

fn conformance_test_all_types_nested_message_from_wire(
    type_name: &str,
    bytes: &[u8],
) -> ConformanceValue {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index).expect("nested message field key");
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 0) => Some((
                "bb".to_owned(),
                ConformanceValue::Int(read_varint(bytes, &mut index).expect("bb") as i32 as i64),
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type);
                None
            }
        };
        if let Some((name, value)) = field {
            fields.push((name, value));
        }
    }
    ConformanceValue::Object {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn read_proto2_extension_value(
    kind: Proto2ExtensionKind,
    bytes: &[u8],
    index: &mut usize,
    wire_type: u64,
) -> ConformanceValue {
    match (kind, wire_type) {
        (Proto2ExtensionKind::Int32, 0) => {
            ConformanceValue::Int(read_varint(bytes, index).expect("int32_ext") as i32 as i64)
        }
        (Proto2ExtensionKind::Int64, 0) => {
            ConformanceValue::Int(read_varint(bytes, index).expect("int64_ext") as i64)
        }
        (Proto2ExtensionKind::Enum, 0) => {
            ConformanceValue::Int(read_varint(bytes, index).expect("nested_enum_ext") as i32 as i64)
        }
        (Proto2ExtensionKind::Message, 2) => conformance_test_all_types_from_wire(
            PROTO2_TEST_ALL_TYPES,
            read_length_delimited_field(bytes, index),
            false,
        ),
        (Proto2ExtensionKind::RepeatedMessage, 2) => {
            ConformanceValue::List(vec![conformance_test_all_types_from_wire(
                PROTO2_TEST_ALL_TYPES,
                read_length_delimited_field(bytes, index),
                false,
            )])
        }
        other => panic!("test helper cannot decode proto2 extension value {other:?}"),
    }
}

fn conformance_enum_value(type_name: &str, value: i32, strong_enums: bool) -> ConformanceValue {
    if strong_enums {
        ConformanceValue::Enum {
            type_name: format!("{type_name}.NestedEnum"),
            value,
        }
    } else {
        ConformanceValue::Int(i64::from(value))
    }
}

fn conformance_google_protobuf_any_field(bytes: &[u8]) -> ConformanceValue {
    let value = Any::parse_from_bytes(bytes).expect("google.protobuf.Any field");
    ConformanceValue::Object {
        type_name: PROTOBUF_ANY.to_owned(),
        fields: vec![
            (
                "type_url".to_owned(),
                ConformanceValue::String(value.type_url),
            ),
            ("value".to_owned(), ConformanceValue::Bytes(value.value)),
        ],
    }
}

fn conformance_duration_value(bytes: &[u8]) -> ConformanceValue {
    let duration = Duration::parse_from_bytes(bytes).expect("google.protobuf.Duration field");
    ConformanceValue::Duration {
        seconds: duration.seconds,
        nanos: duration.nanos,
    }
}

fn conformance_timestamp_value(bytes: &[u8]) -> ConformanceValue {
    let timestamp = Timestamp::parse_from_bytes(bytes).expect("google.protobuf.Timestamp field");
    ConformanceValue::Timestamp {
        seconds: timestamp.seconds,
        nanos: timestamp.nanos.try_into().expect("timestamp nanos"),
    }
}

fn conformance_json_value(bytes: &[u8]) -> ConformanceValue {
    let value = PbJsonValue::parse_from_bytes(bytes).expect("google.protobuf.Value field");
    conformance_value_from_json_value(&value)
}

fn conformance_json_struct_value(bytes: &[u8]) -> ConformanceValue {
    let value = PbStruct::parse_from_bytes(bytes).expect("google.protobuf.Struct field");
    conformance_value_from_json_struct(&value)
}

fn conformance_json_list_value(bytes: &[u8]) -> ConformanceValue {
    let value = PbListValue::parse_from_bytes(bytes).expect("google.protobuf.ListValue field");
    conformance_value_from_json_list(&value)
}

fn conformance_value_from_json_value(value: &PbJsonValue) -> ConformanceValue {
    match value.kind.as_ref() {
        None | Some(pb_struct_value::Kind::NullValue(_)) => ConformanceValue::Null,
        Some(pb_struct_value::Kind::NumberValue(value)) => ConformanceValue::Double(*value),
        Some(pb_struct_value::Kind::StringValue(value)) => ConformanceValue::String(value.clone()),
        Some(pb_struct_value::Kind::BoolValue(value)) => ConformanceValue::Bool(*value),
        Some(pb_struct_value::Kind::StructValue(value)) => {
            conformance_value_from_json_struct(value)
        }
        Some(pb_struct_value::Kind::ListValue(value)) => conformance_value_from_json_list(value),
        Some(other) => panic!("test helper cannot decode JSON protobuf value {other:?}"),
    }
}

fn conformance_value_from_json_struct(value: &PbStruct) -> ConformanceValue {
    let mut fields = value.fields.iter().collect::<Vec<_>>();
    fields.sort_by_key(|(key, _)| *key);
    ConformanceValue::Map(
        fields
            .into_iter()
            .map(|(key, value)| {
                (
                    ConformanceValue::String(key.clone()),
                    conformance_value_from_json_value(value),
                )
            })
            .collect(),
    )
}

fn conformance_value_from_json_list(value: &PbListValue) -> ConformanceValue {
    ConformanceValue::List(
        value
            .values
            .iter()
            .map(conformance_value_from_json_value)
            .collect(),
    )
}

fn read_map_int32_int64_entry(bytes: &[u8]) -> ConformanceValue {
    let mut index = 0usize;
    let mut key = None;
    let mut value = None;
    while index < bytes.len() {
        let tag = read_varint(bytes, &mut index).expect("map tag");
        match (tag >> 3, tag & 0x07) {
            (1, 0) => {
                key = Some(ConformanceValue::Int(
                    read_varint(bytes, &mut index).expect("map key") as i32 as i64,
                ));
            }
            (2, 0) => {
                value = Some(ConformanceValue::Int(
                    read_varint(bytes, &mut index).expect("map value") as i64,
                ));
            }
            (_, wire_type) => skip_wire_field(bytes, &mut index, wire_type),
        }
    }
    ConformanceValue::Map(vec![(key.expect("map key"), value.expect("map value"))])
}

fn read_map_string_string_entry(bytes: &[u8]) -> ConformanceValue {
    let mut index = 0usize;
    let mut key = None;
    let mut value = None;
    while index < bytes.len() {
        let tag = read_varint(bytes, &mut index).expect("map tag");
        match (tag >> 3, tag & 0x07) {
            (1, 2) => key = Some(ConformanceValue::String(read_string(bytes, &mut index))),
            (2, 2) => value = Some(ConformanceValue::String(read_string(bytes, &mut index))),
            (_, wire_type) => skip_wire_field(bytes, &mut index, wire_type),
        }
    }
    ConformanceValue::Map(vec![(key.expect("map key"), value.expect("map value"))])
}

fn push_object_field(
    fields: &mut Vec<(String, ConformanceValue)>,
    name: String,
    value: ConformanceValue,
) {
    if is_repeated_list_field(&name) {
        if let Some((_, ConformanceValue::List(existing_entries))) =
            fields.iter_mut().find(|(field, _)| field == &name)
        {
            let ConformanceValue::List(next_entries) = value else {
                return;
            };
            existing_entries.extend(next_entries);
            return;
        }
        fields.push((name, value));
        return;
    }

    if let ConformanceValue::Map(next_entries) = value {
        if let Some((_, ConformanceValue::Map(existing_entries))) =
            fields.iter_mut().find(|(field, _)| field == &name)
        {
            existing_entries.extend(next_entries);
            return;
        }
        fields.push((name, ConformanceValue::Map(next_entries)));
        return;
    }
    fields.push((name, value));
}

fn is_repeated_list_field(name: &str) -> bool {
    matches!(name, "repeated_nested_enum" | "repeated_nested_message")
        || matches!(
            proto2_extension_field(name),
            Some((_, Proto2ExtensionKind::RepeatedMessage))
        )
}

fn conformance_test_all_types_to_wire(type_name: &str, fields: &[(String, cel::Value)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("single_int32", cel::Value::Int(value)) => {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_int64", cel::Value::Int(value)) => {
                write_varint(2 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_uint32", cel::Value::Uint(value)) => {
                write_varint(3 << 3, &mut bytes);
                write_varint(*value, &mut bytes);
            }
            ("single_uint64", cel::Value::Uint(value)) => {
                write_varint(4 << 3, &mut bytes);
                write_varint(*value, &mut bytes);
            }
            ("single_sint32", cel::Value::Int(value)) => {
                write_varint(5 << 3, &mut bytes);
                write_varint(encode_zigzag32(*value as i32), &mut bytes);
            }
            ("single_sint64", cel::Value::Int(value)) => {
                write_varint(6 << 3, &mut bytes);
                write_varint(encode_zigzag64(*value), &mut bytes);
            }
            ("single_fixed32", cel::Value::Uint(value)) => {
                write_varint((7 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&(*value as u32).to_le_bytes());
            }
            ("single_fixed64", cel::Value::Uint(value)) => {
                write_varint((8 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_sfixed32", cel::Value::Int(value)) => {
                write_varint((9 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&(*value as i32).to_le_bytes());
            }
            ("single_sfixed64", cel::Value::Int(value)) => {
                write_varint((10 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_float", cel::Value::Double(value)) => {
                write_varint((11 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&(*value as f32).to_bits().to_le_bytes());
            }
            ("single_double", cel::Value::Double(value)) => {
                write_varint((12 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_bits().to_le_bytes());
            }
            ("single_bool", cel::Value::Bool(value)) => {
                write_varint(13 << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            ("single_string", cel::Value::String(value)) => {
                write_length_delimited(14, value.as_bytes(), &mut bytes);
            }
            ("single_bytes", cel::Value::Bytes(value)) => {
                write_length_delimited(15, value, &mut bytes);
            }
            ("in", cel::Value::Bool(value)) => {
                write_varint(18 << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            (
                "single_nested_message",
                cel::Value::Object {
                    type_name: nested_type,
                    fields,
                },
            ) if nested_type == nested_message_type_name_for_test_all_types(type_name) => {
                write_length_delimited(
                    21,
                    &conformance_test_all_types_nested_message_to_wire(fields),
                    &mut bytes,
                );
            }
            (
                "standalone_message",
                cel::Value::Object {
                    type_name: nested_type,
                    fields,
                },
            ) if nested_type == nested_message_type_name_for_test_all_types(type_name) => {
                write_length_delimited(
                    23,
                    &conformance_test_all_types_nested_message_to_wire(fields),
                    &mut bytes,
                );
            }
            ("standalone_enum", cel::Value::Int(value)) => {
                write_varint(24 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("standalone_enum", cel::Value::Enum { value, .. }) => {
                write_varint(24 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_any", cel::Value::Object { type_name, fields })
                if type_name == PROTOBUF_ANY =>
            {
                write_length_delimited(100, &google_protobuf_any_to_wire(fields), &mut bytes);
            }
            ("single_duration", cel::Value::Duration { seconds, nanos }) => {
                write_length_delimited(101, &duration_to_wire(*seconds, *nanos), &mut bytes);
            }
            ("single_timestamp", cel::Value::Timestamp { seconds, nanos }) => {
                write_length_delimited(102, &timestamp_to_wire(*seconds, *nanos), &mut bytes);
            }
            ("single_struct", cel::Value::Map(entries)) => {
                write_length_delimited(103, &json_struct_to_wire(entries.entries()), &mut bytes);
            }
            ("single_value", value) => {
                write_length_delimited(104, &json_value_to_wire(value), &mut bytes);
            }
            ("repeated_nested_enum", cel::Value::List(values)) => {
                for value in values.iter() {
                    let value = match value {
                        cel::Value::Int(value) => *value as i32,
                        cel::Value::Enum { value, .. } => *value,
                        other => panic!("unsupported repeated enum value {other:?}"),
                    };
                    write_varint(52 << 3, &mut bytes);
                    write_varint(value as u64, &mut bytes);
                }
            }
            ("repeated_nested_message", cel::Value::List(values)) => {
                let expected_type = nested_message_type_name_for_test_all_types(type_name);
                for value in values.iter() {
                    let cel::Value::Object {
                        type_name: nested_type,
                        fields,
                    } = value
                    else {
                        panic!("repeated_nested_message entries must be nested messages");
                    };
                    assert_eq!(nested_type, expected_type);
                    write_length_delimited(
                        51,
                        &conformance_test_all_types_nested_message_to_wire(fields),
                        &mut bytes,
                    );
                }
            }
            (field, value) if wrapper_field_number(field).is_some() => {
                write_length_delimited(
                    wrapper_field_number(field).unwrap(),
                    &wrapper_value_to_wire(field, value),
                    &mut bytes,
                );
            }
            ("list_value", cel::Value::List(values)) => {
                write_length_delimited(114, &json_list_to_wire(values), &mut bytes);
            }
            ("map_string_string", cel::Value::Map(entries)) => {
                for (key, value) in entries.iter() {
                    let (cel::Value::String(key), cel::Value::String(value)) = (key, value) else {
                        panic!("map_string_string entries must be string:string");
                    };
                    write_length_delimited(61, &map_string_string_entry(key, value), &mut bytes);
                }
            }
            ("map_int32_int64", cel::Value::Map(entries)) => {
                for (key, value) in entries.iter() {
                    let (cel::Value::Int(key), cel::Value::Int(value)) = (key, value) else {
                        panic!("map_int32_int64 entries must be int:int");
                    };
                    write_length_delimited(
                        78,
                        &map_int32_int64_entry(*key as i32, *value),
                        &mut bytes,
                    );
                }
            }
            (field, value) if proto2_extension_field(field).is_some() => {
                let (number, kind) =
                    proto2_extension_field(field).expect("checked proto2 extension field");
                write_proto2_extension_value(number, kind, value, &mut bytes);
            }
            ("oneof_type", cel::Value::Object { type_name, fields })
                if type_name == PROTO3_NESTED_TEST_ALL_TYPES =>
            {
                write_length_delimited(400, &nested_test_all_types_to_wire(fields), &mut bytes);
            }
            (field, cel::Value::Bool(value)) if reserved_bool_field_number(field).is_some() => {
                write_varint(reserved_bool_field_number(field).unwrap() << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            other => panic!("test helper cannot encode TestAllTypes field {other:?}"),
        }
    }
    bytes
}

fn nested_test_all_types_to_wire(fields: &[(String, cel::Value)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("child", cel::Value::Object { type_name, fields })
                if type_name == PROTO3_NESTED_TEST_ALL_TYPES =>
            {
                write_length_delimited(1, &nested_test_all_types_to_wire(fields), &mut bytes);
            }
            ("payload", cel::Value::Object { type_name, fields })
                if type_name == PROTO3_TEST_ALL_TYPES =>
            {
                write_length_delimited(
                    2,
                    &conformance_test_all_types_to_wire(type_name, fields),
                    &mut bytes,
                );
            }
            other => panic!("test helper cannot encode NestedTestAllTypes field {other:?}"),
        }
    }
    bytes
}

fn conformance_test_all_types_nested_message_to_wire(fields: &[(String, cel::Value)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("bb", cel::Value::Int(value)) => {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            other => panic!("test helper cannot encode NestedMessage field {other:?}"),
        }
    }
    bytes
}

fn write_proto2_extension_value(
    number: u64,
    kind: Proto2ExtensionKind,
    value: &cel::Value,
    bytes: &mut Vec<u8>,
) {
    match (kind, value) {
        (Proto2ExtensionKind::Int32, cel::Value::Int(value))
        | (Proto2ExtensionKind::Enum, cel::Value::Int(value)) => {
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
        }
        (Proto2ExtensionKind::Enum, cel::Value::Enum { value, .. }) => {
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
        }
        (Proto2ExtensionKind::Int64, cel::Value::Int(value)) => {
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
        }
        (Proto2ExtensionKind::Message, cel::Value::Object { type_name, fields })
            if type_name == PROTO2_TEST_ALL_TYPES =>
        {
            write_length_delimited(
                number,
                &conformance_test_all_types_to_wire(type_name, fields),
                bytes,
            );
        }
        (Proto2ExtensionKind::RepeatedMessage, cel::Value::List(values)) => {
            for value in values.iter() {
                let cel::Value::Object { type_name, fields } = value else {
                    panic!("repeated proto2 extension entries must be TestAllTypes objects");
                };
                assert_eq!(type_name, PROTO2_TEST_ALL_TYPES);
                write_length_delimited(
                    number,
                    &conformance_test_all_types_to_wire(type_name, fields),
                    bytes,
                );
            }
        }
        other => panic!("test helper cannot encode proto2 extension value {other:?}"),
    }
}

fn type_env_decls(case: &SimpleTestCase) -> Vec<pb::checked::Decl> {
    assert!(
        case.type_env.unsupported.is_empty(),
        "{} has unsupported type_env declarations: {:?}",
        case.id,
        case.type_env.unsupported
    );
    let mut decls = Vec::new();
    decls.extend(
        case.type_env
            .variables
            .iter()
            .map(|(name, ty)| ident_decl(name, ty)),
    );
    decls.extend(
        case.type_env
            .functions
            .iter()
            .map(|(name, decl)| function_decl(name, decl)),
    );
    for (name, ty) in &case.type_env.variables {
        append_message_field_decls(
            name,
            ty,
            &case.type_env.message_fields,
            &mut BTreeSet::new(),
            &mut decls,
        );
    }
    decls.extend(
        case.type_env
            .enum_constants
            .keys()
            .map(|name| ident_decl(name, &cel::Type::Int)),
    );
    // Encode proto2 singular field membership as marker declarations so the
    // service can reconstruct proto2 presence semantics at eval time. Each
    // marker uses the sentinel prefix `__proto2_singular__` followed by the
    // fully-qualified type name and field name separated by dots, declared
    // with type bool. `type_env_from_proto` in corpus.rs recognises this
    // prefix and populates `TypeEnv::proto2_singular_fields`.
    for (type_name, field_names) in &case.type_env.proto2_singular_fields {
        for field_name in field_names {
            let marker_name = format!("__proto2_singular__{type_name}.{field_name}");
            decls.push(ident_decl(&marker_name, &cel::Type::Bool));
        }
    }
    // Encode oneof member field membership as marker declarations so the
    // service can reconstruct oneof presence semantics at eval time. Each
    // marker uses the sentinel prefix `__oneof_member__` followed by the
    // fully-qualified type name and field name separated by dots, declared
    // with type bool. `type_env_from_proto` in corpus.rs recognises this
    // prefix and populates `TypeEnv::oneof_fields`. This covers both real
    // oneof members and proto3 optional-keyword fields (synthetic oneofs).
    for (type_name, field_names) in &case.type_env.oneof_fields {
        for field_name in field_names {
            let marker_name = format!("__oneof_member__{type_name}.{field_name}");
            decls.push(ident_decl(&marker_name, &cel::Type::Bool));
        }
    }
    decls
}

fn append_message_field_decls(
    prefix: &str,
    ty: &cel::Type,
    message_fields: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, cel::Type>,
    >,
    visited: &mut BTreeSet<String>,
    decls: &mut Vec<pb::checked::Decl>,
) {
    let cel::Type::Message(type_name) = ty else {
        return;
    };
    let Some(fields) = message_fields.get(type_name) else {
        return;
    };
    if !visited.insert(type_name.clone()) {
        return;
    }
    // CheckRequest has no descriptor-set field. The service corpus adapter
    // lowers suite descriptor metadata to dotted declarations so the
    // upstream-shaped request can still prove the same checked result type.
    for (field, field_type) in fields {
        let field_path = format!("{prefix}.{field}");
        decls.push(ident_decl(&field_path, field_type));
        append_message_field_decls(&field_path, field_type, message_fields, visited, decls);
    }
    visited.remove(type_name);
}

fn ident_decl(name: &str, ty: &cel::Type) -> pb::checked::Decl {
    let mut ident = pb::checked::decl::IdentDecl::new();
    ident.type_ = protobuf::MessageField::some(type_to_check_proto(ty));

    let mut decl = pb::checked::Decl::new();
    decl.name = name.to_owned();
    decl.set_ident(ident);
    decl
}

fn function_decl(name: &str, decl: &cel::FunctionDecl) -> pb::checked::Decl {
    let mut function = pb::checked::decl::FunctionDecl::new();
    function.overloads = decl
        .overloads()
        .iter()
        .enumerate()
        .map(|(index, overload)| {
            let mut pb_overload = pb::checked::decl::function_decl::Overload::new();
            pb_overload.overload_id = overload
                .overload_id()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{name}_{index}"));
            pb_overload.is_instance_function = overload.is_instance_function();
            pb_overload.params = overload.params().iter().map(type_to_check_proto).collect();
            pb_overload.result_type =
                protobuf::MessageField::some(type_to_check_proto(overload.result_type()));
            pb_overload
        })
        .collect();

    let mut pb_decl = pb::checked::Decl::new();
    pb_decl.name = name.to_owned();
    pb_decl.set_function(function);
    pb_decl
}

fn instance_function_decl(
    name: &str,
    overload_id: &str,
    params: Vec<cel::Type>,
    result_type: cel::Type,
) -> pb::checked::Decl {
    let mut overload = pb::checked::decl::function_decl::Overload::new();
    overload.overload_id = overload_id.to_owned();
    overload.is_instance_function = true;
    overload.params = params.iter().map(type_to_check_proto).collect();
    overload.result_type = protobuf::MessageField::some(type_to_check_proto(&result_type));

    let mut function = pb::checked::decl::FunctionDecl::new();
    function.overloads = vec![overload];

    let mut decl = pb::checked::Decl::new();
    decl.name = name.to_owned();
    decl.set_function(function);
    decl
}

fn type_to_check_proto(value: &cel::Type) -> pb::checked::Type {
    use pb::checked::type_::{ListType, MapType, PrimitiveType, WellKnownType};

    let mut ty = pb::checked::Type::new();
    match value {
        cel::Type::Dyn => ty.set_dyn(protobuf::well_known_types::empty::Empty::new()),
        cel::Type::TypeParam(param) => ty.set_type_param(param.clone()),
        cel::Type::Null => ty.set_null(NullValue::NULL_VALUE),
        cel::Type::Bool => ty.set_primitive(PrimitiveType::BOOL),
        cel::Type::Int => ty.set_primitive(PrimitiveType::INT64),
        cel::Type::Uint => ty.set_primitive(PrimitiveType::UINT64),
        cel::Type::Double => ty.set_primitive(PrimitiveType::DOUBLE),
        cel::Type::String => ty.set_primitive(PrimitiveType::STRING),
        cel::Type::Bytes => ty.set_primitive(PrimitiveType::BYTES),
        cel::Type::Wrapper(inner) => ty.set_wrapper(primitive_type(inner)),
        cel::Type::WellKnown(name) if name == "timestamp" => {
            ty.set_well_known(WellKnownType::TIMESTAMP)
        }
        cel::Type::WellKnown(name) if name == "duration" => {
            ty.set_well_known(WellKnownType::DURATION)
        }
        cel::Type::WellKnown(name) if name == "any" => ty.set_well_known(WellKnownType::ANY),
        cel::Type::WellKnown(_) => ty.set_dyn(protobuf::well_known_types::empty::Empty::new()),
        cel::Type::Message(type_name) => ty.set_message_type(type_name.clone()),
        cel::Type::Type(inner) => ty.set_type(type_to_check_proto(inner)),
        cel::Type::List(element) => {
            let mut list = ListType::new();
            list.elem_type = protobuf::MessageField::some(type_to_check_proto(element));
            ty.set_list_type(list);
        }
        cel::Type::Map(key, value) => {
            let mut map = MapType::new();
            map.key_type = protobuf::MessageField::some(type_to_check_proto(key));
            map.value_type = protobuf::MessageField::some(type_to_check_proto(value));
            ty.set_map_type(map);
        }
        cel::Type::Abstract { name, parameters } => {
            let mut abstract_type = pb::checked::type_::AbstractType::new();
            abstract_type.name = name.clone();
            abstract_type.parameter_types = parameters.iter().map(type_to_check_proto).collect();
            ty.set_abstract_type(abstract_type);
        }
        // `cel::Type` is `#[non_exhaustive]`; fail closed (panic) rather than
        // encoding an unknown future variant as a default/empty protobuf type.
        other => panic!("unsupported cel::Type variant in type_to_check_proto: {other:?}"),
    }
    ty
}

fn primitive_type(value: &cel::Type) -> pb::checked::type_::PrimitiveType {
    use pb::checked::type_::PrimitiveType;

    match value {
        cel::Type::Bool => PrimitiveType::BOOL,
        cel::Type::Int => PrimitiveType::INT64,
        cel::Type::Uint => PrimitiveType::UINT64,
        cel::Type::Double => PrimitiveType::DOUBLE,
        cel::Type::String => PrimitiveType::STRING,
        cel::Type::Bytes => PrimitiveType::BYTES,
        _ => PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED,
    }
}

fn google_protobuf_any_to_wire(fields: &[(String, cel::Value)]) -> Vec<u8> {
    let mut any = Any::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("type_url", cel::Value::String(value)) => any.type_url = value.to_string(),
            ("value", cel::Value::Bytes(value)) => any.value = value.to_vec(),
            other => panic!("test helper cannot encode google.protobuf.Any field {other:?}"),
        }
    }
    any.write_to_bytes().expect("google.protobuf.Any wire")
}

fn duration_to_wire(seconds: i64, nanos: i32) -> Vec<u8> {
    let mut duration = Duration::new();
    duration.seconds = seconds;
    duration.nanos = nanos;
    duration
        .write_to_bytes()
        .expect("google.protobuf.Duration wire")
}

fn timestamp_to_wire(seconds: i64, nanos: u32) -> Vec<u8> {
    let mut timestamp = Timestamp::new();
    timestamp.seconds = seconds;
    timestamp.nanos = nanos.try_into().expect("timestamp nanos fit int32");
    timestamp
        .write_to_bytes()
        .expect("google.protobuf.Timestamp wire")
}

fn json_value_to_wire(value: &cel::Value) -> Vec<u8> {
    json_value_from_cel(value)
        .write_to_bytes()
        .expect("google.protobuf.Value wire")
}

fn json_struct_to_wire(entries: &[(cel::Value, cel::Value)]) -> Vec<u8> {
    json_struct_from_cel(entries)
        .write_to_bytes()
        .expect("google.protobuf.Struct wire")
}

fn json_list_to_wire(values: &[cel::Value]) -> Vec<u8> {
    json_list_from_cel(values)
        .write_to_bytes()
        .expect("google.protobuf.ListValue wire")
}

fn json_value_from_cel(value: &cel::Value) -> PbJsonValue {
    let mut json = PbJsonValue::new();
    match value {
        cel::Value::Null => json.set_null_value(NullValue::NULL_VALUE),
        cel::Value::Bool(value) => json.set_bool_value(*value),
        cel::Value::Int(value) => json.set_number_value(*value as f64),
        cel::Value::Uint(value) => json.set_number_value(*value as f64),
        cel::Value::Double(value) => json.set_number_value(*value),
        cel::Value::String(value) => json.set_string_value(value.to_string()),
        cel::Value::List(values) => json.set_list_value(json_list_from_cel(values)),
        cel::Value::Map(entries) => json.set_struct_value(json_struct_from_cel(entries.entries())),
        other => panic!("test helper cannot encode JSON protobuf value {other:?}"),
    }
    json
}

fn json_struct_from_cel(entries: &[(cel::Value, cel::Value)]) -> PbStruct {
    let mut json = PbStruct::new();
    for (key, value) in entries {
        let cel::Value::String(key) = key else {
            panic!("google.protobuf.Struct keys must be strings");
        };
        json.fields
            .insert(key.to_string(), json_value_from_cel(value));
    }
    json
}

fn json_list_from_cel(values: &[cel::Value]) -> PbListValue {
    let mut json = PbListValue::new();
    json.values = values.iter().map(json_value_from_cel).collect();
    json
}

fn wrapper_field_name(number: u64) -> Option<&'static str> {
    match number {
        105 => Some("single_int64_wrapper"),
        106 => Some("single_int32_wrapper"),
        107 => Some("single_double_wrapper"),
        108 => Some("single_float_wrapper"),
        109 => Some("single_uint64_wrapper"),
        110 => Some("single_uint32_wrapper"),
        111 => Some("single_string_wrapper"),
        112 => Some("single_bool_wrapper"),
        113 => Some("single_bytes_wrapper"),
        _ => None,
    }
}

fn wrapper_field_number(field: &str) -> Option<u64> {
    match field {
        "single_int64_wrapper" => Some(105),
        "single_int32_wrapper" => Some(106),
        "single_double_wrapper" => Some(107),
        "single_float_wrapper" => Some(108),
        "single_uint64_wrapper" => Some(109),
        "single_uint32_wrapper" => Some(110),
        "single_string_wrapper" => Some(111),
        "single_bool_wrapper" => Some(112),
        "single_bytes_wrapper" => Some(113),
        _ => None,
    }
}

fn read_wrapper_value(field: &str, bytes: &[u8]) -> ConformanceValue {
    if bytes.is_empty() {
        return wrapper_default_value(field);
    }
    let mut index = 0usize;
    let mut value = wrapper_default_value(field);
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index).expect("wrapper key");
        match (key >> 3, key & 0x07, field) {
            (1, 0, "single_bool_wrapper") => {
                value = ConformanceValue::Bool(read_varint(bytes, &mut index).expect("bool") != 0);
            }
            (1, 0, "single_int32_wrapper") => {
                value = ConformanceValue::Int(
                    read_varint(bytes, &mut index).expect("int32") as i32 as i64,
                );
            }
            (1, 0, "single_int64_wrapper") => {
                value =
                    ConformanceValue::Int(read_varint(bytes, &mut index).expect("int64") as i64);
            }
            (1, 0, "single_uint32_wrapper") => {
                value = ConformanceValue::Uint(u64::from(
                    read_varint(bytes, &mut index).expect("uint32") as u32,
                ));
            }
            (1, 0, "single_uint64_wrapper") => {
                value = ConformanceValue::Uint(read_varint(bytes, &mut index).expect("uint64"));
            }
            (1, 1, "single_double_wrapper") => {
                value = ConformanceValue::Double(f64::from_bits(
                    read_fixed64(bytes, &mut index).expect("double"),
                ));
            }
            (1, 5, "single_float_wrapper") => {
                value = ConformanceValue::Double(f64::from(f32::from_bits(
                    read_fixed32(bytes, &mut index).expect("float"),
                )));
            }
            (1, 2, "single_string_wrapper") => {
                value = ConformanceValue::String(read_string(bytes, &mut index));
            }
            (1, 2, "single_bytes_wrapper") => {
                value = ConformanceValue::Bytes(
                    read_length_delimited_field(bytes, &mut index).to_vec(),
                );
            }
            (_, wire_type, _) => skip_wire_field(bytes, &mut index, wire_type),
        }
    }
    value
}

fn wrapper_default_value(field: &str) -> ConformanceValue {
    match field {
        "single_bool_wrapper" => ConformanceValue::Bool(false),
        "single_bytes_wrapper" => ConformanceValue::Bytes(Vec::new()),
        "single_double_wrapper" | "single_float_wrapper" => ConformanceValue::Double(0.0),
        "single_int32_wrapper" | "single_int64_wrapper" => ConformanceValue::Int(0),
        "single_string_wrapper" => ConformanceValue::String(String::new()),
        "single_uint32_wrapper" | "single_uint64_wrapper" => ConformanceValue::Uint(0),
        _ => ConformanceValue::Null,
    }
}

fn wrapper_value_to_wire(field: &str, value: &cel::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    match (field, value) {
        ("single_bool_wrapper", cel::Value::Bool(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(u64::from(*value), &mut bytes);
        }
        ("single_int32_wrapper", cel::Value::Int(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value as u64, &mut bytes);
        }
        ("single_int64_wrapper", cel::Value::Int(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value as u64, &mut bytes);
        }
        ("single_uint32_wrapper", cel::Value::Uint(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value, &mut bytes);
        }
        ("single_uint64_wrapper", cel::Value::Uint(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value, &mut bytes);
        }
        ("single_double_wrapper", cel::Value::Double(value)) => {
            write_varint((1 << 3) | 1, &mut bytes);
            bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        ("single_float_wrapper", cel::Value::Double(value)) => {
            write_varint((1 << 3) | 5, &mut bytes);
            bytes.extend_from_slice(&(*value as f32).to_bits().to_le_bytes());
        }
        ("single_string_wrapper", cel::Value::String(value)) => {
            write_length_delimited(1, value.as_bytes(), &mut bytes);
        }
        ("single_bytes_wrapper", cel::Value::Bytes(value)) => {
            write_length_delimited(1, value, &mut bytes);
        }
        other => panic!("unsupported wrapper field {other:?}"),
    }
    bytes
}

fn map_int32_int64_entry(key: i32, value: i64) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_varint(1 << 3, &mut bytes);
    write_varint(key as u64, &mut bytes);
    write_varint(2 << 3, &mut bytes);
    write_varint(value as u64, &mut bytes);
    bytes
}

fn map_string_string_entry(key: &str, value: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_length_delimited(1, key.as_bytes(), &mut bytes);
    write_length_delimited(2, value.as_bytes(), &mut bytes);
    bytes
}

fn reserved_bool_field_name(number: u64) -> Option<&'static str> {
    match number {
        500 => Some("as"),
        501 => Some("break"),
        502 => Some("const"),
        503 => Some("continue"),
        504 => Some("else"),
        505 => Some("for"),
        506 => Some("function"),
        507 => Some("if"),
        508 => Some("import"),
        509 => Some("let"),
        510 => Some("loop"),
        511 => Some("package"),
        512 => Some("namespace"),
        513 => Some("return"),
        514 => Some("var"),
        515 => Some("void"),
        516 => Some("while"),
        _ => None,
    }
}

fn reserved_bool_field_number(field: &str) -> Option<u64> {
    match field {
        "as" => Some(500),
        "break" => Some(501),
        "const" => Some(502),
        "continue" => Some(503),
        "else" => Some(504),
        "for" => Some(505),
        "function" => Some(506),
        "if" => Some(507),
        "import" => Some(508),
        "let" => Some(509),
        "loop" => Some(510),
        "package" => Some(511),
        "namespace" => Some(512),
        "return" => Some(513),
        "var" => Some(514),
        "void" => Some(515),
        "while" => Some(516),
        _ => None,
    }
}

fn read_string(bytes: &[u8], index: &mut usize) -> String {
    String::from_utf8(read_length_delimited_field(bytes, index).to_vec()).expect("string field")
}

fn read_fixed32(bytes: &[u8], index: &mut usize) -> Option<u32> {
    let end = index.checked_add(4)?;
    let value = bytes.get(*index..end)?;
    *index = end;
    Some(u32::from_le_bytes(value.try_into().ok()?))
}

fn read_fixed64(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let end = index.checked_add(8)?;
    let value = bytes.get(*index..end)?;
    *index = end;
    Some(u64::from_le_bytes(value.try_into().ok()?))
}

fn read_length_delimited_field<'a>(bytes: &'a [u8], index: &mut usize) -> &'a [u8] {
    let len = usize::try_from(read_varint(bytes, index).expect("length")).expect("usize length");
    let end = index.checked_add(len).expect("field end");
    let value = bytes.get(*index..end).expect("field bytes");
    *index = end;
    value
}

fn skip_wire_field(bytes: &[u8], index: &mut usize, wire_type: u64) {
    match wire_type {
        0 => {
            read_varint(bytes, index).expect("varint field");
        }
        1 => *index += 8,
        2 => {
            read_length_delimited_field(bytes, index);
        }
        5 => *index += 4,
        _ => panic!("unsupported wire type {wire_type}"),
    }
}

fn read_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

fn write_length_delimited(field_number: u64, value: &[u8], bytes: &mut Vec<u8>) {
    write_varint((field_number << 3) | 2, bytes);
    write_varint(value.len() as u64, bytes);
    bytes.extend_from_slice(value);
}

fn write_varint(mut value: u64, bytes: &mut Vec<u8>) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn encode_zigzag32(value: i32) -> u64 {
    u64::from(((value << 1) ^ (value >> 31)) as u32)
}

fn encode_zigzag64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn decode_zigzag32(value: u64) -> i32 {
    ((value >> 1) as i32) ^ (-((value & 1) as i32))
}

fn decode_zigzag64(value: u64) -> i64 {
    ((value >> 1) as i64) ^ (-((value & 1) as i64))
}

fn run_case_through_service(
    service: &NativeConformanceService,
    case: &SimpleTestCase,
) -> ConformanceOutcome {
    let request_container = service_request_container(case);
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = case.expr.as_ref().expect("case expression").clone();
    parse_request.source_location = case.id.clone();
    parse_request.disable_macros = case
        .type_env
        .stdlib
        .as_ref()
        .is_some_and(|stdlib| stdlib.disable_macros);
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "{} parse issues: {:?}",
        case.id,
        parse_response.issues
    );

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    if case.disable_check {
        eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    } else {
        if let Some(outcome) = suite_metadata_check_outcome(case) {
            return outcome;
        }
        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        check_request.container = request_container.clone();
        check_request.type_env = type_env_decls(case);
        check_request.no_std_env = case.type_env.no_std_env;
        let check_response = service.check(check_request);
        if let Some(issues) = check_response.issues.as_ref() {
            return ConformanceOutcome::CheckError(issue_messages(issues));
        }
        let checked_expr = check_response.checked_expr.as_ref().unwrap();
        let deduced_type = checked_expr_type_key(checked_expr);
        if case.check_only {
            return ConformanceOutcome::TypeOnly { deduced_type };
        }
        eval_request.set_checked_expr(checked_expr.clone());
        if matches!(case.expected, Some(ExpectedResult::Typed(_))) {
            eval_request.container = request_container.clone();
            for (name, value) in &case.bindings {
                eval_request
                    .bindings
                    .insert(name.clone(), expr_value_from_value(value));
            }
            for (name, constant) in &case.type_env.enum_constants {
                eval_request
                    .bindings
                    .insert(name.clone(), int_expr_value(i64::from(constant.value())));
            }
            for (name, unknown) in &case.unknown_bindings {
                let mut pb_unknown = pb::eval::UnknownSet::new();
                pb_unknown.exprs = unknown.expr_ids().to_vec();
                let mut expr_value = pb::eval::ExprValue::new();
                expr_value.set_unknown(pb_unknown);
                eval_request.bindings.insert(name.clone(), expr_value);
            }
            insert_descriptor_default_bindings(&mut eval_request.bindings, case);
            let eval_response = service.eval(eval_request);
            assert!(
                eval_response.issues.as_ref().is_none(),
                "{} eval issues: {:?}",
                case.id,
                eval_response.issues
            );
            let ConformanceOutcome::Value(value) = outcome_from_expr_value(
                eval_response.result.as_ref().expect("eval result"),
                case.id.starts_with("enums/strong_"),
            ) else {
                panic!("{} typed result did not produce a value", case.id);
            };
            return ConformanceOutcome::Typed {
                value,
                deduced_type,
            };
        }
    }
    eval_request.container = request_container;
    for (name, value) in &case.bindings {
        eval_request
            .bindings
            .insert(name.clone(), expr_value_from_value(value));
    }
    for (name, constant) in &case.type_env.enum_constants {
        eval_request
            .bindings
            .insert(name.clone(), int_expr_value(i64::from(constant.value())));
    }
    for (name, unknown) in &case.unknown_bindings {
        let mut pb_unknown = pb::eval::UnknownSet::new();
        pb_unknown.exprs = unknown.expr_ids().to_vec();
        let mut expr_value = pb::eval::ExprValue::new();
        expr_value.set_unknown(pb_unknown);
        eval_request.bindings.insert(name.clone(), expr_value);
    }
    insert_descriptor_default_bindings(&mut eval_request.bindings, case);

    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "{} eval issues: {:?}",
        case.id,
        eval_response.issues
    );
    outcome_from_expr_value(
        eval_response.result.as_ref().expect("eval result"),
        case.id.starts_with("enums/strong_"),
    )
}

fn insert_descriptor_default_bindings(
    bindings: &mut HashMap<String, pb::eval::ExprValue>,
    case: &SimpleTestCase,
) {
    // CheckRequest has no descriptor-set field, so the service-shaped suite
    // harness carries explicit proto2 descriptor defaults as dotted activation
    // bindings. Ordinary field selection resolves those dotted bindings while
    // has() still checks the original message payload and reports absence.
    for (name, ty) in &case.type_env.variables {
        let cel::Type::Message(type_name) = ty else {
            continue;
        };
        let Some(fields) = case.type_env.message_fields_by_number.get(type_name) else {
            continue;
        };
        for field in fields.values() {
            let Some(value) = descriptor_default_value(field, case) else {
                continue;
            };
            bindings
                .entry(format!("{name}.{}", field.name))
                .or_insert_with(|| expr_value_from_value(&value));
        }
    }
}

fn descriptor_default_value(
    field: &cel_conformance::corpus::DescriptorField,
    case: &SimpleTestCase,
) -> Option<cel::Value> {
    let raw = field.default_value.as_deref()?;
    match field.proto_type {
        field_descriptor_proto::Type::TYPE_BOOL => raw.parse::<bool>().ok().map(cel::Value::Bool),
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SINT64
        | field_descriptor_proto::Type::TYPE_SINT32 => raw.parse::<i64>().ok().map(cel::Value::Int),
        field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32 => {
            raw.parse::<u64>().ok().map(cel::Value::Uint)
        }
        field_descriptor_proto::Type::TYPE_DOUBLE => {
            parse_descriptor_default_float(raw, false).map(cel::Value::Double)
        }
        field_descriptor_proto::Type::TYPE_FLOAT => {
            parse_descriptor_default_float(raw, true).map(cel::Value::Double)
        }
        field_descriptor_proto::Type::TYPE_STRING => {
            Some(cel::Value::String(raw.to_owned().into()))
        }
        field_descriptor_proto::Type::TYPE_BYTES => {
            Some(cel::Value::Bytes(raw.as_bytes().to_vec().into()))
        }
        field_descriptor_proto::Type::TYPE_ENUM => {
            let enum_type = field.enum_type.as_deref()?;
            // Proto2 enum defaults are stored by label in descriptors; the
            // suite importer has already registered labels under their fully
            // qualified enum type names, matching CEL's numeric enum value.
            case.type_env
                .enum_constants
                .get(&format!("{enum_type}.{raw}"))
                .map(|constant| cel::Value::Int(i64::from(constant.value())))
        }
        field_descriptor_proto::Type::TYPE_MESSAGE | field_descriptor_proto::Type::TYPE_GROUP => {
            None
        }
    }
}

fn parse_descriptor_default_float(raw: &str, narrow_to_float: bool) -> Option<f64> {
    let value = match raw {
        "inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        "nan" => f64::NAN,
        other => other.parse::<f64>().ok()?,
    };
    Some(if narrow_to_float && value.is_finite() {
        f64::from(value as f32)
    } else {
        value
    })
}

fn suite_metadata_check_outcome(case: &SimpleTestCase) -> Option<ConformanceOutcome> {
    if !case_needs_service_suite_metadata_preflight(case) {
        return None;
    }

    // CheckRequest has no env_config field for suite-only controls such as
    // stdlib subsets or feature toggles. Run the same native preflight first
    // so rejected or semantically different suite environments do not silently
    // evaluate under the default service environment.
    match NativeCelExecutor::new().execute(case) {
        Ok(outcome)
            if case.type_env.json_field_names || case_has_untranslatable_import_metadata(case) =>
        {
            Some(outcome)
        }
        Ok(ConformanceOutcome::CheckError(message)) => {
            Some(ConformanceOutcome::CheckError(message))
        }
        _ => None,
    }
}

fn case_needs_service_suite_metadata_preflight(case: &SimpleTestCase) -> bool {
    !case.type_env.unsupported.is_empty()
        || case_has_untranslatable_import_metadata(case)
        || case.type_env.cross_type_numeric_comparisons_disabled
        || case.type_env.json_field_names
        || case.type_env.no_std_env
        || case_has_suite_extension_version_preflight(case)
        || !case.type_env.validators.is_empty()
        || case.type_env.stdlib.as_ref().is_some_and(|stdlib| {
            stdlib.disabled
                || stdlib.disable_macros
                || !stdlib.include_macros.is_empty()
                || !stdlib.exclude_macros.is_empty()
                || !stdlib.include_functions.is_empty()
                || !stdlib.exclude_functions.is_empty()
        })
}

fn case_has_untranslatable_import_metadata(case: &SimpleTestCase) -> bool {
    // CheckRequest can approximate import-only simple-name resolution by using
    // a package container, but it has no field for descriptor-backed import
    // metadata. Suite cases that combine imports with message_type_extension
    // need the native runner preflight until the service has env_config input.
    !case.type_env.imports.is_empty() && !case.type_env.message_fields.is_empty()
}

fn issue_messages(issues: &pb::eval::ErrorSet) -> String {
    issues
        .errors
        .iter()
        .map(|status| status.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn service_request_container(case: &SimpleTestCase) -> String {
    if let Some(container) = &case.container {
        return container.clone();
    }

    // CheckRequest has no env_config import field. For suite corpus cases
    // whose imports all come from one protobuf package, checking with that
    // package as the request container preserves the same simple-name type
    // resolution through the upstream-shaped service request.
    let mut containers = BTreeSet::new();
    for imported_type in case.type_env.imports.values() {
        if let Some((container, _)) = imported_type.rsplit_once('.') {
            containers.insert(container.to_owned());
        }
    }
    if containers.len() == 1 {
        containers.into_iter().next().unwrap_or_default()
    } else {
        String::new()
    }
}

fn inbound_x_plus_two_parsed_expr() -> pb::syntax::ParsedExpr {
    let mut left = pb::syntax::Expr::new();
    left.id = 7001;
    let mut ident = pb::syntax::expr::Ident::new();
    ident.name = "x".to_owned();
    left.set_ident_expr(ident);

    let mut right = pb::syntax::Expr::new();
    right.id = 7002;
    let mut constant = pb::syntax::Constant::new();
    constant.set_int64_value(2);
    right.set_const_expr(constant);

    let mut call = pb::syntax::expr::Call::new();
    call.function = "_+_".to_owned();
    call.args = vec![left, right];

    let mut root = pb::syntax::Expr::new();
    root.id = 7000;
    root.set_call_expr(call);

    let mut source_info = pb::syntax::SourceInfo::new();
    source_info.location = "inbound/parsed_expr".to_owned();
    source_info.positions.insert(7000, 0);
    source_info.positions.insert(7001, 0);
    source_info.positions.insert(7002, 4);

    let mut parsed_expr = pb::syntax::ParsedExpr::new();
    parsed_expr.expr = protobuf::MessageField::some(root);
    parsed_expr.source_info = protobuf::MessageField::some(source_info);
    parsed_expr
}

fn inbound_exists_comprehension_parsed_expr() -> pb::syntax::ParsedExpr {
    let mut comprehension = pb::syntax::expr::Comprehension::new();
    comprehension.iter_var = "x".to_owned();
    comprehension.iter_range = protobuf::MessageField::some(pb_list_expr(
        7101,
        vec![pb_int_expr(7102, 1), pb_int_expr(7103, 2)],
    ));
    comprehension.accu_var = "__result__".to_owned();
    comprehension.accu_init = protobuf::MessageField::some(pb_bool_expr(7104, false));
    comprehension.loop_condition = protobuf::MessageField::some(pb_call_expr(
        7105,
        "!_",
        vec![pb_ident_expr(7106, "__result__")],
    ));
    comprehension.loop_step = protobuf::MessageField::some(pb_call_expr(
        7107,
        "_||_",
        vec![
            pb_ident_expr(7108, "__result__"),
            pb_call_expr(
                7109,
                "_>_",
                vec![pb_ident_expr(7110, "x"), pb_int_expr(7111, 1)],
            ),
        ],
    ));
    comprehension.result = protobuf::MessageField::some(pb_ident_expr(7112, "__result__"));

    let mut root = pb::syntax::Expr::new();
    root.id = 7100;
    root.set_comprehension_expr(comprehension);

    let mut source_info = pb::syntax::SourceInfo::new();
    source_info.location = "inbound/comprehension_exists".to_owned();
    source_info.positions.insert(7100, 0);

    let mut parsed_expr = pb::syntax::ParsedExpr::new();
    parsed_expr.expr = protobuf::MessageField::some(root);
    parsed_expr.source_info = protobuf::MessageField::some(source_info);
    parsed_expr
}

fn pb_ident_expr(id: i64, name: &str) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = id;
    let mut ident = pb::syntax::expr::Ident::new();
    ident.name = name.to_owned();
    expr.set_ident_expr(ident);
    expr
}

fn pb_int_expr(id: i64, value: i64) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = id;
    let mut constant = pb::syntax::Constant::new();
    constant.set_int64_value(value);
    expr.set_const_expr(constant);
    expr
}

fn pb_bool_expr(id: i64, value: bool) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = id;
    let mut constant = pb::syntax::Constant::new();
    constant.set_bool_value(value);
    expr.set_const_expr(constant);
    expr
}

fn pb_list_expr(id: i64, elements: Vec<pb::syntax::Expr>) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = id;
    let mut list = pb::syntax::expr::CreateList::new();
    list.elements = elements;
    expr.set_list_expr(list);
    expr
}

fn pb_call_expr(id: i64, function: &str, args: Vec<pb::syntax::Expr>) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = id;
    let mut call = pb::syntax::expr::Call::new();
    call.function = function.to_owned();
    call.args = args;
    expr.set_call_expr(call);
    expr
}

fn call_expr_id_by_function(expr: &pb::syntax::Expr, function: &str) -> Option<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::CallExpr(call) => {
            if call.function == function {
                return Some(expr.id);
            }
            call.target
                .as_ref()
                .and_then(|target| call_expr_id_by_function(target, function))
                .or_else(|| {
                    call.args
                        .iter()
                        .find_map(|arg| call_expr_id_by_function(arg, function))
                })
        }
        Expr_kind::SelectExpr(select) => select
            .operand
            .as_ref()
            .and_then(|operand| call_expr_id_by_function(operand, function)),
        Expr_kind::ListExpr(list) => list
            .elements
            .iter()
            .find_map(|element| call_expr_id_by_function(element, function)),
        Expr_kind::StructExpr(value) => value.entries.iter().find_map(|entry| {
            let key_match = match entry.key_kind.as_ref() {
                Some(Key_kind::MapKey(key)) => call_expr_id_by_function(key, function),
                Some(Key_kind::FieldKey(_)) | None | Some(_) => None,
            };
            key_match.or_else(|| {
                entry
                    .value
                    .as_ref()
                    .and_then(|value| call_expr_id_by_function(value, function))
            })
        }),
        Expr_kind::ComprehensionExpr(comprehension) => [
            comprehension.iter_range.as_ref(),
            comprehension.accu_init.as_ref(),
            comprehension.loop_condition.as_ref(),
            comprehension.loop_step.as_ref(),
            comprehension.result.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find_map(|expr| call_expr_id_by_function(expr, function)),
        Expr_kind::ConstExpr(_) | Expr_kind::IdentExpr(_) | _ => None,
    }
}

fn select_expr_id_by_path(expr: &pb::syntax::Expr, path: &str) -> Option<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::SelectExpr(select) => {
            if expr_select_path(expr).as_deref() == Some(path) {
                return Some(expr.id);
            }
            select
                .operand
                .as_ref()
                .and_then(|operand| select_expr_id_by_path(operand, path))
        }
        Expr_kind::CallExpr(call) => call
            .target
            .as_ref()
            .and_then(|target| select_expr_id_by_path(target, path))
            .or_else(|| {
                call.args
                    .iter()
                    .find_map(|arg| select_expr_id_by_path(arg, path))
            }),
        Expr_kind::ListExpr(list) => list
            .elements
            .iter()
            .find_map(|element| select_expr_id_by_path(element, path)),
        Expr_kind::StructExpr(value) => value.entries.iter().find_map(|entry| {
            let key_match = match entry.key_kind.as_ref() {
                Some(Key_kind::MapKey(key)) => select_expr_id_by_path(key, path),
                Some(Key_kind::FieldKey(_)) | None | Some(_) => None,
            };
            key_match.or_else(|| {
                entry
                    .value
                    .as_ref()
                    .and_then(|value| select_expr_id_by_path(value, path))
            })
        }),
        Expr_kind::ConstExpr(_) | Expr_kind::IdentExpr(_) | Expr_kind::ComprehensionExpr(_) | _ => {
            None
        }
    }
}

fn ident_expr_id_by_name(expr: &pb::syntax::Expr, name: &str) -> Option<i64> {
    ident_expr_ids_by_name(expr, name).into_iter().next()
}

fn ident_expr_ids_by_name(expr: &pb::syntax::Expr, name: &str) -> Vec<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    let Some(kind) = expr.expr_kind.as_ref() else {
        return Vec::new();
    };
    match kind {
        Expr_kind::IdentExpr(ident) => {
            if ident.name == name {
                vec![expr.id]
            } else {
                Vec::new()
            }
        }
        Expr_kind::SelectExpr(select) => select
            .operand
            .as_ref()
            .map_or_else(Vec::new, |operand| ident_expr_ids_by_name(operand, name)),
        Expr_kind::CallExpr(call) => {
            let mut ids = call
                .target
                .as_ref()
                .map_or_else(Vec::new, |target| ident_expr_ids_by_name(target, name));
            ids.extend(
                call.args
                    .iter()
                    .flat_map(|arg| ident_expr_ids_by_name(arg, name)),
            );
            ids
        }
        Expr_kind::ListExpr(list) => list
            .elements
            .iter()
            .flat_map(|element| ident_expr_ids_by_name(element, name))
            .collect(),
        Expr_kind::StructExpr(value) => value
            .entries
            .iter()
            .flat_map(|entry| {
                let mut ids = match entry.key_kind.as_ref() {
                    Some(Key_kind::MapKey(key)) => ident_expr_ids_by_name(key, name),
                    Some(Key_kind::FieldKey(_)) | None | Some(_) => Vec::new(),
                };
                if let Some(value) = entry.value.as_ref() {
                    ids.extend(ident_expr_ids_by_name(value, name));
                }
                ids
            })
            .collect(),
        Expr_kind::ComprehensionExpr(comprehension) => [
            comprehension.iter_range.as_ref(),
            comprehension.accu_init.as_ref(),
            comprehension.loop_condition.as_ref(),
            comprehension.loop_step.as_ref(),
            comprehension.result.as_ref(),
        ]
        .into_iter()
        .flatten()
        .flat_map(|expr| ident_expr_ids_by_name(expr, name))
        .collect(),
        Expr_kind::ConstExpr(_) | _ => Vec::new(),
    }
}

fn expr_select_path(expr: &pb::syntax::Expr) -> Option<String> {
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::IdentExpr(ident) => Some(ident.name.trim_start_matches('.').to_owned()),
        Expr_kind::SelectExpr(select) => {
            let mut path = expr_select_path(select.operand.as_ref()?)?;
            path.push('.');
            path.push_str(&select.field);
            Some(path)
        }
        _ => None,
    }
}

fn message_expr_id(expr: &pb::syntax::Expr, message_name: &str) -> Option<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::StructExpr(value) => {
            if value.message_name == message_name {
                return Some(expr.id);
            }
            value.entries.iter().find_map(|entry| {
                let key_match = match entry.key_kind.as_ref() {
                    Some(Key_kind::MapKey(key)) => message_expr_id(key, message_name),
                    Some(Key_kind::FieldKey(_)) | None | Some(_) => None,
                };
                key_match.or_else(|| {
                    entry
                        .value
                        .as_ref()
                        .and_then(|value| message_expr_id(value, message_name))
                })
            })
        }
        Expr_kind::SelectExpr(select) => select
            .operand
            .as_ref()
            .and_then(|operand| message_expr_id(operand, message_name)),
        Expr_kind::CallExpr(call) => call
            .target
            .as_ref()
            .and_then(|target| message_expr_id(target, message_name))
            .or_else(|| {
                call.args
                    .iter()
                    .find_map(|arg| message_expr_id(arg, message_name))
            }),
        Expr_kind::ListExpr(list) => list
            .elements
            .iter()
            .find_map(|element| message_expr_id(element, message_name)),
        Expr_kind::ConstExpr(_) | Expr_kind::IdentExpr(_) | Expr_kind::ComprehensionExpr(_) | _ => {
            None
        }
    }
}

fn list_expr_ids(expr: &pb::syntax::Expr) -> Vec<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    let Some(kind) = expr.expr_kind.as_ref() else {
        return Vec::new();
    };
    match kind {
        Expr_kind::ListExpr(list) => {
            let mut ids = vec![expr.id];
            ids.extend(list.elements.iter().flat_map(list_expr_ids));
            ids
        }
        Expr_kind::SelectExpr(select) => {
            select.operand.as_ref().map_or_else(Vec::new, list_expr_ids)
        }
        Expr_kind::CallExpr(call) => {
            let mut ids = call.target.as_ref().map_or_else(Vec::new, list_expr_ids);
            ids.extend(call.args.iter().flat_map(list_expr_ids));
            ids
        }
        Expr_kind::StructExpr(value) => value
            .entries
            .iter()
            .flat_map(|entry| {
                let mut ids = match entry.key_kind.as_ref() {
                    Some(Key_kind::MapKey(key)) => list_expr_ids(key),
                    Some(Key_kind::FieldKey(_)) | None | Some(_) => Vec::new(),
                };
                if let Some(value) = entry.value.as_ref() {
                    ids.extend(list_expr_ids(value));
                }
                ids
            })
            .collect(),
        Expr_kind::ComprehensionExpr(comprehension) => [
            comprehension.iter_range.as_ref(),
            comprehension.accu_init.as_ref(),
            comprehension.loop_condition.as_ref(),
            comprehension.loop_step.as_ref(),
            comprehension.result.as_ref(),
        ]
        .into_iter()
        .flatten()
        .flat_map(list_expr_ids)
        .collect(),
        Expr_kind::ConstExpr(_) | Expr_kind::IdentExpr(_) | _ => Vec::new(),
    }
}

fn map_expr_ids(expr: &pb::syntax::Expr) -> Vec<i64> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    let Some(kind) = expr.expr_kind.as_ref() else {
        return Vec::new();
    };
    match kind {
        Expr_kind::StructExpr(value) => {
            let mut ids = if value.message_name.is_empty() {
                vec![expr.id]
            } else {
                Vec::new()
            };
            ids.extend(value.entries.iter().flat_map(|entry| {
                let mut nested = match entry.key_kind.as_ref() {
                    Some(Key_kind::MapKey(key)) => map_expr_ids(key),
                    Some(Key_kind::FieldKey(_)) | None | Some(_) => Vec::new(),
                };
                if let Some(value) = entry.value.as_ref() {
                    nested.extend(map_expr_ids(value));
                }
                nested
            }));
            ids
        }
        Expr_kind::SelectExpr(select) => {
            select.operand.as_ref().map_or_else(Vec::new, map_expr_ids)
        }
        Expr_kind::CallExpr(call) => {
            let mut ids = call.target.as_ref().map_or_else(Vec::new, map_expr_ids);
            ids.extend(call.args.iter().flat_map(map_expr_ids));
            ids
        }
        Expr_kind::ListExpr(list) => list.elements.iter().flat_map(map_expr_ids).collect(),
        Expr_kind::ComprehensionExpr(comprehension) => [
            comprehension.iter_range.as_ref(),
            comprehension.accu_init.as_ref(),
            comprehension.loop_condition.as_ref(),
            comprehension.loop_step.as_ref(),
            comprehension.result.as_ref(),
        ]
        .into_iter()
        .flatten()
        .flat_map(map_expr_ids)
        .collect(),
        Expr_kind::ConstExpr(_) | Expr_kind::IdentExpr(_) | _ => Vec::new(),
    }
}

#[test]
fn conformance_service_evaluates_parse_response_with_bindings() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "x + 2".to_owned();
    parse_request.source_location = "service_bindings".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    eval_request
        .bindings
        .insert("x".to_owned(), int_expr_value(3));
    let eval_response = service.eval(eval_request);

    assert!(eval_response.issues.as_ref().is_none());
    let result = eval_response.result.as_ref().expect("eval result");
    assert!(result.has_value());
    assert_eq!(result.value().int64_value(), 5);
}

#[test]
fn conformance_service_preserves_parse_source_metadata() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 +\n2".to_owned();
    parse_request.syntax_version = "cel1".to_owned();
    parse_request.source_location = "metadata.cel".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(parse_response.issues.as_ref().is_none());
    let source_info = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .source_info
        .as_ref()
        .expect("source info");
    assert_eq!(source_info.syntax_version, "cel1");
    assert_eq!(source_info.location, "metadata.cel");
    assert_eq!(source_info.line_offsets, vec![3]);
}

#[test]
fn conformance_service_parse_returns_canonical_core_ast() {
    use pb::syntax::constant::Constant_kind;
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "x + [1, 2][0]".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(parse_response.issues.as_ref().is_none());
    let parsed_expr = parse_response.parsed_expr.as_ref().expect("parsed expr");
    let root = parsed_expr.expr.as_ref().expect("root expr");
    let Expr_kind::CallExpr(add) = root.expr_kind.as_ref().expect("root kind") else {
        panic!("expected root call, got {:?}", root.expr_kind);
    };
    assert_eq!(add.function, "_+_");
    assert_eq!(add.args.len(), 2);

    let Expr_kind::IdentExpr(ident) = add.args[0].expr_kind.as_ref().expect("left kind") else {
        panic!("expected left ident, got {:?}", add.args[0].expr_kind);
    };
    assert_eq!(ident.name, "x");

    let Expr_kind::CallExpr(index) = add.args[1].expr_kind.as_ref().expect("right kind") else {
        panic!("expected right index call, got {:?}", add.args[1].expr_kind);
    };
    assert_eq!(index.function, "_[_]");
    assert_eq!(index.args.len(), 2);
    let Expr_kind::ListExpr(list) = index.args[0].expr_kind.as_ref().expect("list kind") else {
        panic!(
            "expected index target list, got {:?}",
            index.args[0].expr_kind
        );
    };
    assert_eq!(list.elements.len(), 2);
    let Expr_kind::ConstExpr(first) = list.elements[0]
        .expr_kind
        .as_ref()
        .expect("first list element kind")
    else {
        panic!(
            "expected first list element const, got {:?}",
            list.elements[0].expr_kind
        );
    };
    assert!(matches!(
        first.constant_kind,
        Some(Constant_kind::Int64Value(1))
    ));
    let Expr_kind::ConstExpr(index_value) = index.args[1].expr_kind.as_ref().expect("index kind")
    else {
        panic!("expected index const, got {:?}", index.args[1].expr_kind);
    };
    assert!(matches!(
        index_value.constant_kind,
        Some(Constant_kind::Int64Value(0))
    ));

    let source_info = parsed_expr.source_info.as_ref().expect("source info");
    for id in [
        root.id,
        add.args[0].id,
        add.args[1].id,
        index.args[0].id,
        index.args[1].id,
        list.elements[0].id,
        list.elements[1].id,
    ] {
        assert!(
            source_info.positions.contains_key(&id),
            "missing source position for expr id {id}"
        );
    }
}

#[test]
fn conformance_service_parse_marks_optional_aggregate_entries() {
    use pb::syntax::constant::Constant_kind;
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[?optional.of(1), 2] == {?\"k\": optional.of(3)}.k".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(parse_response.issues.as_ref().is_none());
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::CallExpr(equals) = root.expr_kind.as_ref().expect("root kind") else {
        panic!("expected equality call, got {:?}", root.expr_kind);
    };
    assert_eq!(equals.function, "_==_");

    let Expr_kind::ListExpr(list) = equals.args[0].expr_kind.as_ref().expect("list kind") else {
        panic!("expected optional list, got {:?}", equals.args[0].expr_kind);
    };
    assert_eq!(list.optional_indices, vec![0]);

    let Expr_kind::SelectExpr(select) = equals.args[1].expr_kind.as_ref().expect("select kind")
    else {
        panic!("expected select, got {:?}", equals.args[1].expr_kind);
    };
    assert_eq!(select.field, "k");
    let Expr_kind::StructExpr(map) = select
        .operand
        .as_ref()
        .expect("select operand")
        .expr_kind
        .as_ref()
        .expect("map kind")
    else {
        panic!(
            "expected map operand, got {:?}",
            select.operand.as_ref().expect("select operand").expr_kind
        );
    };
    assert_eq!(map.entries.len(), 1);
    assert!(map.entries[0].optional_entry);
    let Some(Key_kind::MapKey(key)) = map.entries[0].key_kind.as_ref() else {
        panic!("expected map key, got {:?}", map.entries[0].key_kind);
    };
    let Expr_kind::ConstExpr(key_const) = key.expr_kind.as_ref().expect("key kind") else {
        panic!("expected constant key, got {:?}", key.expr_kind);
    };
    assert!(matches!(
        key_const.constant_kind.as_ref(),
        Some(Constant_kind::StringValue(value)) if value == "k"
    ));
}

#[test]
fn conformance_service_parse_expands_has_macro_to_presence_select() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "has(msg.single_int64)".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(parse_response.issues.as_ref().is_none());
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::SelectExpr(select) = root.expr_kind.as_ref().expect("root kind") else {
        panic!(
            "expected has() to expand to select, got {:?}",
            root.expr_kind
        );
    };
    assert!(select.test_only);
    assert_eq!(select.field, "single_int64");
    let Expr_kind::IdentExpr(operand) = select
        .operand
        .as_ref()
        .expect("select operand")
        .expr_kind
        .as_ref()
        .expect("operand kind")
    else {
        panic!(
            "expected select operand ident, got {:?}",
            select.operand.as_ref().expect("select operand").expr_kind
        );
    };
    assert_eq!(operand.name, "msg");

    let source_info = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .source_info
        .as_ref()
        .expect("source info");
    let macro_call = source_info
        .macro_calls
        .get(&root.id)
        .expect("has() macro call metadata");
    let Expr_kind::CallExpr(call) = macro_call.expr_kind.as_ref().expect("macro call kind") else {
        panic!("expected has() macro call metadata, got {macro_call:?}");
    };
    assert_eq!(call.function, "has");
    assert!(call.target.as_ref().is_none());
    assert_eq!(call.args.len(), 1);
    let Expr_kind::SelectExpr(macro_select) = call.args[0].expr_kind.as_ref().expect("arg kind")
    else {
        panic!(
            "expected has() macro argument select, got {:?}",
            call.args[0]
        );
    };
    assert!(!macro_select.test_only);
    assert_eq!(macro_select.field, "single_int64");
}

#[test]
fn conformance_service_source_info_macro_calls_use_replacement_expr_ids() {
    for source in [
        "[1, 2].exists(x, x > 1)",
        "[1, 2].all(x, x > 0)",
        "[1, 2].existsOne(x, x > 1)",
        "[1, 2].exists_one(x, x > 1)",
        "[1, 2].filter(x, x > 1)",
        "[1, 2].map(x, x + 1)",
        "[1, 2].transformList(i, v, v + i)",
        "{'foo': 'bar'}.transformMap(k, v, k + v)",
    ] {
        assert_macro_call_ids_match_replacement(source, Vec::new());
    }

    assert_macro_call_ids_match_replacement(
        "has(msg.single_int64)",
        vec![ident_decl(
            "msg",
            &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
        )],
    );

    for source in [
        "proto.hasExt(msg, cel.expr.conformance.proto2.int32_ext)",
        "proto.getExt(msg, cel.expr.conformance.proto2.int32_ext)",
    ] {
        assert_parse_macro_call_id_matches_replacement(source);
    }
}

#[test]
fn conformance_service_checked_expr_types_has_presence_select_as_bool() {
    use pb::syntax::expr::Expr_kind;

    let checked_expr = checked_expr_with_type_env(
        "has(msg.single_int64)",
        vec![ident_decl(
            "msg",
            &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
        )],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");
    let Expr_kind::SelectExpr(select) = root.expr_kind.as_ref().expect("root kind") else {
        panic!(
            "expected has() to check through a test-only select, got {:?}",
            root.expr_kind
        );
    };

    assert!(select.test_only);
    assert_eq!(checked_expr_type_key_for_id(&checked_expr, root.id), "bool");
    assert_eq!(
        checked_expr_type_key_for_id(
            &checked_expr,
            select.operand.as_ref().expect("select operand").id,
        ),
        format!("message<{PROTO3_TEST_ALL_TYPES}>")
    );
    assert!(
        !checked_expr.reference_map.contains_key(&root.id),
        "test-only select should not resolve as a global reference"
    );
}

#[test]
fn conformance_service_parse_disable_macros_keeps_has_as_call() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "has(msg.single_int64)".to_owned();
    parse_request.disable_macros = true;
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::CallExpr(call) = root.expr_kind.as_ref().expect("root kind") else {
        panic!(
            "expected disable_macros has() to remain a call, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(call.function, "has");
    assert!(call.target.as_ref().is_none());
    assert_eq!(call.args.len(), 1);
    let Expr_kind::SelectExpr(select) = call.args[0].expr_kind.as_ref().expect("arg kind") else {
        panic!("expected has() argument select, got {:?}", call.args[0]);
    };
    assert!(!select.test_only);
    assert_eq!(select.field, "single_int64");
    assert!(
        parse_response
            .parsed_expr
            .as_ref()
            .expect("parsed expr")
            .source_info
            .as_ref()
            .expect("source info")
            .macro_calls
            .is_empty(),
        "disable_macros parse should not report macro replacements"
    );
}

#[test]
fn conformance_service_parse_expands_proto_extension_macros_to_selects() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let cases = [
        (
            "proto.hasExt(msg, cel.expr.conformance.proto2.int32_ext)",
            "hasExt",
            true,
        ),
        (
            "proto.getExt(msg, cel.expr.conformance.proto2.int32_ext)",
            "getExt",
            false,
        ),
    ];

    for (source, macro_name, test_only) in cases {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);

        assert!(
            parse_response.issues.as_ref().is_none(),
            "parse issues for {source}: {:?}",
            parse_response.issues
        );
        let parsed_expr = parse_response.parsed_expr.as_ref().expect("parsed expr");
        let root = parsed_expr.expr.as_ref().expect("root expr");
        let Expr_kind::SelectExpr(select) = root.expr_kind.as_ref().expect("root kind") else {
            panic!(
                "expected {source} to expand to select, got {:?}",
                root.expr_kind
            );
        };
        assert_eq!(select.test_only, test_only, "{source}");
        assert_eq!(
            select.field, "cel.expr.conformance.proto2.int32_ext",
            "{source}"
        );
        let Expr_kind::IdentExpr(operand) = select
            .operand
            .as_ref()
            .expect("select operand")
            .expr_kind
            .as_ref()
            .expect("operand kind")
        else {
            panic!(
                "expected proto extension select operand ident, got {:?}",
                select.operand.as_ref().expect("select operand").expr_kind
            );
        };
        assert_eq!(operand.name, "msg");

        let source_info = parsed_expr.source_info.as_ref().expect("source info");
        let macro_call = source_info
            .macro_calls
            .get(&root.id)
            .expect("proto extension macro call metadata");
        let Expr_kind::CallExpr(call) = macro_call.expr_kind.as_ref().expect("macro call kind")
        else {
            panic!("expected proto extension macro call metadata, got {macro_call:?}");
        };
        assert_eq!(call.function, macro_name);
        let target = call.target.as_ref().expect("macro target");
        let Expr_kind::IdentExpr(target_ident) = target.expr_kind.as_ref().expect("target kind")
        else {
            panic!(
                "expected proto namespace target, got {:?}",
                target.expr_kind
            );
        };
        assert_eq!(target_ident.name, "proto");
        assert_eq!(call.args.len(), 2);
    }
}

#[test]
fn conformance_service_parse_disable_macros_keeps_proto_extension_call() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source =
        "proto.hasExt(msg, cel.expr.conformance.proto2.int32_ext)".to_owned();
    parse_request.disable_macros = true;
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let parsed_expr = parse_response.parsed_expr.as_ref().expect("parsed expr");
    let root = parsed_expr.expr.as_ref().expect("root expr");
    let Expr_kind::CallExpr(call) = root.expr_kind.as_ref().expect("root kind") else {
        panic!(
            "expected disable_macros proto.hasExt to remain a call, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(call.function, "hasExt");
    assert_eq!(call.args.len(), 2);
    let target = call.target.as_ref().expect("call target");
    let Expr_kind::IdentExpr(target_ident) = target.expr_kind.as_ref().expect("target kind") else {
        panic!(
            "expected proto namespace target, got {:?}",
            target.expr_kind
        );
    };
    assert_eq!(target_ident.name, "proto");
    assert!(
        parsed_expr
            .source_info
            .as_ref()
            .expect("source info")
            .macro_calls
            .is_empty(),
        "disable_macros parse should not report proto macro replacements"
    );
}

#[test]
fn conformance_service_parse_expands_exists_macro_to_comprehension() {
    use pb::syntax::constant::Constant_kind;
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[1, 2].exists(x, x > 1)".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::ComprehensionExpr(comprehension) = root.expr_kind.as_ref().expect("root kind")
    else {
        panic!(
            "expected exists() to expand to comprehension, got {:?}",
            root.expr_kind
        );
    };
    let source_info = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .source_info
        .as_ref()
        .expect("source info");
    let macro_call = source_info
        .macro_calls
        .get(&root.id)
        .expect("exists() macro call metadata");
    let Expr_kind::CallExpr(call) = macro_call.expr_kind.as_ref().expect("macro call kind") else {
        panic!("expected exists() macro call metadata, got {macro_call:?}");
    };
    assert_eq!(call.function, "exists");
    assert!(call.target.as_ref().is_some());
    assert_eq!(call.args.len(), 2);
    let Expr_kind::IdentExpr(iter_var) = call.args[0].expr_kind.as_ref().expect("var kind") else {
        panic!(
            "expected exists() iterator variable, got {:?}",
            call.args[0]
        );
    };
    assert_eq!(iter_var.name, "x");

    assert_eq!(comprehension.iter_var, "x");
    assert_eq!(comprehension.iter_var2, "");
    assert_eq!(comprehension.accu_var, "__result__");

    let Expr_kind::ListExpr(range) = comprehension
        .iter_range
        .as_ref()
        .expect("iter range")
        .expr_kind
        .as_ref()
        .expect("iter range kind")
    else {
        panic!(
            "expected list iter range, got {:?}",
            comprehension
                .iter_range
                .as_ref()
                .expect("iter range")
                .expr_kind
        );
    };
    assert_eq!(range.elements.len(), 2);

    let Expr_kind::ConstExpr(accu_init) = comprehension
        .accu_init
        .as_ref()
        .expect("accu init")
        .expr_kind
        .as_ref()
        .expect("accu init kind")
    else {
        panic!(
            "expected bool accumulator init, got {:?}",
            comprehension
                .accu_init
                .as_ref()
                .expect("accu init")
                .expr_kind
        );
    };
    assert!(matches!(
        accu_init.constant_kind,
        Some(Constant_kind::BoolValue(false))
    ));

    let Expr_kind::CallExpr(loop_condition) = comprehension
        .loop_condition
        .as_ref()
        .expect("loop condition")
        .expr_kind
        .as_ref()
        .expect("loop condition kind")
    else {
        panic!(
            "expected negated accumulator condition, got {:?}",
            comprehension
                .loop_condition
                .as_ref()
                .expect("loop condition")
                .expr_kind
        );
    };
    assert_eq!(loop_condition.function, "!_");

    let Expr_kind::CallExpr(loop_step) = comprehension
        .loop_step
        .as_ref()
        .expect("loop step")
        .expr_kind
        .as_ref()
        .expect("loop step kind")
    else {
        panic!(
            "expected or loop step, got {:?}",
            comprehension
                .loop_step
                .as_ref()
                .expect("loop step")
                .expr_kind
        );
    };
    assert_eq!(loop_step.function, "_||_");
    assert_eq!(loop_step.args.len(), 2);
    let Expr_kind::CallExpr(predicate) = loop_step.args[1].expr_kind.as_ref().expect("predicate")
    else {
        panic!(
            "expected predicate call, got {:?}",
            loop_step.args[1].expr_kind
        );
    };
    assert_eq!(predicate.function, "_>_");

    let Expr_kind::IdentExpr(result) = comprehension
        .result
        .as_ref()
        .expect("result")
        .expr_kind
        .as_ref()
        .expect("result kind")
    else {
        panic!(
            "expected accumulator result, got {:?}",
            comprehension.result.as_ref().expect("result").expr_kind
        );
    };
    assert_eq!(result.name, "__result__");
}

#[test]
fn conformance_service_parse_expands_all_macro_to_comprehension() {
    use pb::syntax::constant::Constant_kind;
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[1, 2].all(x, x > 0)".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::ComprehensionExpr(comprehension) = root.expr_kind.as_ref().expect("root kind")
    else {
        panic!(
            "expected all() to expand to comprehension, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(comprehension.iter_var, "x");
    assert_eq!(comprehension.accu_var, "__result__");

    let Expr_kind::ConstExpr(accu_init) = comprehension
        .accu_init
        .as_ref()
        .expect("accu init")
        .expr_kind
        .as_ref()
        .expect("accu init kind")
    else {
        panic!(
            "expected bool accumulator init, got {:?}",
            comprehension
                .accu_init
                .as_ref()
                .expect("accu init")
                .expr_kind
        );
    };
    assert!(matches!(
        accu_init.constant_kind,
        Some(Constant_kind::BoolValue(true))
    ));

    let Expr_kind::IdentExpr(loop_condition) = comprehension
        .loop_condition
        .as_ref()
        .expect("loop condition")
        .expr_kind
        .as_ref()
        .expect("loop condition kind")
    else {
        panic!(
            "expected accumulator loop condition, got {:?}",
            comprehension
                .loop_condition
                .as_ref()
                .expect("loop condition")
                .expr_kind
        );
    };
    assert_eq!(loop_condition.name, "__result__");

    let Expr_kind::CallExpr(loop_step) = comprehension
        .loop_step
        .as_ref()
        .expect("loop step")
        .expr_kind
        .as_ref()
        .expect("loop step kind")
    else {
        panic!(
            "expected and loop step, got {:?}",
            comprehension
                .loop_step
                .as_ref()
                .expect("loop step")
                .expr_kind
        );
    };
    assert_eq!(loop_step.function, "_&&_");
}

#[test]
fn conformance_service_parse_expands_exists_one_macro_to_comprehension() {
    use pb::syntax::constant::Constant_kind;
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[1, 2].existsOne(x, x > 1)".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::ComprehensionExpr(comprehension) = root.expr_kind.as_ref().expect("root kind")
    else {
        panic!(
            "expected existsOne() to expand to comprehension, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(comprehension.iter_var, "x");
    assert_eq!(comprehension.accu_var, "__result__");

    let Expr_kind::ConstExpr(accu_init) = comprehension
        .accu_init
        .as_ref()
        .expect("accu init")
        .expr_kind
        .as_ref()
        .expect("accu init kind")
    else {
        panic!(
            "expected int accumulator init, got {:?}",
            comprehension
                .accu_init
                .as_ref()
                .expect("accu init")
                .expr_kind
        );
    };
    assert!(matches!(
        accu_init.constant_kind,
        Some(Constant_kind::Int64Value(0))
    ));

    let Expr_kind::ConstExpr(loop_condition) = comprehension
        .loop_condition
        .as_ref()
        .expect("loop condition")
        .expr_kind
        .as_ref()
        .expect("loop condition kind")
    else {
        panic!(
            "expected true loop condition, got {:?}",
            comprehension
                .loop_condition
                .as_ref()
                .expect("loop condition")
                .expr_kind
        );
    };
    assert!(matches!(
        loop_condition.constant_kind,
        Some(Constant_kind::BoolValue(true))
    ));

    let Expr_kind::CallExpr(loop_step) = comprehension
        .loop_step
        .as_ref()
        .expect("loop step")
        .expr_kind
        .as_ref()
        .expect("loop step kind")
    else {
        panic!(
            "expected conditional loop step, got {:?}",
            comprehension
                .loop_step
                .as_ref()
                .expect("loop step")
                .expr_kind
        );
    };
    assert_eq!(loop_step.function, "_?_:_");

    let Expr_kind::CallExpr(result) = comprehension
        .result
        .as_ref()
        .expect("result")
        .expr_kind
        .as_ref()
        .expect("result kind")
    else {
        panic!(
            "expected count comparison result, got {:?}",
            comprehension.result.as_ref().expect("result").expr_kind
        );
    };
    assert_eq!(result.function, "_==_");
}

#[test]
fn conformance_service_parse_expands_filter_and_map_macros_to_comprehensions() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    for (source, expected_step_function) in [
        ("[1, 2].filter(x, x > 1)", "_?_:_"),
        ("[1, 2].map(x, x + 1)", "_+_"),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);

        assert!(
            parse_response.issues.as_ref().is_none(),
            "{source} parse issues: {:?}",
            parse_response.issues
        );
        let root = parse_response
            .parsed_expr
            .as_ref()
            .expect("parsed expr")
            .expr
            .as_ref()
            .expect("root expr");
        let Expr_kind::ComprehensionExpr(comprehension) =
            root.expr_kind.as_ref().expect("root kind")
        else {
            panic!(
                "expected {source} to expand to comprehension, got {:?}",
                root.expr_kind
            );
        };
        assert_eq!(comprehension.iter_var, "x");
        assert_eq!(comprehension.accu_var, "__result__");

        let Expr_kind::ListExpr(accu_init) = comprehension
            .accu_init
            .as_ref()
            .expect("accu init")
            .expr_kind
            .as_ref()
            .expect("accu init kind")
        else {
            panic!(
                "expected list accumulator init for {source}, got {:?}",
                comprehension
                    .accu_init
                    .as_ref()
                    .expect("accu init")
                    .expr_kind
            );
        };
        assert!(accu_init.elements.is_empty());

        let Expr_kind::CallExpr(loop_step) = comprehension
            .loop_step
            .as_ref()
            .expect("loop step")
            .expr_kind
            .as_ref()
            .expect("loop step kind")
        else {
            panic!(
                "expected call loop step for {source}, got {:?}",
                comprehension
                    .loop_step
                    .as_ref()
                    .expect("loop step")
                    .expr_kind
            );
        };
        assert_eq!(loop_step.function, expected_step_function, "{source}");
    }
}

#[test]
fn conformance_service_parse_expands_transform_list_macro_to_comprehension() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[1, 2].transformList(i, v, v + i)".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::ComprehensionExpr(comprehension) = root.expr_kind.as_ref().expect("root kind")
    else {
        panic!(
            "expected transformList() to expand to comprehension, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(comprehension.iter_var, "i");
    assert_eq!(comprehension.iter_var2, "v");

    let Expr_kind::ListExpr(accu_init) = comprehension
        .accu_init
        .as_ref()
        .expect("accu init")
        .expr_kind
        .as_ref()
        .expect("accu init kind")
    else {
        panic!(
            "expected list accumulator init, got {:?}",
            comprehension
                .accu_init
                .as_ref()
                .expect("accu init")
                .expr_kind
        );
    };
    assert!(accu_init.elements.is_empty());

    let Expr_kind::CallExpr(loop_step) = comprehension
        .loop_step
        .as_ref()
        .expect("loop step")
        .expr_kind
        .as_ref()
        .expect("loop step kind")
    else {
        panic!(
            "expected append loop step, got {:?}",
            comprehension
                .loop_step
                .as_ref()
                .expect("loop step")
                .expr_kind
        );
    };
    assert_eq!(loop_step.function, "_+_");
}

#[test]
fn conformance_service_parse_expands_transform_map_macro_to_comprehension() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    for (source, expected_step_function) in [
        ("{'foo': 'bar'}.transformMap(k, v, k + v)", "cel.@mapInsert"),
        (
            "{'foo': 'bar'}.transformMap(k, v, k == 'foo', k + v)",
            "_?_:_",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);

        assert!(
            parse_response.issues.as_ref().is_none(),
            "{source} parse issues: {:?}",
            parse_response.issues
        );
        let root = parse_response
            .parsed_expr
            .as_ref()
            .expect("parsed expr")
            .expr
            .as_ref()
            .expect("root expr");
        let Expr_kind::ComprehensionExpr(comprehension) =
            root.expr_kind.as_ref().expect("root kind")
        else {
            panic!(
                "expected {source} to expand to comprehension, got {:?}",
                root.expr_kind
            );
        };
        assert_eq!(comprehension.iter_var, "k");
        assert_eq!(comprehension.iter_var2, "v");
        assert_eq!(comprehension.accu_var, "__result__");

        let Expr_kind::StructExpr(accu_init) = comprehension
            .accu_init
            .as_ref()
            .expect("accu init")
            .expr_kind
            .as_ref()
            .expect("accu init kind")
        else {
            panic!(
                "expected map accumulator init for {source}, got {:?}",
                comprehension
                    .accu_init
                    .as_ref()
                    .expect("accu init")
                    .expr_kind
            );
        };
        assert!(accu_init.message_name.is_empty());
        assert!(accu_init.entries.is_empty());

        let Expr_kind::CallExpr(loop_step) = comprehension
            .loop_step
            .as_ref()
            .expect("loop step")
            .expr_kind
            .as_ref()
            .expect("loop step kind")
        else {
            panic!(
                "expected call loop step for {source}, got {:?}",
                comprehension
                    .loop_step
                    .as_ref()
                    .expect("loop step")
                    .expr_kind
            );
        };
        assert_eq!(loop_step.function, expected_step_function, "{source}");
    }
}

#[test]
fn conformance_service_evaluates_source_free_transform_map_comprehension() {
    for (source, expected) in [
        (
            "{'foo': 'bar'}.transformMap(k, v, k + v)",
            vec![("foo", "foobar")],
        ),
        (
            "{'foo': 'bar', 'baz': 'bux'}.transformMap(k, v, k == 'foo', k + v)",
            vec![("foo", "foobar")],
        ),
    ] {
        let parse_service = NativeConformanceService::new();
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = parse_service.parse(parse_request);
        assert!(
            parse_response.issues.as_ref().is_none(),
            "{source} parse issues: {:?}",
            parse_response.issues
        );

        let service = NativeConformanceService::new();
        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);
        assert!(
            check_response.issues.as_ref().is_none(),
            "{source} check issues: {:?}",
            check_response.issues
        );
        assert_eq!(
            checked_expr_type_key(check_response.checked_expr.as_ref().expect("checked expr")),
            "map<string,string>",
            "{source}"
        );

        let mut eval_request = pb::conformance_service::EvalRequest::new();
        eval_request.set_checked_expr(check_response.checked_expr.as_ref().unwrap().clone());
        let eval_response = service.eval(eval_request);

        assert!(
            eval_response.issues.as_ref().is_none(),
            "{source} eval issues: {:?}",
            eval_response.issues
        );
        assert_match(
            &ExpectedResult::Value(ConformanceValue::Map(
                expected
                    .into_iter()
                    .map(|(key, value)| {
                        (
                            ConformanceValue::String(key.to_owned()),
                            ConformanceValue::String(value.to_owned()),
                        )
                    })
                    .collect(),
            )),
            &outcome_from_expr_value(eval_response.result.as_ref().expect("eval result"), false),
        )
        .unwrap();
    }
}

#[test]
fn conformance_service_parse_disable_macros_keeps_exists_as_receiver_call() {
    use pb::syntax::expr::Expr_kind;

    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[1, 2].exists(x, x > 1)".to_owned();
    parse_request.disable_macros = true;
    let parse_response = service.parse(parse_request);

    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let Expr_kind::CallExpr(call) = root.expr_kind.as_ref().expect("root kind") else {
        panic!(
            "expected disable_macros exists() to remain a call, got {:?}",
            root.expr_kind
        );
    };
    assert_eq!(call.function, "exists");
    assert!(call.target.as_ref().is_some());
    assert_eq!(call.args.len(), 2);
    assert!(
        parse_response
            .parsed_expr
            .as_ref()
            .expect("parsed expr")
            .source_info
            .as_ref()
            .expect("source info")
            .macro_calls
            .is_empty(),
        "disable_macros parse should not report macro replacements"
    );
}

#[test]
fn conformance_service_checks_and_evaluates_checked_expr() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + 2".to_owned();
    let parse_response = service.parse(parse_request);
    let parsed_expr = parse_response.parsed_expr.as_ref().unwrap().clone();

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = protobuf::MessageField::some(parsed_expr);
    let check_response = service.check(check_request);
    assert!(check_response.issues.as_ref().is_none());

    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    let root_id = checked_expr.expr.as_ref().expect("checked root expr").id;
    assert_eq!(
        checked_expr
            .type_map
            .get(&root_id)
            .expect("root output type")
            .primitive(),
        pb::checked::type_::PrimitiveType::INT64
    );

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(checked_expr.clone());
    let eval_response = service.eval(eval_request);
    assert!(eval_response.issues.as_ref().is_none());
    assert_eq!(
        eval_response
            .result
            .as_ref()
            .expect("eval result")
            .value()
            .int64_value(),
        3
    );
}

#[test]
fn conformance_service_evaluates_inbound_parsed_expr_without_source_cache() {
    let service = NativeConformanceService::new();

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(inbound_x_plus_two_parsed_expr());
    eval_request
        .bindings
        .insert("x".to_owned(), int_expr_value(3));
    let eval_response = service.eval(eval_request);

    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    assert_eq!(
        eval_response
            .result
            .as_ref()
            .expect("eval result")
            .value()
            .int64_value(),
        5
    );
}

#[test]
fn conformance_service_checks_inbound_parsed_expr_without_source_cache() {
    let service = NativeConformanceService::new();

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = protobuf::MessageField::some(inbound_x_plus_two_parsed_expr());
    check_request.type_env = vec![ident_decl("x", &cel::Type::Int)];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(checked_expr.expr_version, "rust-cel-proto-backed-v0");
    assert_eq!(checked_expr_type_key(checked_expr), "int");
    assert_eq!(
        checked_expr
            .source_info
            .as_ref()
            .expect("source info")
            .location,
        "inbound/parsed_expr"
    );

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(checked_expr.clone());
    eval_request
        .bindings
        .insert("x".to_owned(), int_expr_value(3));
    let eval_response = service.eval(eval_request);

    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    assert_eq!(
        eval_response
            .result
            .as_ref()
            .expect("eval result")
            .value()
            .int64_value(),
        5
    );
}

#[test]
fn conformance_service_checks_and_evaluates_inbound_comprehension_expr() {
    let service = NativeConformanceService::new();

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr =
        protobuf::MessageField::some(inbound_exists_comprehension_parsed_expr());
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(checked_expr.expr_version, "rust-cel-proto-backed-v0");
    assert_eq!(checked_expr_type_key(checked_expr), "bool");

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(checked_expr.clone());
    let eval_response = service.eval(eval_request);

    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    assert!(eval_response
        .result
        .as_ref()
        .expect("eval result")
        .value()
        .bool_value());
}

#[test]
fn conformance_service_checked_expr_includes_native_subset_metadata() {
    let service = NativeConformanceService::new();

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = protobuf::MessageField::some(inbound_x_plus_two_parsed_expr());
    check_request.type_env = vec![ident_decl("x", &cel::Type::Int)];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");

    assert_eq!(checked_expr_type_key_for_id(checked_expr, 7000), "int");
    assert_eq!(checked_expr_type_key_for_id(checked_expr, 7001), "int");
    assert_eq!(checked_expr_type_key_for_id(checked_expr, 7002), "int");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&7000)
            .expect("call reference")
            .name,
        "_+_"
    );
    assert_eq!(
        checked_expr
            .reference_map
            .get(&7000)
            .expect("call reference")
            .overload_id,
        vec!["add_int64".to_owned()]
    );
    assert_eq!(
        checked_expr
            .reference_map
            .get(&7001)
            .expect("identifier reference")
            .name,
        "x"
    );
    assert!(
        !checked_expr.reference_map.contains_key(&7002),
        "literal nodes should not receive resolved references"
    );
}

#[test]
fn conformance_service_checked_expr_types_aggregate_literals() {
    let checked_expr = checked_expr_with_type_env("[1, 2] + [3]", Vec::new());
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let list_ids = list_expr_ids(root);
    assert_eq!(
        list_ids.len(),
        2,
        "list-add expression should contain two list literals"
    );
    for list_id in list_ids {
        assert_eq!(
            checked_expr_type_key_for_id(&checked_expr, list_id),
            "list<int>",
            "list literal {list_id} should have element type metadata"
        );
    }

    let checked_expr = checked_expr_with_type_env("{'a': 1}['a']", Vec::new());
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let map_id = map_expr_ids(root)
        .into_iter()
        .next()
        .expect("map literal id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, map_id),
        "map<string,int>"
    );

    let checked_expr = checked_expr_with_type_env(
        "[?optional.of(1), 2] == {?\"k\": optional.of(3)}['k']",
        Vec::new(),
    );
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let list_id = list_expr_ids(root)
        .into_iter()
        .next()
        .expect("optional list literal id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, list_id),
        "list<int>"
    );
    let map_id = map_expr_ids(root)
        .into_iter()
        .next()
        .expect("optional map literal id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, map_id),
        "map<string,int>"
    );

    let service = NativeConformanceService::new();
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "[TestAllTypes{single_int64: 1}][0]".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.container = "cel.expr.conformance.proto3".to_owned();
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let message_id = message_expr_id(root, "TestAllTypes").expect("message literal id");
    assert_eq!(
        checked_expr_type_key_for_id(checked_expr, message_id),
        format!("message<{PROTO3_TEST_ALL_TYPES}>")
    );
}

#[test]
fn conformance_service_checked_expr_types_comprehension_locals() {
    use pb::syntax::expr::Expr_kind;

    let checked_expr = checked_expr_with_type_env(
        "[1, 2].exists(x, x > 1)",
        vec![ident_decl("x", &cel::Type::String)],
    );
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let Expr_kind::ComprehensionExpr(comprehension) =
        root.expr_kind.as_ref().expect("root expression kind")
    else {
        panic!(
            "expected parser-expanded exists() comprehension, got {:?}",
            root.expr_kind
        );
    };

    assert_eq!(checked_expr_type_key_for_id(&checked_expr, root.id), "bool");
    assert_eq!(
        checked_expr_type_key_for_id(
            &checked_expr,
            comprehension.iter_range.as_ref().expect("iter range").id,
        ),
        "list<int>"
    );
    assert_eq!(
        checked_expr_type_key_for_id(
            &checked_expr,
            comprehension.accu_init.as_ref().expect("accu init").id,
        ),
        "bool"
    );
    assert_eq!(
        checked_expr_type_key_for_id(
            &checked_expr,
            comprehension
                .loop_condition
                .as_ref()
                .expect("loop condition")
                .id,
        ),
        "bool"
    );

    let loop_step = comprehension.loop_step.as_ref().expect("loop step");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, loop_step.id),
        "bool"
    );
    assert_eq!(
        checked_expr
            .reference_map
            .get(&loop_step.id)
            .expect("loop step reference")
            .overload_id,
        vec!["logical_or".to_owned()]
    );

    let Expr_kind::CallExpr(loop_step_call) = loop_step.expr_kind.as_ref().expect("loop step kind")
    else {
        panic!("expected loop step call, got {:?}", loop_step.expr_kind);
    };
    let accu_ident = &loop_step_call.args[0];
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, accu_ident.id),
        "bool"
    );
    assert!(
        !checked_expr.reference_map.contains_key(&accu_ident.id),
        "comprehension accumulator local should not resolve as a global reference"
    );

    let predicate = &loop_step_call.args[1];
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, predicate.id),
        "bool"
    );
    assert_eq!(
        checked_expr
            .reference_map
            .get(&predicate.id)
            .expect("predicate reference")
            .overload_id,
        vec!["greater_int64".to_owned()]
    );

    let Expr_kind::CallExpr(predicate_call) = predicate.expr_kind.as_ref().expect("predicate kind")
    else {
        panic!("expected predicate call, got {:?}", predicate.expr_kind);
    };
    let iter_ident = &predicate_call.args[0];
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, iter_ident.id),
        "int"
    );
    assert!(
        !checked_expr.reference_map.contains_key(&iter_ident.id),
        "comprehension iteration local should not resolve as a global reference"
    );

    let result = comprehension.result.as_ref().expect("result");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, result.id),
        "bool"
    );
    assert!(
        !checked_expr.reference_map.contains_key(&result.id),
        "comprehension result local should not resolve as a global reference"
    );
}

#[test]
fn conformance_service_checked_expr_types_collection_macro_comprehension_locals() {
    use pb::syntax::expr::Expr_kind;

    for (source, root_type, expected_locals) in [
        ("[1, 2].filter(x, x > 1)", "list<int>", vec![("x", "int")]),
        (
            "[1, 2].map(x, string(x))",
            "list<string>",
            vec![("x", "int")],
        ),
        (
            "[1, 2].map(x, x > 0, string(x))",
            "list<string>",
            vec![("x", "int")],
        ),
        (
            "[10, 20].transformList(i, v, i + v)",
            "list<int>",
            vec![("i", "int"), ("v", "int")],
        ),
        (
            "{'a': 1}.transformMap(k, v, v > 0, v + 1)",
            "map<string,int>",
            vec![("k", "string"), ("v", "int")],
        ),
    ] {
        let checked_expr = checked_expr_with_type_env(source, Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked root expr");
        assert_eq!(
            checked_expr_type_key_for_id(&checked_expr, root.id),
            root_type,
            "{source}"
        );
        let Expr_kind::ComprehensionExpr(_) = root.expr_kind.as_ref().expect("root kind") else {
            panic!(
                "expected parser-expanded comprehension for {source}, got {:?}",
                root.expr_kind
            );
        };

        for (name, expected_type) in expected_locals {
            let ids = ident_expr_ids_by_name(root, name);
            assert!(
                !ids.is_empty(),
                "{source} should contain local identifier {name}"
            );
            for id in ids {
                assert_eq!(
                    checked_expr_type_key_for_id(&checked_expr, id),
                    expected_type,
                    "{source} local {name} at expr {id}"
                );
                assert!(
                    !checked_expr.reference_map.contains_key(&id),
                    "{source} local {name} should not resolve as a global reference"
                );
            }
        }
    }
}

#[test]
fn conformance_service_checked_expr_types_dyn_producing_call_nodes() {
    let checked_expr = checked_expr_with_type_env("type(dyn(1))", Vec::new());
    let root = checked_expr.expr.as_ref().expect("checked root expr");
    let dyn_call_id = call_expr_id_by_function(root, "dyn").expect("dyn call id");

    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, root.id),
        "type<dyn>"
    );
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, dyn_call_id),
        "dyn"
    );
}

#[test]
fn conformance_service_checked_expr_includes_builtin_add_overload_ids() {
    let cases = [
        ("1u + 2u", "add_uint64"),
        ("1.0 + 2.0", "add_double"),
        ("'a' + 'b'", "add_string"),
        ("b'a' + b'b'", "add_bytes"),
        ("[1] + [2]", "add_list"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_arithmetic_overload_ids() {
    let cases = [
        ("1 - 2", "subtract_int64"),
        ("2u - 1u", "subtract_uint64"),
        ("1.0 - 2.0", "subtract_double"),
        ("2 * 3", "multiply_int64"),
        ("2u * 3u", "multiply_uint64"),
        ("2.0 * 3.0", "multiply_double"),
        ("4 / 2", "divide_int64"),
        ("4u / 2u", "divide_uint64"),
        ("4.0 / 2.0", "divide_double"),
        ("5 % 2", "modulo_int64"),
        ("5u % 2u", "modulo_uint64"),
        ("-(1)", "negate_int64"),
        ("-(1.0)", "negate_double"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }

    let timestamp = cel::Type::WellKnown("timestamp".to_owned());
    let duration = cel::Type::WellKnown("duration".to_owned());
    let time_decls = || vec![ident_decl("ts", &timestamp), ident_decl("dur", &duration)];
    let time_cases = [
        ("ts + dur", "add_timestamp_duration"),
        ("dur + ts", "add_duration_timestamp"),
        ("dur + dur", "add_duration_duration"),
        ("ts - ts", "subtract_timestamp_timestamp"),
        ("ts - dur", "subtract_timestamp_duration"),
        ("dur - dur", "subtract_duration_duration"),
    ];

    for (source, overload_id) in time_cases {
        assert_eq!(
            checked_root_overload_ids_with_type_env(source, time_decls()),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_resolves_logical_operators_through_typed_registry() {
    // The logical operator family is resolved through
    // cel::standard_builtin_function_overloads rather than the ad-hoc overload
    // table, so the reference-map overload ids must continue to match upstream.
    let cases = [
        ("true && false", "logical_and"),
        ("true || false", "logical_or"),
        ("!true", "logical_not"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_rejects_static_arithmetic_operator_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + true".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for '_+_' applied to '(int, bool)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_relation_operator_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 <= 'x'".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for '_<=_' applied to '(int, string)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_equality_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_qualified_extension_function_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_math_extension_scalar_function_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_math_extension_bit_operation_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_lists_extension_receiver_method_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_strings_extension_format_and_join_without_matching_overload()
{
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_strings_extension_string_arg_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_strings_extension_integer_arg_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_ternary_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
        (
            "'x' ? 1 : 2",
            "found no matching overload for '_?_:_' applied to '(string, int, int)'",
        ),
        (
            "1 ? 'yes' : 'no'",
            "found no matching overload for '_?_:_' applied to '(int, string, string)'",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_index_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_membership_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_time_accessor_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
        (
            "1.getDate()",
            "found no matching overload for 'getDate' applied to '(int)'",
        ),
        (
            "'2024-01-01'.getFullYear()",
            "found no matching overload for 'getFullYear' applied to '(string)'",
        ),
        (
            "duration('1s').getHours('America/Los_Angeles')",
            "found no matching overload for 'getHours' applied to '(duration, string)'",
        ),
        (
            "timestamp('2024-01-01T00:00:00Z').getHours(1)",
            "found no matching overload for 'getHours' applied to '(timestamp, int)'",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_unary_negation_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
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
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_modulo_operator_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
        (
            "1.0 % 2.0",
            "found no matching overload for '_%_' applied to '(double, double)'",
        ),
        (
            "1 % 'x'",
            "found no matching overload for '_%_' applied to '(int, string)'",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_rejects_static_logical_operator_without_matching_overload() {
    let service = NativeConformanceService::new();

    for (source, expected) in [
        (
            "1 && true",
            "found no matching overload for '_&&_' applied to '(int, bool)'",
        ),
        (
            "'x' || false",
            "found no matching overload for '_||_' applied to '(string, bool)'",
        ),
        (
            "!1",
            "found no matching overload for '!_' applied to '(int)'",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        let check_response = service.check(check_request);

        assert!(check_response.checked_expr.as_ref().is_none(), "{source}");
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert!(
            issues.errors[0].message.contains(expected),
            "unexpected issue message for {source}: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_relation_overload_ids() {
    let cases = [
        ("false < true", "less_bool"),
        ("1 < 2", "less_int64"),
        ("1 < 2u", "less_int64_uint64"),
        ("1 < 2.0", "less_int64_double"),
        ("1u < 2u", "less_uint64"),
        ("1u < 2", "less_uint64_int64"),
        ("1u < 2.0", "less_uint64_double"),
        ("1.0 < 2.0", "less_double"),
        ("1.0 < 2", "less_double_int64"),
        ("1.0 < 2u", "less_double_uint64"),
        ("'a' < 'b'", "less_string"),
        ("b'a' < b'b'", "less_bytes"),
        ("false <= true", "less_equals_bool"),
        ("1 <= 2", "less_equals_int64"),
        ("1u <= 2u", "less_equals_uint64"),
        ("1.0 <= 2.0", "less_equals_double"),
        ("'a' <= 'b'", "less_equals_string"),
        ("b'a' <= b'b'", "less_equals_bytes"),
        ("true > false", "greater_bool"),
        ("2 > 1", "greater_int64"),
        ("2u > 1u", "greater_uint64"),
        ("2.0 > 1.0", "greater_double"),
        ("'b' > 'a'", "greater_string"),
        ("b'b' > b'a'", "greater_bytes"),
        ("true >= false", "greater_equals_bool"),
        ("2 >= 1", "greater_equals_int64"),
        ("2u >= 1u", "greater_equals_uint64"),
        ("2.0 >= 1.0", "greater_equals_double"),
        ("'b' >= 'a'", "greater_equals_string"),
        ("b'b' >= b'a'", "greater_equals_bytes"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }

    let timestamp = cel::Type::WellKnown("timestamp".to_owned());
    let duration = cel::Type::WellKnown("duration".to_owned());
    let time_decls = || vec![ident_decl("ts", &timestamp), ident_decl("dur", &duration)];
    let time_cases = [
        ("ts < ts", "less_timestamp"),
        ("dur < dur", "less_duration"),
        ("ts <= ts", "less_equals_timestamp"),
        ("dur <= dur", "less_equals_duration"),
        ("ts > ts", "greater_timestamp"),
        ("dur > dur", "greater_duration"),
        ("ts >= ts", "greater_equals_timestamp"),
        ("dur >= dur", "greater_equals_duration"),
    ];

    for (source, overload_id) in time_cases {
        assert_eq!(
            checked_root_overload_ids_with_type_env(source, time_decls()),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_control_and_collection_overload_ids() {
    let cases = [
        ("true && false", "logical_and"),
        ("false || true", "logical_or"),
        ("!true", "logical_not"),
        ("1 == 1", "equals"),
        ("1 != 2", "not_equals"),
        ("1 in [1, 2]", "in_list"),
        ("'a' in {'a': 1}", "in_map"),
        ("[1, 2][0]", "index_list"),
        ("{'a': 1}['a']", "index_map"),
        ("true ? 1 : 2", "conditional"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_size_overload_ids() {
    let cases = [
        ("size('abc')", "size_string"),
        ("size(b'abc')", "size_bytes"),
        ("size([1, 2])", "size_list"),
        ("size({'a': 1})", "size_map"),
        ("'abc'.size()", "string_size"),
        ("b'abc'.size()", "bytes_size"),
        ("[1, 2].size()", "list_size"),
        ("{'a': 1}.size()", "map_size"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_rejects_static_size_call_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "size(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'size' applied to '(int)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_string_predicate_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "'abc'.matches(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'matches' applied to '(string, int)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_bool_conversion_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "bool(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'bool' applied to '(int)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_numeric_conversion_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "int(true)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'int' applied to '(bool)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_static_string_conversion_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "string([1])".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'string' applied to '(list<int>)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_checked_expr_includes_builtin_conversion_overload_ids() {
    let timestamp = cel::Type::WellKnown("timestamp".to_owned());
    let duration = cel::Type::WellKnown("duration".to_owned());
    let time_decls = || vec![ident_decl("ts", &timestamp), ident_decl("dur", &duration)];

    let literal_cases = [
        ("type(1)", "type"),
        ("dyn(1)", "to_dyn"),
        ("bool(true)", "bool_to_bool"),
        ("bool('true')", "string_to_bool"),
        ("bytes(b'a')", "bytes_to_bytes"),
        ("bytes('a')", "string_to_bytes"),
        ("double(1.0)", "double_to_double"),
        ("double(1)", "int64_to_double"),
        ("double(1u)", "uint64_to_double"),
        ("double('1.0')", "string_to_double"),
        ("duration('1s')", "string_to_duration"),
        ("int(1)", "int64_to_int64"),
        ("int(1u)", "uint64_to_int64"),
        ("int(1.0)", "double_to_int64"),
        ("int('1')", "string_to_int64"),
        ("string('a')", "string_to_string"),
        ("string(true)", "bool_to_string"),
        ("string(b'a')", "bytes_to_string"),
        ("string(1.0)", "double_to_string"),
        ("string(1)", "int64_to_string"),
        ("string(1u)", "uint64_to_string"),
        ("timestamp(1)", "int64_to_timestamp"),
        ("timestamp('1970-01-01T00:00:01Z')", "string_to_timestamp"),
        ("uint(1u)", "uint64_to_uint64"),
        ("uint(1)", "int64_to_uint64"),
        ("uint(1.0)", "double_to_uint64"),
        ("uint('1')", "string_to_uint64"),
    ];

    for (source, overload_id) in literal_cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }

    let declared_cases = [
        ("duration(dur)", "duration_to_duration"),
        ("int(dur)", "duration_to_int64"),
        ("int(ts)", "timestamp_to_int64"),
        ("string(dur)", "duration_to_string"),
        ("string(ts)", "timestamp_to_string"),
        ("timestamp(ts)", "timestamp_to_timestamp"),
    ];

    for (source, overload_id) in declared_cases {
        assert_eq!(
            checked_root_overload_ids_with_type_env(source, time_decls()),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }

    for (source, expected_type) in [
        ("type(1)", "type<int>"),
        ("type([1])", "type<list<int>>"),
        ("int", "type<int>"),
        ("list", "type<list<dyn>>"),
        ("google.protobuf.Timestamp", "type<well_known<timestamp>>"),
    ] {
        assert_eq!(
            checked_expr_type_key(&checked_expr_with_type_env(source, Vec::new())),
            expected_type,
            "{source}"
        );
    }
    assert_eq!(
        checked_expr_type_key(&checked_expr_with_type_env(
            "int",
            vec![ident_decl("int", &cel::Type::String)]
        )),
        "string"
    );

    let declared_string = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
    )
    .with_overload_id("declared_string_to_int")]);
    let checked_expr =
        checked_expr_with_type_env("string(1)", vec![function_decl("string", &declared_string)]);
    assert_eq!(checked_expr_type_key(&checked_expr), "int");
    let root_id = checked_expr.expr.as_ref().expect("checked root expr").id;
    assert_eq!(
        checked_expr
            .reference_map
            .get(&root_id)
            .expect("declared function reference")
            .overload_id,
        vec!["declared_string_to_int".to_owned()]
    );
}

#[test]
fn conformance_service_checked_expr_references_type_denotations() {
    for source in ["int", "google.protobuf.Timestamp"] {
        let checked_expr = checked_expr_with_type_env(source, Vec::new());
        let root_id = checked_expr.expr.as_ref().expect("checked root expr").id;
        assert_eq!(
            checked_expr
                .reference_map
                .get(&root_id)
                .expect("type-denotation reference")
                .name,
            source,
            "{source}"
        );
    }

    let checked_expr =
        checked_expr_with_type_env("int", vec![ident_decl("int", &cel::Type::String)]);
    let root_id = checked_expr.expr.as_ref().expect("checked root expr").id;
    assert_eq!(
        checked_expr
            .reference_map
            .get(&root_id)
            .expect("shadowing declaration reference")
            .name,
        "int"
    );
    assert_eq!(checked_expr_type_key(&checked_expr), "string");
}

#[test]
fn conformance_service_checked_expr_references_conformance_enum_constants() {
    let service = NativeConformanceService::new();

    for (source, expected_path) in [
        (
            "GlobalEnum.GAZ",
            "cel.expr.conformance.proto3.GlobalEnum.GAZ",
        ),
        (
            "TestAllTypes.NestedEnum.BAR",
            "cel.expr.conformance.proto3.TestAllTypes.NestedEnum.BAR",
        ),
    ] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        check_request.container = "cel.expr.conformance.proto3".to_owned();
        let check_response = service.check(check_request);

        assert!(
            check_response.issues.as_ref().is_none(),
            "{source} check issues: {:?}",
            check_response.issues
        );
        let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
        assert_eq!(checked_expr_type_key(checked_expr), "int", "{source}");
        let root = parse_response
            .parsed_expr
            .as_ref()
            .expect("parsed expr")
            .expr
            .as_ref()
            .expect("root expr");
        let enum_id = select_expr_id_by_path(root, source).expect("enum constant select id");
        assert_eq!(
            checked_expr
                .reference_map
                .get(&enum_id)
                .expect("enum constant reference")
                .name,
            expected_path,
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_string_receiver_overload_ids() {
    let cases = [
        ("'abc'.contains('b')", "contains_string"),
        ("'abc'.endsWith('c')", "ends_with_string"),
        ("'abc'.startsWith('a')", "starts_with_string"),
        ("'abc'.matches('b')", "matches_string"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_builtin_time_accessor_overload_ids() {
    let timestamp = cel::Type::WellKnown("timestamp".to_owned());
    let duration = cel::Type::WellKnown("duration".to_owned());
    let time_decls = || vec![ident_decl("ts", &timestamp), ident_decl("dur", &duration)];
    let cases = [
        ("ts.getFullYear()", "timestamp_to_year"),
        ("ts.getFullYear('UTC')", "timestamp_to_year_with_tz"),
        ("ts.getMonth()", "timestamp_to_month"),
        ("ts.getMonth('UTC')", "timestamp_to_month_with_tz"),
        ("ts.getDayOfYear()", "timestamp_to_day_of_year"),
        ("ts.getDayOfYear('UTC')", "timestamp_to_day_of_year_with_tz"),
        ("ts.getDayOfMonth()", "timestamp_to_day_of_month"),
        (
            "ts.getDayOfMonth('UTC')",
            "timestamp_to_day_of_month_with_tz",
        ),
        ("ts.getDate()", "timestamp_to_day_of_month_1_based"),
        (
            "ts.getDate('UTC')",
            "timestamp_to_day_of_month_1_based_with_tz",
        ),
        ("ts.getDayOfWeek()", "timestamp_to_day_of_week"),
        ("ts.getDayOfWeek('UTC')", "timestamp_to_day_of_week_with_tz"),
        ("ts.getHours()", "timestamp_to_hours"),
        ("ts.getHours('UTC')", "timestamp_to_hours_with_tz"),
        ("ts.getMinutes()", "timestamp_to_minutes"),
        ("ts.getMinutes('UTC')", "timestamp_to_minutes_with_tz"),
        ("ts.getSeconds()", "timestamp_to_seconds"),
        ("ts.getSeconds('UTC')", "timestamp_to_seconds_tz"),
        ("ts.getMilliseconds()", "timestamp_to_milliseconds"),
        (
            "ts.getMilliseconds('UTC')",
            "timestamp_to_milliseconds_with_tz",
        ),
        ("dur.getHours()", "duration_to_hours"),
        ("dur.getMinutes()", "duration_to_minutes"),
        ("dur.getSeconds()", "duration_to_seconds"),
        ("dur.getMilliseconds()", "duration_to_milliseconds"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids_with_type_env(source, time_decls()),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_encoder_overload_ids() {
    let cases = [
        ("base64.decode('aGVsbG8=')", "base64_decode_string"),
        ("base64.encode(b'hello')", "base64_encode_bytes"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_string_overload_ids() {
    let cases = [
        ("'abc'.charAt(1)", "string_char_at_int"),
        ("'abc'.indexOf('b')", "string_index_of_string"),
        ("'abc'.indexOf('b', 0)", "string_index_of_string_int"),
        ("'abc'.lastIndexOf('b')", "string_last_index_of_string"),
        (
            "'abc'.lastIndexOf('b', 2)",
            "string_last_index_of_string_int",
        ),
        ("'ABC'.lowerAscii()", "string_lower_ascii"),
        ("'abc'.upperAscii()", "string_upper_ascii"),
        ("' a '.trim()", "string_trim"),
        ("'abc'.reverse()", "string_reverse"),
        ("'abc'.replace('b', 'd')", "string_replace_string_string"),
        (
            "'abcabc'.replace('b', 'd', 1)",
            "string_replace_string_string_int",
        ),
        ("'a,b'.split(',')", "string_split_string"),
        ("'a,b,c'.split(',', 2)", "string_split_string_int"),
        ("'abc'.substring(1)", "string_substring_int"),
        ("'abc'.substring(1, 2)", "string_substring_int_int"),
        ("'%s'.format(['x'])", "string_format"),
        ("strings.quote('x')", "strings_quote"),
        ("['a', 'b'].join()", "list_join"),
        ("['a', 'b'].join('-')", "list_join_string"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_lists_overload_ids() {
    let cases = [
        ("[1, 2, 3, 4].slice(1, 3)", "list_slice"),
        ("[[1], [2]].flatten()", "list_flatten"),
        ("[[1], [2]].flatten(1)", "list_flatten_int"),
        ("[1, 2].reverse()", "list_reverse"),
        ("[1, 2, 2, 1].distinct()", "list_distinct"),
        ("[2, 1, 3].sort()", "list_int_sort"),
        (
            "[-3, 1, -5, -2, 4].sortBy(e, -(e * e))",
            "list_int_sortByAssociatedKeys",
        ),
        ("lists.range(2)", "lists_range"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_math_overload_ids() {
    let cases = [
        ("math.ceil(1.2)", "math_ceil_double"),
        ("math.floor(1.2)", "math_floor_double"),
        ("math.round(1.2)", "math_round_double"),
        ("math.trunc(1.2)", "math_trunc_double"),
        ("math.isInf(1.0 / 0.0)", "math_isInf_double"),
        ("math.isNaN(0.0 / 0.0)", "math_isNaN_double"),
        ("math.isFinite(1.0)", "math_isFinite_double"),
        ("math.abs(-1)", "math_abs_int"),
        ("math.abs(1u)", "math_abs_uint"),
        ("math.abs(-1.0)", "math_abs_double"),
        ("math.sign(-1)", "math_sign_int"),
        ("math.sign(1u)", "math_sign_uint"),
        ("math.sign(-1.0)", "math_sign_double"),
        ("math.sqrt(1)", "math_sqrt_int"),
        ("math.sqrt(1u)", "math_sqrt_uint"),
        ("math.sqrt(1.0)", "math_sqrt_double"),
        ("math.bitAnd(1, 2)", "math_bitAnd_int_int"),
        ("math.bitAnd(1u, 2u)", "math_bitAnd_uint_uint"),
        ("math.bitOr(1, 2)", "math_bitOr_int_int"),
        ("math.bitOr(1u, 2u)", "math_bitOr_uint_uint"),
        ("math.bitXor(1, 2)", "math_bitXor_int_int"),
        ("math.bitXor(1u, 2u)", "math_bitXor_uint_uint"),
        ("math.bitNot(1)", "math_bitNot_int_int"),
        ("math.bitNot(1u)", "math_bitNot_uint_uint"),
        ("math.bitShiftLeft(1, 2)", "math_bitShiftLeft_int_int"),
        ("math.bitShiftLeft(1u, 2)", "math_bitShiftLeft_uint_int"),
        ("math.bitShiftRight(1, 2)", "math_bitShiftRight_int_int"),
        ("math.bitShiftRight(1u, 2)", "math_bitShiftRight_uint_int"),
        ("math.greatest(1)", "math_@max_int"),
        ("math.greatest(1u)", "math_@max_uint"),
        ("math.greatest(1.0)", "math_@max_double"),
        ("math.greatest(1, 2)", "math_@max_int_int"),
        ("math.greatest(1u, 2u)", "math_@max_uint_uint"),
        ("math.greatest(1.0, 2.0)", "math_@max_double_double"),
        ("math.greatest([1, 2])", "math_@max_list_int"),
        ("math.least(1)", "math_@min_int"),
        ("math.least(1u)", "math_@min_uint"),
        ("math.least(1.0)", "math_@min_double"),
        ("math.least(1, 2)", "math_@min_int_int"),
        ("math.least(1u, 2u)", "math_@min_uint_uint"),
        ("math.least(1.0, 2.0)", "math_@min_double_double"),
        ("math.least([1u, 2u])", "math_@min_list_uint"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_optional_overload_ids() {
    let cases = [
        ("optional.none()", "optional_none"),
        ("optional.of(1)", "optional_of"),
        ("optional.ofNonZeroValue(1)", "optional_ofNonZeroValue"),
        ("optional.of(1).hasValue()", "optional_hasValue"),
        ("optional.of(1).value()", "optional_value"),
        ("optional.none().or(optional.of(1))", "optional_or_optional"),
        ("optional.none().orValue(1)", "optional_orValue_value"),
        (
            "optional.unwrap([optional.of(1), optional.none()])",
            "optional_unwrap",
        ),
        ("[1].first()", "list_first"),
        ("[1].last()", "list_last"),
        ("[optional.of(1)].unwrapOpt()", "list_unwrapOpt"),
        ("{'a': 1}.?a", "select_optional_field"),
        ("[1, 2][?0]", "list_optindex_optional_int"),
        ("{'a': 1}[?'a']", "map_optindex_optional_value"),
        (
            "optional.of([1, 2])[?0]",
            "optional_list_optindex_optional_int",
        ),
        (
            "optional.of({'a': 1})[?'a']",
            "optional_map_optindex_optional_value",
        ),
        ("optional.of([1, 2])[0]", "optional_list_index_int"),
        ("optional.of({'a': 1})['a']", "optional_map_index_value"),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_regex_overload_ids() {
    let cases = [
        (
            "regex.extract('hello world', 'hello (.*)')",
            "regex_extract_string_string",
        ),
        (
            "regex.extractAll('id:123, id:456', r'id:\\d+')",
            "regex_extractAll_string_string",
        ),
        (
            "regex.replace('banana', 'a', 'x')",
            "regex_replace_string_string_string",
        ),
        (
            "regex.replace('banana', 'a', 'x', 2)",
            "regex_replace_string_string_string_int",
        ),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_block_overload_id() {
    assert_eq!(
        checked_root_overload_ids("cel.block([1], cel.index(0))"),
        vec!["cel_block_list".to_owned()]
    );
}

#[test]
fn conformance_service_checked_expr_includes_extension_comprehension_overload_ids() {
    let checked_expr = checked_expr_with_type_env("{'a': 1}.transformMap(k, v, v + 1)", Vec::new());
    let root = checked_expr.expr.as_ref().expect("checked expr root");
    let map_insert_id =
        call_expr_id_by_function(root, "cel.@mapInsert").expect("transformMap map insertion call");
    let reference = checked_expr
        .reference_map
        .get(&map_insert_id)
        .expect("map insertion reference");

    assert_eq!(reference.name, "cel.@mapInsert");
    assert_eq!(
        reference.overload_id,
        vec!["@mapInsert_map_key_value".to_owned()]
    );

    let checked_expr =
        checked_expr_with_type_env("{'a': 1}.transformMapEntry(k, v, {v: k})", Vec::new());
    let root = checked_expr.expr.as_ref().expect("checked expr root");
    let map_insert_id = call_expr_id_by_function(root, "cel.@mapInsert")
        .expect("transformMapEntry map insertion call");
    let reference = checked_expr
        .reference_map
        .get(&map_insert_id)
        .expect("map-entry insertion reference");

    assert_eq!(reference.name, "cel.@mapInsert");
    assert_eq!(reference.overload_id, vec!["@mapInsert_map_map".to_owned()]);
}

#[test]
fn conformance_service_checked_expr_includes_extension_sets_overload_ids() {
    // sets.contains / sets.equivalent / sets.intersects resolve through the
    // extension overload registry; these are the three list-typed overload IDs
    // defined in builtin_call_overload_id.
    let cases = [
        ("sets.contains([1, 2], [2])", "list_sets_contains_list"),
        (
            "sets.equivalent([1, 2], [2, 1])",
            "list_sets_equivalent_list",
        ),
        (
            "sets.intersects([1, 2], [2, 3])",
            "list_sets_intersects_list",
        ),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_lists_sort_type_overload_ids() {
    // sort() and sortBy() are polymorphic over element type; each element type
    // resolves to a distinct overload ID in the extension registry.  The int
    // variants are covered by the main lists test; this test asserts the
    // remaining concrete element-type variants.
    let cases = [
        ("[1u, 2u, 3u].sort()", "list_uint_sort"),
        ("[1.0, 2.0, 3.0].sort()", "list_double_sort"),
        ("[true, false].sort()", "list_bool_sort"),
        ("['b', 'a', 'c'].sort()", "list_string_sort"),
        (
            "[duration('1s'), duration('2s')].sort()",
            "list_duration_sort",
        ),
        (
            "[timestamp('2020-01-01T00:00:00Z'), timestamp('2021-01-01T00:00:00Z')].sort()",
            "list_timestamp_sort",
        ),
        ("[b'a', b'b'].sort()", "list_bytes_sort"),
        ("[1u, 2u].sortBy(e, e)", "list_uint_sortByAssociatedKeys"),
        (
            "[1.0, 2.0].sortBy(e, e)",
            "list_double_sortByAssociatedKeys",
        ),
        (
            "[true, false].sortBy(e, e)",
            "list_bool_sortByAssociatedKeys",
        ),
        (
            "['b', 'a'].sortBy(e, e)",
            "list_string_sortByAssociatedKeys",
        ),
        (
            "[duration('1s'), duration('2s')].sortBy(e, e)",
            "list_duration_sortByAssociatedKeys",
        ),
        (
            "[timestamp('2020-01-01T00:00:00Z'), timestamp('2021-01-01T00:00:00Z')].sortBy(e, e)",
            "list_timestamp_sortByAssociatedKeys",
        ),
        (
            "[b'a', b'b'].sortBy(e, e)",
            "list_bytes_sortByAssociatedKeys",
        ),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_extension_network_metadata() {
    for (source, expected_type) in [
        ("ip('192.168.0.1')", "abstract<net.IP:>"),
        ("cidr('192.168.0.0/24')", "abstract<net.CIDR:>"),
        ("net.IP", "type<abstract<net.IP:>>"),
        ("net.CIDR", "type<abstract<net.CIDR:>>"),
        ("type(ip('192.168.0.1'))", "type<abstract<net.IP:>>"),
        ("type(cidr('192.168.0.0/24'))", "type<abstract<net.CIDR:>>"),
        ("ip('192.168.0.1').family()", "int"),
        ("cidr('192.168.0.0/24').ip()", "abstract<net.IP:>"),
        ("cidr('192.168.0.1/24').masked()", "abstract<net.CIDR:>"),
        ("cidr('192.168.0.0/24').prefixLength()", "int"),
    ] {
        assert_eq!(
            checked_expr_type_key(&checked_expr_with_type_env(source, Vec::new())),
            expected_type,
            "{source}"
        );
    }

    // These cases are drawn from cel-spec network_ext. The IDs are native
    // rust-cel compatibility IDs for the supported extension subset; they keep
    // checked-AST references deterministic while the upstream implementations
    // have no shared checked metadata fixture for this extension.
    let cases = [
        ("ip('192.168.0.1')", "net_IP_string"),
        ("cidr('192.168.0.0/24')", "net_CIDR_string"),
        ("isIP('192.168.0.1')", "isIP_string"),
        ("ip.isCanonical('127.0.0.1')", "ip_isCanonical_string"),
        ("ip('192.168.0.1').family()", "net_IP_family"),
        ("ip('0.0.0.0').isUnspecified()", "net_IP_isUnspecified"),
        ("ip('127.0.0.1').isLoopback()", "net_IP_isLoopback"),
        (
            "ip('192.168.0.1').isGlobalUnicast()",
            "net_IP_isGlobalUnicast",
        ),
        (
            "ip('224.0.0.1').isLinkLocalMulticast()",
            "net_IP_isLinkLocalMulticast",
        ),
        (
            "ip('169.254.169.254').isLinkLocalUnicast()",
            "net_IP_isLinkLocalUnicast",
        ),
        (
            "cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))",
            "net_CIDR_containsIP_ip",
        ),
        (
            "cidr('192.168.0.0/24').containsIP('192.168.0.1')",
            "net_CIDR_containsIP_string",
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/25'))",
            "net_CIDR_containsCIDR_cidr",
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR('192.168.0.0/25')",
            "net_CIDR_containsCIDR_string",
        ),
        ("cidr('192.168.0.0/24').ip()", "net_CIDR_ip"),
        ("cidr('192.168.0.1/24').masked()", "net_CIDR_masked"),
        (
            "cidr('192.168.0.0/24').prefixLength()",
            "net_CIDR_prefixLength",
        ),
    ];

    for (source, overload_id) in cases {
        assert_eq!(
            checked_root_overload_ids(source),
            vec![overload_id.to_owned()],
            "{source}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_proto3_test_all_types_field_types() {
    let checked_expr = checked_expr_with_type_env(
        concat!(
            "[",
            "msg.single_bool, ",
            "msg.single_string, ",
            "msg.single_bytes, ",
            "msg.single_double, ",
            "msg.single_uint64, ",
            "msg.single_any, ",
            "msg.single_duration, ",
            "msg.single_timestamp, ",
            "msg.single_int64_wrapper, ",
            "msg.single_string_wrapper, ",
            "msg.single_nested_message, ",
            "msg.single_nested_message.bb, ",
            "msg.repeated_string, ",
            "msg.repeated_nested_message, ",
            "msg.map_string_string, ",
            "msg.map_int32_int64",
            "]"
        ),
        vec![ident_decl(
            "msg",
            &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
        )],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");
    let cases = vec![
        ("msg.single_bool", "bool".to_owned()),
        ("msg.single_string", "string".to_owned()),
        ("msg.single_bytes", "bytes".to_owned()),
        ("msg.single_double", "double".to_owned()),
        ("msg.single_uint64", "uint".to_owned()),
        ("msg.single_any", "well_known<any>".to_owned()),
        ("msg.single_duration", "well_known<duration>".to_owned()),
        ("msg.single_timestamp", "well_known<timestamp>".to_owned()),
        ("msg.single_int64_wrapper", "wrapper<int>".to_owned()),
        ("msg.single_string_wrapper", "wrapper<string>".to_owned()),
        (
            "msg.single_nested_message",
            format!("message<{PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE}>"),
        ),
        ("msg.single_nested_message.bb", "int".to_owned()),
        ("msg.repeated_string", "list<string>".to_owned()),
        (
            "msg.repeated_nested_message",
            format!("list<message<{PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE}>>"),
        ),
        ("msg.map_string_string", "map<string,string>".to_owned()),
        ("msg.map_int32_int64", "map<int,int>".to_owned()),
    ];

    for (path, expected_type) in cases {
        let expr_id = select_expr_id_by_path(root, path).unwrap_or_else(|| panic!("{path} id"));
        assert_eq!(
            checked_expr_type_key_for_id(&checked_expr, expr_id),
            expected_type,
            "{path}"
        );
    }
}

#[test]
fn conformance_service_checked_expr_includes_proto2_test_all_types_field_types() {
    let checked_expr = checked_expr_with_type_env(
        concat!(
            "[",
            "msg.single_bool, ",
            "msg.single_string, ",
            "msg.single_bytes, ",
            "msg.single_double, ",
            "msg.single_uint64, ",
            "msg.single_any, ",
            "msg.single_duration, ",
            "msg.single_timestamp, ",
            "msg.single_int64_wrapper, ",
            "msg.single_string_wrapper, ",
            "msg.single_nested_message, ",
            "msg.single_nested_message.bb, ",
            "msg.repeated_string, ",
            "msg.repeated_nested_message, ",
            "msg.map_string_string, ",
            "msg.map_int32_int64",
            "]"
        ),
        vec![ident_decl(
            "msg",
            &cel::Type::Message(PROTO2_TEST_ALL_TYPES.to_owned()),
        )],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");
    let cases = vec![
        ("msg.single_bool", "bool".to_owned()),
        ("msg.single_string", "string".to_owned()),
        ("msg.single_bytes", "bytes".to_owned()),
        ("msg.single_double", "double".to_owned()),
        ("msg.single_uint64", "uint".to_owned()),
        ("msg.single_any", "well_known<any>".to_owned()),
        ("msg.single_duration", "well_known<duration>".to_owned()),
        ("msg.single_timestamp", "well_known<timestamp>".to_owned()),
        ("msg.single_int64_wrapper", "wrapper<int>".to_owned()),
        ("msg.single_string_wrapper", "wrapper<string>".to_owned()),
        (
            "msg.single_nested_message",
            format!("message<{PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE}>"),
        ),
        ("msg.single_nested_message.bb", "int".to_owned()),
        ("msg.repeated_string", "list<string>".to_owned()),
        (
            "msg.repeated_nested_message",
            format!("list<message<{PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE}>>"),
        ),
        ("msg.map_string_string", "map<string,string>".to_owned()),
        ("msg.map_int32_int64", "map<int,int>".to_owned()),
    ];

    for (path, expected_type) in cases {
        let expr_id = select_expr_id_by_path(root, path).unwrap_or_else(|| panic!("{path} id"));
        assert_eq!(
            checked_expr_type_key_for_id(&checked_expr, expr_id),
            expected_type,
            "{path}"
        );
    }
}

#[test]
fn conformance_service_applies_type_env_identifier_declarations() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "msg.single_int64_wrapper".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![ident_decl(
        "msg",
        &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
    )];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    assert_eq!(
        checked_expr_type_key(check_response.checked_expr.as_ref().unwrap()),
        "wrapper<int>"
    );
}

#[test]
fn conformance_service_references_qualified_select_declarations() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "a.b.single_int64".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![ident_decl(
        "a.b",
        &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
    )];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(checked_expr_type_key(checked_expr), "int");

    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let declared_select_id = select_expr_id_by_path(root, "a.b").expect("a.b select id");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&declared_select_id)
            .expect("qualified select reference")
            .name,
        "a.b"
    );
}

#[test]
fn conformance_service_references_declared_message_base_for_field_selects() {
    let checked_expr = checked_expr_with_type_env(
        "msg.single_nested_message.bb",
        vec![ident_decl(
            "msg",
            &cel::Type::Message(PROTO3_TEST_ALL_TYPES.to_owned()),
        )],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    let message_ident_id = ident_expr_id_by_name(root, "msg").expect("msg ident id");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&message_ident_id)
            .expect("message base reference")
            .name,
        "msg"
    );

    // checked.proto requires references to attach to the declared value or
    // qualified declaration prefix. Descriptor-backed field selections are
    // represented by type_map entries rather than their own field references.
    for path in ["msg.single_nested_message", "msg.single_nested_message.bb"] {
        let select_id = select_expr_id_by_path(root, path).unwrap_or_else(|| panic!("{path} id"));
        assert!(
            !checked_expr.reference_map.contains_key(&select_id),
            "{path} field select should not have a reference-map entry"
        );
    }
}

#[test]
fn conformance_service_references_descriptor_backed_base_for_dotted_field_decls() {
    let checked_expr = checked_expr_with_type_env(
        "ctx.child.score",
        vec![
            ident_decl("ctx", &cel::Type::Message("example.Context".to_owned())),
            ident_decl(
                "ctx.child",
                &cel::Type::Message("example.Context.Child".to_owned()),
            ),
            ident_decl("ctx.child.score", &cel::Type::Int),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    let ctx_id = ident_expr_id_by_name(root, "ctx").expect("ctx ident id");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&ctx_id)
            .expect("message base reference")
            .name,
        "ctx"
    );

    // CheckRequest has no descriptor-set field, so the service corpus adapter
    // lowers descriptor fields into dotted declarations. CheckedExpr metadata
    // must still treat those dotted entries as descriptor-backed field selects:
    // the base object receives the reference, and the selects receive types.
    let child_id = select_expr_id_by_path(root, "ctx.child").expect("ctx.child select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, child_id),
        "message<example.Context.Child>"
    );
    assert!(
        !checked_expr.reference_map.contains_key(&child_id),
        "descriptor-backed child select should not have a reference-map entry"
    );

    let score_id = select_expr_id_by_path(root, "ctx.child.score").expect("ctx.child.score id");
    assert_eq!(checked_expr_type_key_for_id(&checked_expr, score_id), "int");
    assert!(
        !checked_expr.reference_map.contains_key(&score_id),
        "descriptor-backed leaf select should not have a reference-map entry"
    );
}

#[test]
fn conformance_service_type_map_includes_descriptor_field_select_type() {
    // CheckRequest has no descriptor-set field; the corpus adapter lowers
    // descriptor field metadata to dotted declarations so the checker can
    // still resolve field types and emit type_map entries for each select.
    // This test confirms that a simple `msg.int_field` select on a
    // user-declared message type receives an INT64 (rendered "int") entry
    // in the CheckedExpr type_map.
    let checked_expr = checked_expr_with_type_env(
        "msg.int_field",
        vec![
            ident_decl("msg", &cel::Type::Message("acme.Widget".to_owned())),
            ident_decl("msg.int_field", &cel::Type::Int),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    // The root expression is the select `msg.int_field`; its type_map entry
    // must be "int" (INT64 in the protobuf representation).
    assert_eq!(checked_expr_type_key(&checked_expr), "int");

    // Confirm via the select path helper as well, verifying the correct
    // expression node is annotated (not a parent or sibling).
    let select_id = select_expr_id_by_path(root, "msg.int_field").expect("msg.int_field select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, select_id),
        "int"
    );
}

#[test]
fn conformance_service_type_map_includes_nested_select_type() {
    // Verify that each select in a dotted chain `msg.child.value` receives
    // its own correctly-typed type_map entry: the intermediate select
    // `msg.child` gets the nested message type, and the leaf `msg.child.value`
    // gets the field type (string in this case).
    let checked_expr = checked_expr_with_type_env(
        "msg.child.value",
        vec![
            ident_decl("msg", &cel::Type::Message("acme.Container".to_owned())),
            ident_decl(
                "msg.child",
                &cel::Type::Message("acme.Container.Inner".to_owned()),
            ),
            ident_decl("msg.child.value", &cel::Type::String),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    // Intermediate select: msg.child must be typed as the nested message.
    let child_id = select_expr_id_by_path(root, "msg.child").expect("msg.child select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, child_id),
        "message<acme.Container.Inner>"
    );

    // Leaf select: msg.child.value must be typed as string.
    let value_id =
        select_expr_id_by_path(root, "msg.child.value").expect("msg.child.value select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, value_id),
        "string"
    );
}

#[test]
fn conformance_service_type_map_includes_builtin_call_result_type() {
    // Verify that call expressions receive type_map entries just as select
    // expressions do. `size(msg.items)` where `msg.items` is a repeated int64
    // field (list<int>) should yield:
    //   - a type_map entry for the `msg.items` select: "list<int>"
    //   - a type_map entry for the `size(...)` call expression: "int"
    let checked_expr = checked_expr_with_type_env(
        "size(msg.items)",
        vec![
            ident_decl("msg", &cel::Type::Message("acme.Batch".to_owned())),
            ident_decl("msg.items", &cel::Type::List(Box::new(cel::Type::Int))),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    // The root expression is the `size(...)` call; its type_map entry must be "int".
    assert_eq!(checked_expr_type_key(&checked_expr), "int");

    // Cross-check via the call-expr helper: the node annotated is the size call.
    let size_id = call_expr_id_by_function(root, "size").expect("size call expression id");
    assert_eq!(checked_expr_type_key_for_id(&checked_expr, size_id), "int");

    // The argument `msg.items` must carry the list<int> type in the type_map.
    let items_id = select_expr_id_by_path(root, "msg.items").expect("msg.items select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, items_id),
        "list<int>"
    );
}

#[test]
fn conformance_service_type_map_includes_string_receiver_call_type() {
    // Verify that a method-style call on a string field (`msg.name.contains("foo")`)
    // receives a boolean type_map entry for the call expression, and that the
    // receiver select `msg.name` carries the string type.
    let checked_expr = checked_expr_with_type_env(
        r#"msg.name.contains("foo")"#,
        vec![
            ident_decl("msg", &cel::Type::Message("acme.Item".to_owned())),
            ident_decl("msg.name", &cel::Type::String),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    // The root expression is the `contains(...)` call; its type_map entry must be "bool".
    assert_eq!(checked_expr_type_key(&checked_expr), "bool");

    // Cross-check via the call-expr helper.
    let contains_id =
        call_expr_id_by_function(root, "contains").expect("contains call expression id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, contains_id),
        "bool"
    );

    // The receiver `msg.name` must carry the string type in the type_map.
    let name_id = select_expr_id_by_path(root, "msg.name").expect("msg.name select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, name_id),
        "string"
    );
}

#[test]
fn conformance_service_type_map_includes_arithmetic_call_result_type() {
    // Verify that arithmetic binary-operator call expressions receive type_map
    // entries with the correct result type.  The CEL checker lowers `1 + 2` to
    // a call node whose function name is `_+_`; the result type must be "int".
    // Likewise `1.0 * 2.0` must be "double" and `7 % 3` must be "int".

    // `1 + 2` → call node `_+_` types as "int"
    {
        let checked_expr = checked_expr_with_type_env("1 + 2", Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked expr root");
        assert_eq!(checked_expr_type_key(&checked_expr), "int");
        let add_id = call_expr_id_by_function(root, "_+_").expect("_+_ call expression id");
        assert_eq!(checked_expr_type_key_for_id(&checked_expr, add_id), "int");
    }

    // `1.0 * 2.0` → call node `_*_` types as "double"
    {
        let checked_expr = checked_expr_with_type_env("1.0 * 2.0", Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked expr root");
        assert_eq!(checked_expr_type_key(&checked_expr), "double");
        let mul_id = call_expr_id_by_function(root, "_*_").expect("_*_ call expression id");
        assert_eq!(
            checked_expr_type_key_for_id(&checked_expr, mul_id),
            "double"
        );
    }

    // `7 % 3` → call node `_%_` types as "int"
    {
        let checked_expr = checked_expr_with_type_env("7 % 3", Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked expr root");
        assert_eq!(checked_expr_type_key(&checked_expr), "int");
        let mod_id = call_expr_id_by_function(root, "_%_").expect("_%_ call expression id");
        assert_eq!(checked_expr_type_key_for_id(&checked_expr, mod_id), "int");
    }
}

#[test]
fn conformance_service_type_map_includes_comparison_call_result_type() {
    // Verify that comparison binary-operator call expressions receive type_map
    // entries typed as "bool".  `1 < 2` lowers to a `_<_` call node and
    // `'a' == 'b'` lowers to a `_==_` call node; both must be annotated "bool".

    // `1 < 2` → call node `_<_` types as "bool"
    {
        let checked_expr = checked_expr_with_type_env("1 < 2", Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked expr root");
        assert_eq!(checked_expr_type_key(&checked_expr), "bool");
        let lt_id = call_expr_id_by_function(root, "_<_").expect("_<_ call expression id");
        assert_eq!(checked_expr_type_key_for_id(&checked_expr, lt_id), "bool");
    }

    // `'a' == 'b'` → call node `_==_` types as "bool"
    {
        let checked_expr = checked_expr_with_type_env("'a' == 'b'", Vec::new());
        let root = checked_expr.expr.as_ref().expect("checked expr root");
        assert_eq!(checked_expr_type_key(&checked_expr), "bool");
        let eq_id = call_expr_id_by_function(root, "_==_").expect("_==_ call expression id");
        assert_eq!(checked_expr_type_key_for_id(&checked_expr, eq_id), "bool");
    }
}

#[test]
fn conformance_service_select_and_call_nodes_carry_type_map_and_overload_ids() {
    // This test localizes the type_map_selects_and_calls completion-slice claim:
    // an expression that combines a descriptor-backed field select with an
    // arithmetic call must receive type_map entries for BOTH the select and the
    // call node, and the call node must have the checker-resolved overload_id in
    // the reference_map.
    //
    // Expression: `msg.single_int64 + 1`
    //   - `msg.single_int64` is a field-select of a descriptor-backed int64 field → type_map "int"
    //   - `_+_(msg.single_int64, 1)` is an int addition call → type_map "int", overload "add_int64"
    //
    // CEL spec: integer addition dispatches to overload "add_int64".
    let checked_expr = checked_expr_with_type_env(
        "msg.single_int64 + 1",
        vec![
            ident_decl("msg", &cel::Type::Message("acme.Record".to_owned())),
            ident_decl("msg.single_int64", &cel::Type::Int),
        ],
    );
    let root = checked_expr.expr.as_ref().expect("checked expr root");

    // The root expression is the `_+_` call; its type_map entry must be "int"
    // (INT64 result of integer addition).
    assert_eq!(checked_expr_type_key(&checked_expr), "int");

    // Cross-check: the call node for `_+_` carries "int" in the type_map.
    let add_id = call_expr_id_by_function(root, "_+_").expect("_+_ call expression id");
    assert_eq!(checked_expr_type_key_for_id(&checked_expr, add_id), "int");

    // The field-select `msg.single_int64` must carry "int" in the type_map,
    // confirming descriptor-backed field typing feeds the type_map.
    let select_id =
        select_expr_id_by_path(root, "msg.single_int64").expect("msg.single_int64 select id");
    assert_eq!(
        checked_expr_type_key_for_id(&checked_expr, select_id),
        "int"
    );

    // The call node's reference_map entry must carry the checker-resolved
    // overload_id "add_int64" — confirming overload resolution is end-to-end.
    assert_eq!(
        checked_expr
            .reference_map
            .get(&add_id)
            .expect("_+_ call reference_map entry")
            .overload_id,
        vec!["add_int64".to_owned()]
    );
}

#[test]
fn conformance_service_qualifies_message_creation_references() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "TestAllTypes{single_int64: 1}".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.container = "cel.expr.conformance.proto3".to_owned();
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(
        checked_expr_type_key(checked_expr),
        format!("message<{PROTO3_TEST_ALL_TYPES}>")
    );
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let message_id = message_expr_id(root, "TestAllTypes").expect("message expr id");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&message_id)
            .expect("message creation reference")
            .name,
        PROTO3_TEST_ALL_TYPES
    );
}

#[test]
fn conformance_service_applies_type_env_function_declarations() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "sort(tuple(dyn(1), 2u, 3.0))".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let tuple_type = |parameters: Vec<cel::Type>| cel::Type::Abstract {
        name: "tuple".to_owned(),
        parameters,
    };
    let t = cel::Type::TypeParam("T".to_owned());
    let u = cel::Type::TypeParam("U".to_owned());
    let v = cel::Type::TypeParam("V".to_owned());
    let tuple = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![t.clone(), u.clone(), v.clone()],
        tuple_type(vec![t.clone(), u, v]),
    )]);
    let sort = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![tuple_type(vec![t.clone(), t.clone(), t.clone()])],
        tuple_type(vec![t.clone(), t.clone(), t]),
    )]);

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![function_decl("tuple", &tuple), function_decl("sort", &sort)];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    assert_eq!(
        checked_expr_type_key(check_response.checked_expr.as_ref().unwrap()),
        "abstract<tuple:dyn,dyn,dyn>"
    );

    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let sort_id = call_expr_id_by_function(root, "sort").expect("sort call id");
    let tuple_id = call_expr_id_by_function(root, "tuple").expect("tuple call id");
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&sort_id)
            .expect("sort reference")
            .overload_id,
        vec!["sort_0".to_owned()]
    );
    assert_eq!(
        checked_expr
            .reference_map
            .get(&tuple_id)
            .expect("tuple reference")
            .overload_id,
        vec!["tuple_0".to_owned()]
    );
}

#[test]
fn conformance_service_preserves_declared_function_overload_ids() {
    let identity = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::String,
    )
    .with_overload_id("identity_int_to_string")]);

    assert_eq!(
        checked_root_overload_ids_with_type_env(
            "identity(1)",
            vec![function_decl("identity", &identity)]
        ),
        vec!["identity_int_to_string".to_owned()]
    );
}

#[test]
fn conformance_service_rejects_declared_function_call_without_matching_overload() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "identity('x')".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let identity = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
    )
    .with_overload_id("identity_int")]);

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![function_decl("identity", &identity)];
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("found no matching overload for 'identity' applied to '(string)'"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_duplicate_declared_function_overload_ids() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "identity(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut first_overload = pb::checked::decl::function_decl::Overload::new();
    first_overload.overload_id = "identity_duplicate".to_owned();
    first_overload.params = vec![type_to_check_proto(&cel::Type::Int)];
    first_overload.result_type = protobuf::MessageField::some(type_to_check_proto(&cel::Type::Int));

    let mut second_overload = pb::checked::decl::function_decl::Overload::new();
    second_overload.overload_id = "identity_duplicate".to_owned();
    second_overload.params = vec![type_to_check_proto(&cel::Type::String)];
    second_overload.result_type =
        protobuf::MessageField::some(type_to_check_proto(&cel::Type::String));

    let mut function = pb::checked::decl::FunctionDecl::new();
    function.overloads = vec![first_overload, second_overload];
    let mut decl = pb::checked::Decl::new();
    decl.name = "identity".to_owned();
    decl.set_function(function);

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![decl];
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("identity: duplicate overload_id identity_duplicate"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_rejects_overlapping_declared_function_overloads() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "identity(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut first_overload = pb::checked::decl::function_decl::Overload::new();
    first_overload.overload_id = "identity_type_param".to_owned();
    first_overload.params = vec![type_to_check_proto(&cel::Type::TypeParam("T".to_owned()))];
    first_overload.result_type =
        protobuf::MessageField::some(type_to_check_proto(&cel::Type::TypeParam("T".to_owned())));

    let mut second_overload = pb::checked::decl::function_decl::Overload::new();
    second_overload.overload_id = "identity_dyn".to_owned();
    second_overload.params = vec![type_to_check_proto(&cel::Type::Dyn)];
    second_overload.result_type =
        protobuf::MessageField::some(type_to_check_proto(&cel::Type::Dyn));

    let mut function = pb::checked::decl::FunctionDecl::new();
    function.overloads = vec![first_overload, second_overload];
    let mut decl = pb::checked::Decl::new();
    decl.name = "identity".to_owned();
    decl.set_function(function);

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.type_env = vec![decl];
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0]
            .message
            .contains("identity: overload 1 overlaps overload 0 after type-parameter erasure"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_applies_type_env_instance_function_declarations() {
    let checked_expr = checked_expr_with_type_env(
        "s.codepointCount()",
        vec![
            ident_decl("s", &cel::Type::String),
            instance_function_decl(
                "codepointCount",
                "string_codepoint_count",
                vec![cel::Type::String],
                cel::Type::Int,
            ),
        ],
    );

    assert_eq!(checked_expr_type_key(&checked_expr), "int");
    let root_id = checked_expr.expr.as_ref().expect("checked root expr").id;
    assert_eq!(
        checked_expr
            .reference_map
            .get(&root_id)
            .expect("instance function reference")
            .overload_id,
        vec!["string_codepoint_count".to_owned()]
    );
}

#[test]
fn conformance_service_no_std_env_still_checks_literals() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.no_std_env = true;
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    assert_eq!(
        checked_expr_type_key(check_response.checked_expr.as_ref().unwrap()),
        "int"
    );
}

#[test]
fn conformance_service_no_std_env_uses_declared_identifiers() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "x".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.no_std_env = true;
    check_request.type_env = vec![ident_decl("x", &cel::Type::Int)];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    assert_eq!(
        checked_expr_type_key(check_response.checked_expr.as_ref().unwrap()),
        "int"
    );
}

#[test]
fn conformance_service_no_std_env_rejects_undeclared_identifiers() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "missing".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.no_std_env = true;
    let check_response = service.check(check_request);

    assert!(check_response.checked_expr.as_ref().is_none());
    let issues = check_response.issues.as_ref().expect("check issues");
    assert_eq!(issues.errors.len(), 1);
    assert_eq!(issues.errors[0].code, 3);
    assert!(
        issues.errors[0].message.contains("no_std_env")
            && issues.errors[0].message.contains("missing"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_no_std_env_uses_declared_functions() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "identity(1)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let identity = cel::FunctionDecl::new(vec![cel::FunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
    )]);
    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.no_std_env = true;
    check_request.type_env = vec![function_decl("identity", &identity)];
    let check_response = service.check(check_request);

    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    assert_eq!(checked_expr_type_key(checked_expr), "int");
    let root = parse_response
        .parsed_expr
        .as_ref()
        .expect("parsed expr")
        .expr
        .as_ref()
        .expect("root expr");
    let identity_id = call_expr_id_by_function(root, "identity").expect("identity call id");
    assert_eq!(
        checked_expr
            .reference_map
            .get(&identity_id)
            .expect("identity reference")
            .overload_id,
        vec!["identity_0".to_owned()]
    );
}

#[test]
fn conformance_service_no_std_env_rejects_undeclared_standard_definitions() {
    let service = NativeConformanceService::new();

    for (source, undeclared) in [("size([1])", "size"), ("1 + 2", "_+_"), ("int", "int")] {
        let mut parse_request = pb::conformance_service::ParseRequest::new();
        parse_request.cel_source = source.to_owned();
        let parse_response = service.parse(parse_request);
        assert!(parse_response.issues.as_ref().is_none(), "{source}");

        let mut check_request = pb::conformance_service::CheckRequest::new();
        check_request.parsed_expr = parse_response.parsed_expr.clone();
        check_request.no_std_env = true;
        let check_response = service.check(check_request);

        assert!(
            check_response.checked_expr.as_ref().is_none(),
            "{source} unexpectedly checked"
        );
        let issues = check_response.issues.as_ref().expect("check issues");
        assert_eq!(issues.errors.len(), 1, "{source}");
        assert_eq!(issues.errors[0].code, 3, "{source}");
        assert!(
            issues.errors[0].message.contains("no_std_env")
                && issues.errors[0].message.contains(undeclared),
            "{source} unexpected issue message: {}",
            issues.errors[0].message
        );
    }
}

#[test]
fn conformance_service_round_trips_proto2_extension_bindings() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source =
        "proto.getExt(msg, cel.expr.conformance.proto2.int32_ext) == 42".to_owned();
    parse_request.source_location =
        "proto2_ext/get_ext/package_scoped_int32/service_regression".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.container = "cel.expr.conformance.proto2".to_owned();
    check_request.type_env = vec![ident_decl(
        "msg",
        &cel::Type::Message(PROTO2_TEST_ALL_TYPES.to_owned()),
    )];
    let check_response = service.check(check_request);
    assert!(check_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(check_response.checked_expr.as_ref().unwrap().clone());
    eval_request.bindings.insert(
        "msg".to_owned(),
        expr_value_from_value(&cel::Value::Object {
            type_name: PROTO2_TEST_ALL_TYPES.to_owned(),
            fields: vec![(
                "cel.expr.conformance.proto2.int32_ext".to_owned(),
                cel::Value::Int(42),
            )]
            .into(),
        }),
    );
    let eval_response = service.eval(eval_request);

    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    assert_match(
        &ExpectedResult::Value(ConformanceValue::Bool(true)),
        &outcome_from_expr_value(eval_response.result.as_ref().unwrap(), false),
    )
    .unwrap();
}

#[test]
fn conformance_service_round_trips_test_all_types_well_known_json_fields() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = concat!(
        "TestAllTypes{",
        "list_value: [1.0, 'one'], ",
        "single_struct: {'one': 1.0}, ",
        "single_value: ['x', 2.0]",
        "}"
    )
    .to_owned();
    parse_request.source_location = "dynamic/well_known_json_fields/service_regression".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.container = "cel.expr.conformance.proto2".to_owned();
    let check_response = service.check(check_request);
    assert!(check_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(check_response.checked_expr.as_ref().unwrap().clone());
    eval_request.container = "cel.expr.conformance.proto2".to_owned();
    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );

    let actual = outcome_from_expr_value(eval_response.result.as_ref().unwrap(), false);
    let expected = ExpectedResult::Value(ConformanceValue::Object {
        type_name: PROTO2_TEST_ALL_TYPES.to_owned(),
        fields: vec![
            (
                "list_value".to_owned(),
                ConformanceValue::List(vec![
                    ConformanceValue::Double(1.0),
                    ConformanceValue::String("one".to_owned()),
                ]),
            ),
            (
                "single_struct".to_owned(),
                ConformanceValue::Map(vec![(
                    ConformanceValue::String("one".to_owned()),
                    ConformanceValue::Double(1.0),
                )]),
            ),
            (
                "single_value".to_owned(),
                ConformanceValue::List(vec![
                    ConformanceValue::String("x".to_owned()),
                    ConformanceValue::Double(2.0),
                ]),
            ),
        ],
    });
    assert_match(&expected, &actual).unwrap();
}

#[test]
fn conformance_service_round_trips_test_all_types_nested_message_results() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "TestAllTypes{}.single_nested_message".to_owned();
    parse_request.source_location =
        "proto3/empty_field/nested_message/service_regression".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    check_request.container = "cel.expr.conformance.proto3".to_owned();
    let check_response = service.check(check_request);
    assert!(check_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(check_response.checked_expr.as_ref().unwrap().clone());
    eval_request.container = "cel.expr.conformance.proto3".to_owned();
    let eval_response = service.eval(eval_request);

    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    let actual = outcome_from_expr_value(eval_response.result.as_ref().unwrap(), false);
    let expected = ExpectedResult::Value(ConformanceValue::Object {
        type_name: PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE.to_owned(),
        fields: Vec::new(),
    });
    assert_match(&expected, &actual).unwrap();
}

#[test]
fn conformance_service_returns_parse_issues_without_parsed_expr() {
    let service = NativeConformanceService::new();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 +".to_owned();
    let parse_response = service.parse(parse_request);

    assert!(parse_response.parsed_expr.as_ref().is_none());
    let issues = parse_response.issues.as_ref().expect("parse issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0].message.contains("parse error"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_preserves_descriptor_backed_presence_and_defaults_for_suite_bindings() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let service = NativeConformanceService::new();

    for id in [
        "mined_reference/suite_semantics/context_message_resolves_message_type_extension_enum_constants",
        "mined_reference/suite_semantics/message_type_extension_resolves_enum_constant_input",
        "mined_reference/suite_semantics/message_type_extension_constructs_enum_from_int",
        "mined_reference/suite_semantics/message_type_extension_constructs_enum_from_label",
        "mined_reference/suite_semantics/message_type_extension_declares_nested_message_field_types",
        "mined_reference/suite_semantics/message_type_extension_has_proto3_default_scalars",
        "mined_reference/suite_semantics/message_type_extension_has_empty_repeated_field",
        "mined_reference/suite_semantics/message_type_extension_selects_unset_proto3_defaults",
        "mined_reference/suite_semantics/message_type_extension_selects_unset_proto2_explicit_defaults",
        "mined_reference/suite_semantics/message_type_extension_selects_unset_proto2_enum_default",
        "mined_reference/suite_semantics/proto2_singular_scalar_zero_has_presence",
        "mined_reference/suite_semantics/message_type_extension_rejects_unknown_field_presence",
        "mined_reference/suite_semantics/message_type_extension_constructs_message_literal_fields",
        "mined_reference/suite_semantics/message_type_extension_rejects_unknown_message_literal_field",
        "mined_reference/suite_semantics/message_type_extension_decodes_well_known_time_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_well_known_time_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_well_known_json_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_well_known_json_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_wrapper_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_wrapper_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_any_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_well_known_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_wrapper_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_field_mask_empty_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_json_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_packed_scalars",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_map_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_any_extension_map_message_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_field_mask_and_empty_fields",
        "mined_reference/suite_semantics/context_message_decodes_textproto_field_mask_and_empty_fields",
    ] {
        let case = corpus
            .test_files
            .iter()
            .flat_map(|file| &file.sections)
            .flat_map(|section| &section.tests)
            .find(|case| case.id == id)
            .unwrap_or_else(|| panic!("case {id} exists"));
        let actual = run_case_through_service(&service, case);

        assert_expected_match(case, &actual).unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}

#[test]
fn conformance_service_rejects_inbound_id_only_parsed_expr() {
    let service = NativeConformanceService::new();

    let mut root_expr = pb::syntax::Expr::new();
    root_expr.id = 99;
    let mut parsed_expr = pb::syntax::ParsedExpr::new();
    parsed_expr.expr = protobuf::MessageField::some(root_expr);
    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parsed_expr);
    let eval_response = service.eval(eval_request);

    assert!(eval_response.result.as_ref().is_none());
    let issues = eval_response.issues.as_ref().expect("eval issues");
    assert_eq!(issues.errors.len(), 1);
    assert!(
        issues.errors[0].message.contains("no expression kind"),
        "unexpected issue message: {}",
        issues.errors[0].message
    );
}

#[test]
fn conformance_service_applies_configured_eval_options_max_cost() {
    let service = NativeConformanceService::new()
        .with_eval_options(cel::EvalOptions::new().with_max_evaluation_cost(2));

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + 2 * 3".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);
    assert!(check_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    let eval_response = service.eval(eval_request);

    let result = eval_response.result.as_ref().expect("eval result");
    let error = result.error().errors.first().expect("eval cost error");
    assert!(
        error.message.contains("evaluation cost limit"),
        "expected cost-limit diagnostic, got {}",
        error.message
    );
}

#[test]
fn conformance_service_applies_configured_eval_options_cancellation() {
    let token = cel::CancellationToken::new();
    let service = NativeConformanceService::new()
        .with_eval_options(cel::EvalOptions::new().with_cancellation_token(token.clone()));
    token.cancel();

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + 2".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    let eval_response = service.eval(eval_request);

    let result = eval_response.result.as_ref().expect("eval result");
    let error = result.error().errors.first().expect("eval cancel error");
    assert!(
        error.message.contains("evaluation cancelled"),
        "expected cancellation diagnostic, got {}",
        error.message
    );
}

#[test]
fn conformance_service_applies_configured_eval_options_deadline() {
    let deadline = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let service = NativeConformanceService::new()
        .with_eval_options(cel::EvalOptions::new().with_deadline(deadline));

    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + 2".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(parse_response.issues.as_ref().is_none());

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    let eval_response = service.eval(eval_request);

    let result = eval_response.result.as_ref().expect("eval result");
    let error = result.error().errors.first().expect("eval deadline error");
    assert!(
        error.message.contains("evaluation deadline"),
        "expected deadline diagnostic, got {}",
        error.message
    );
}

#[test]
fn conformance_service_runs_full_loaded_corpus() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let service = NativeConformanceService::new();
    let mut passed = 0usize;

    for file in &corpus.test_files {
        for section in &file.sections {
            for case in &section.tests {
                assert!(case.unsupported_bindings.is_empty(), "{}", case.id);
                let actual = run_case_through_service(&service, case);
                assert_expected_match(case, &actual)
                    .unwrap_or_else(|error| panic!("{}: {error}", case.id));
                passed += 1;
            }
        }
    }

    assert_eq!(passed, 2878);
}

/// Regression test: NativeConformanceService can declare and invoke a host
/// function through the Parse → Check → Eval protocol flow, with the overload
/// id surfaced in the checked expression reference map.
///
/// Uses the name `timesTwo` to avoid shadowing the standard CEL `double()`
/// type-conversion builtin, which is matched before the host-function dispatch
/// arm in the evaluator.
#[test]
fn host_function_invoked_through_conformance_eval() {
    // `timesTwo(int) -> int` host function that multiplies its argument by 2.
    let times_two_impl = |args: &[cel::Value]| match args {
        [cel::Value::Int(n)] => cel::EvalResult::Value(cel::Value::Int(n * 2)),
        _ => cel::EvalResult::Error(cel::ErrorSet::eval("timesTwo: unexpected argument type")),
    };
    let decl = cel::HostFunctionDecl::new(vec![cel::HostFunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
        times_two_impl,
    )
    .with_overload_id("timesTwo_int")]);

    let service = NativeConformanceService::new()
        .with_host_function("timesTwo", decl)
        .expect("single non-overlapping overload must be accepted");

    // Parse
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "timesTwo(3)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );

    // Check — verify the reference map carries `timesTwo_int` as the overload id.
    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "check issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response.checked_expr.as_ref().expect("checked expr");
    let root_id = checked_expr.expr.as_ref().expect("root expr").id;
    let reference = checked_expr
        .reference_map
        .get(&root_id)
        .expect("call reference entry for timesTwo(3)");
    assert_eq!(
        reference.overload_id,
        vec!["timesTwo_int".to_owned()],
        "expected overload id 'timesTwo_int' in checked reference map"
    );

    // Eval — assert the result is Int(6).
    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );
    let result = eval_response.result.as_ref().expect("eval result");
    assert!(
        result.has_value(),
        "expected value result, got {:?}",
        result
    );
    assert_eq!(
        result.value().int64_value(),
        6,
        "expected timesTwo(3) == 6, got {:?}",
        result.value()
    );
}

/// Integration test: NativeConformanceService correctly executes a host
/// function through all three service operations (Parse → Check → Eval) in
/// sequence, using the checked expression in the Eval step and confirming the
/// overload id appears in the reference map.
///
/// This is a regression guard that ensures all three protocol operations remain
/// wired correctly when a host function is registered with the service.
#[test]
fn host_function_parse_check_eval_integration() {
    // `timesTwo(int) -> int` host function that doubles its argument.
    let times_two_impl = |args: &[cel::Value]| match args {
        [cel::Value::Int(n)] => cel::EvalResult::Value(cel::Value::Int(n * 2)),
        _ => cel::EvalResult::Error(cel::ErrorSet::eval("timesTwo: unexpected argument type")),
    };
    let decl = cel::HostFunctionDecl::new(vec![cel::HostFunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
        times_two_impl,
    )
    .with_overload_id("timesTwo_int")]);

    let service = NativeConformanceService::new()
        .with_host_function("timesTwo", decl)
        .expect("no overlapping overloads");

    // Step 1 — Parse: `timesTwo(3)` must parse without errors.
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "timesTwo(3)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse step produced unexpected issues: {:?}",
        parse_response.issues
    );
    let parsed_expr = parse_response
        .parsed_expr
        .as_ref()
        .expect("parse step must return a parsed_expr");

    // Step 2 — Check: must succeed and surface `timesTwo_int` in the
    // reference map for the root call expression.
    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = service.check(check_request);
    assert!(
        check_response.issues.as_ref().is_none(),
        "check step produced unexpected issues: {:?}",
        check_response.issues
    );
    let checked_expr = check_response
        .checked_expr
        .as_ref()
        .expect("check step must return a checked_expr");
    let root_id = checked_expr
        .expr
        .as_ref()
        .expect("checked expr must have a root expression")
        .id;
    let reference = checked_expr
        .reference_map
        .get(&root_id)
        .expect("reference map must contain an entry for the root call");
    assert_eq!(
        reference.overload_id,
        vec!["timesTwo_int".to_owned()],
        "check step must resolve the timesTwo_int overload id"
    );

    // Step 3 — Eval: pass the *checked* expression (not the parsed one) to
    // confirm the full checked-eval path works; expect Int(6).
    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(checked_expr.clone());
    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval step produced unexpected issues: {:?}",
        eval_response.issues
    );
    let result = eval_response.result.as_ref().expect("eval result");
    assert!(
        result.has_value(),
        "expected a concrete value from eval, got {:?}",
        result
    );
    assert_eq!(
        result.value().int64_value(),
        6_i64,
        "timesTwo(3) should evaluate to Int(6)"
    );

    // Sanity-check: the parsed_expr eval path also returns the same result
    // (guards against regressions where only one eval variant is wired).
    let mut eval_request2 = pb::conformance_service::EvalRequest::new();
    eval_request2.set_parsed_expr(parsed_expr.clone());
    let eval_response2 = service.eval(eval_request2);
    assert_eq!(
        eval_response2
            .result
            .as_ref()
            .expect("eval2 result")
            .value()
            .int64_value(),
        6_i64,
        "timesTwo(3) via parsed_expr eval path should also return Int(6)"
    );
}

/// Overlap test: registering a host function whose overloads have identical
/// type-erased parameter lists must be rejected with an error.
///
/// This test is written before the ambiguity-detection implementation and is
/// expected to FAIL until `with_host_function` returns `Result` and performs
/// the overlap check.
#[test]
fn host_function_overlapping_overloads_rejected() {
    // Two overloads with identical arity and parameter types after type-parameter
    // erasure: both accept a single `int` argument and return `int`.
    let impl_a = |args: &[cel::Value]| match args {
        [cel::Value::Int(n)] => cel::EvalResult::Value(cel::Value::Int(*n)),
        _ => cel::EvalResult::Error(cel::ErrorSet::eval("impl_a: unexpected")),
    };
    let impl_b = |args: &[cel::Value]| match args {
        [cel::Value::Int(n)] => cel::EvalResult::Value(cel::Value::Int(*n + 1)),
        _ => cel::EvalResult::Error(cel::ErrorSet::eval("impl_b: unexpected")),
    };
    let decl = cel::HostFunctionDecl::new(vec![
        cel::HostFunctionOverload::new(vec![cel::Type::Int], cel::Type::Int, impl_a)
            .with_overload_id("overlap_int_a"),
        cel::HostFunctionOverload::new(vec![cel::Type::Int], cel::Type::Int, impl_b)
            .with_overload_id("overlap_int_b"),
    ]);

    let result = NativeConformanceService::new().with_host_function("overlap", decl);
    assert!(
        result.is_err(),
        "registering overlapping overloads must return an error, but got Ok"
    );
    let msg = result.unwrap_err();
    assert!(
        msg.contains("overlap"),
        "error message should mention the function name 'overlap', got: {msg}"
    );
}

/// Regression guard: an unknown binding propagated through a parsed-expression
/// eval returns an Unknown result whose expr-ID set matches the IDs declared in
/// the binding proto.
///
/// The wiring under test is `activation_from_bindings` (which converts an
/// `ExprValue::Unknown` proto to a native `UnknownSet` activation entry) and
/// `expr_value_from_eval_result` (which converts the resulting `EvalResult::Unknown`
/// back to an `ExprValue::Unknown` proto in the service response).
#[test]
fn conformance_service_propagates_unknown_binding_through_eval() {
    let service = NativeConformanceService::new();

    // Parse `x + 1` — the ident `x` will be resolved from an unknown binding.
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "x + 1".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );

    // Bind `x` as an unknown with expr-id 42 in the eval request.
    let mut pb_unknown = pb::eval::UnknownSet::new();
    pb_unknown.exprs = vec![42];
    let mut x_binding = pb::eval::ExprValue::new();
    x_binding.set_unknown(pb_unknown);

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());
    eval_request.bindings.insert("x".to_owned(), x_binding);

    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );

    let result = eval_response.result.as_ref().expect("eval result");
    assert!(
        result.has_unknown(),
        "expected Unknown result because binding `x` is unknown, got: {:?}",
        result
    );
    assert_eq!(
        result.unknown().exprs,
        vec![42_i64],
        "unknown expr-id 42 must survive the service round-trip"
    );
}

/// Regression guard: a host function that returns `EvalResult::Unknown` with
/// stable expr-IDs produces an Unknown response through the conformance service.
///
/// The wiring under test is `expr_value_from_eval_result`, which must convert
/// `EvalResult::Unknown(UnknownSet { exprs: [77, 99] })` from the host function
/// into a proto `ExprValue::Unknown` with the same sorted ID set.
#[test]
fn conformance_service_host_function_unknown_stable_ids_through_service() {
    // Host function that unconditionally defers work by returning an unknown
    // result with two stable expr-IDs (duplicates must be deduplicated by
    // `UnknownSet::new`, mirroring the unit-level test in core_eval.rs).
    let unknown_impl =
        |_args: &[cel::Value]| cel::EvalResult::Unknown(cel::UnknownSet::new(vec![77, 99, 77]));
    let decl = cel::HostFunctionDecl::new(vec![cel::HostFunctionOverload::new(
        vec![cel::Type::Int],
        cel::Type::Int,
        unknown_impl,
    )
    .with_overload_id("myFn_int")]);

    let service = NativeConformanceService::new()
        .with_host_function("myFn", decl)
        .expect("single non-overlapping overload must be accepted");

    // Parse `myFn(0)` — the host function will return an unknown result.
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "myFn(0)".to_owned();
    let parse_response = service.parse(parse_request);
    assert!(
        parse_response.issues.as_ref().is_none(),
        "parse issues: {:?}",
        parse_response.issues
    );

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_parsed_expr(parse_response.parsed_expr.as_ref().unwrap().clone());

    let eval_response = service.eval(eval_request);
    assert!(
        eval_response.issues.as_ref().is_none(),
        "eval issues: {:?}",
        eval_response.issues
    );

    let result = eval_response.result.as_ref().expect("eval result");
    assert!(
        result.has_unknown(),
        "expected Unknown result from host function returning EvalResult::Unknown, got: {:?}",
        result
    );

    // UnknownSet::new sorts and deduplicates IDs; expr_value_from_eval_result returns
    // unknown.expr_ids() verbatim, so the response order is already deterministic.
    // Comparing without sorting makes this a stronger regression gate.
    assert_eq!(
        result.unknown().exprs,
        vec![77_i64, 99],
        "stable expr-IDs [77, 99] must survive the host-function → service round-trip \
         (duplicates deduplicated and sorted by UnknownSet)"
    );
}
