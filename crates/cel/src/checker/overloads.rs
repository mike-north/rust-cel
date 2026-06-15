//! Standard-library overload acceptance validators.
//!
//! Each `standard_*_accepts_call` function implements the static overload-matching
//! rules for one family of CEL built-ins without consulting the user-declared
//! function registry. The main entry point is [`validate_standard_function_overload`],
//! which fans out to the individual family validators.

use crate::stdlib::{Extension, LibrarySelection};
use crate::types::Type;
use crate::{ErrorSet, Result};

use super::infer::{
    is_network_cidr_type, is_network_ip_type, numeric_domain, standard_conversion_result_type,
    wrapper_inner_type,
};
use super::unify::{
    is_duration_like_type, is_nullable_type, is_timestamp_like_type, is_well_known_type,
};

/// Classifies a checker-visible function name as belonging to one of the
/// built-in [`Extension`] groups, or `None` when it is a core standard-library
/// function (or an unrecognized name the standard tables defer on).
///
/// The classification is intentionally name-based and kept beside the
/// per-extension acceptance validators above so the two stay in sync: every
/// name the extension acceptance tables recognize is mapped here to its group.
/// `reverse` is resolved by receiver shape because it is shared between the
/// strings extension (string receiver) and the lists extension (list receiver).
pub(crate) fn extension_group_for_function(
    name: &str,
    receiver: bool,
    actual_types: &[Type],
) -> Option<Extension> {
    // Qualified, dotted extension functions are unambiguous by prefix.
    if let Some((namespace, _)) = name.split_once('.') {
        return match namespace {
            "strings" => Some(Extension::Strings),
            "math" => Some(Extension::Math),
            "lists" => Some(Extension::Lists),
            "sets" => Some(Extension::Sets),
            "base64" => Some(Extension::Encoders),
            "regex" => Some(Extension::Regex),
            "proto" => Some(Extension::Protos),
            "optional" => Some(Extension::Optional),
            "ip" => Some(Extension::Network),
            _ => None,
        };
    }

    if receiver {
        if is_strings_extension_integer_arg_method(name)
            || is_strings_extension_string_arg_method(name)
            || is_strings_extension_format_method(name)
            || is_strings_extension_join_method(name)
            || is_strings_extension_no_arg_method(name)
        {
            return Some(Extension::Strings);
        }
        if is_lists_extension_receiver_method(name) || is_lists_extension_inferred_method(name) {
            return Some(Extension::Lists);
        }
        // `reverse` is shared: lists ship a list reverse, strings ship a string
        // reverse. Disambiguate by the receiver type so each group only governs
        // its own overload.
        if name == "reverse" {
            return match actual_types.first() {
                Some(Type::List(_)) => Some(Extension::Lists),
                Some(Type::String) => Some(Extension::Strings),
                // Gradual receivers (dyn) could be either; do not gate them so
                // the runtime still dispatches. This matches the permissive
                // default-environment behavior for unknown receiver shapes.
                _ => None,
            };
        }
    } else if is_math_extension_bit_operation(name) || is_math_extension_scalar_function(name) {
        return Some(Extension::Math);
    }
    None
}

/// Returns whether `name` is a core CEL standard-library function or operator
/// (the always-on `cel.StdLib` surface), as opposed to an extension function, a
/// user-declared function, or a non-function identifier.
///
/// Used to scope standard-library subsetting: only names recognized here are
/// gated by a [`StdLibSubset`](crate::StdLibSubset). Names that are not standard
/// functions (message constructors, declared functions, type denotations) are
/// never rejected by a stdlib subset.
pub(crate) fn is_standard_library_function(name: &str) -> bool {
    matches!(
        name,
        // Logical, arithmetic, comparison, equality, membership, index, ternary,
        // and unary operators.
        "_&&_" | "_||_" | "!_" | "_+_" | "_-_" | "_*_" | "_/_" | "_%_" | "-_"
            | "_<_" | "_<=_" | "_>_" | "_>=_" | "_==_" | "_!=_" | "@in" | "_[_]" | "_?_:_"
            // Type-conversion functions.
            | "bool" | "bytes" | "double" | "duration" | "int" | "string" | "timestamp" | "uint"
            // Aggregate size and string predicates.
            | "size" | "contains" | "startsWith" | "endsWith" | "matches"
    ) || is_standard_time_accessor(name)
}

/// Builds the check-time diagnostic raised when an environment's library
/// selection does not expose `name`.
///
/// The message names the unavailable function and matches the style of the
/// `found no matching overload` diagnostics so embedders see one consistent
/// "this function is not available" failure mode regardless of whether the
/// cause was a type mismatch or an environment restriction.
pub(crate) fn unavailable_function_error(name: &str) -> ErrorSet {
    ErrorSet::check(format!(
        "undeclared reference to '{name}' (function is not available in this environment)"
    ))
}

/// Rejects a call to `name` when the environment's [`LibrarySelection`] does not
/// expose it: a disabled standard function, or an extension function whose group
/// was not opted in.
///
/// Returns `Ok(())` when the call is permitted (the common, unrestricted case is
/// short-circuited by the caller before this runs).
pub(crate) fn validate_library_availability(
    name: &str,
    actual_types: &[Type],
    receiver: bool,
    library: &LibrarySelection,
) -> Result<()> {
    match extension_group_for_function(name, receiver, actual_types) {
        Some(extension) => {
            if library.allows_extension(extension) {
                Ok(())
            } else {
                Err(unavailable_function_error(name))
            }
        }
        None => {
            // Only recognized standard functions are subject to the stdlib
            // subset. Unrecognized names (user-declared functions are handled by
            // the caller; message constructors, type denotations, etc.) are
            // never rejected here.
            if !is_standard_library_function(name) || library.allows_standard_function(name) {
                Ok(())
            } else {
                Err(unavailable_function_error(name))
            }
        }
    }
}

pub(crate) fn validate_standard_function_overload(
    name: &str,
    actual_types: &[Type],
    receiver: bool,
) -> Result<()> {
    // These are the first checker-owned standard overload families. Keep this
    // table small until the full standard-library overload registry is
    // represented as data and shared with checked metadata emission.
    if name == "size" && !standard_size_accepts_call(actual_types) {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_standard_string_predicate(name)
        && !standard_string_predicate_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    // Global `matches(string, string) -> bool` (overload `matches_string_string`).
    // The receiver form `<string>.matches(string)` is covered above; this gates
    // the free-function spelling so non-string arguments fail checking rather
    // than passing through as `dyn`.
    if !receiver && name == "matches" && !standard_global_matches_accepts_call(actual_types) {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_standard_time_accessor(name)
        && !standard_time_accessor_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_integer_arg_method(name)
        && !standard_strings_extension_integer_arg_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_string_arg_method(name)
        && !standard_strings_extension_string_arg_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_format_method(name)
        && !standard_strings_extension_format_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_join_method(name)
        && !standard_strings_extension_join_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_lists_extension_receiver_method(name)
        && !standard_lists_extension_receiver_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_math_extension_bit_operation(name)
        && !standard_math_extension_bit_operation_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_math_extension_scalar_function(name)
        && !standard_math_extension_scalar_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_extension_qualified_function(name)
        && !standard_extension_qualified_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if let Some(accepted) = standard_conversion_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_arithmetic_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_relation_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_logical_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_unary_negation_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_equality_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_membership_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_index_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_ternary_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    Ok(())
}

pub(crate) fn arithmetic_operator_function_name(op: crate::ast::BinaryOp) -> Option<&'static str> {
    match op {
        crate::ast::BinaryOp::Add => Some("_+_"),
        crate::ast::BinaryOp::Sub => Some("_-_"),
        crate::ast::BinaryOp::Mul => Some("_*_"),
        crate::ast::BinaryOp::Div => Some("_/_"),
        crate::ast::BinaryOp::Rem => Some("_%_"),
        _ => None,
    }
}

pub(crate) fn standard_arithmetic_operator_accepts_call(
    name: &str,
    actual_types: &[Type],
) -> Option<bool> {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    let accepts = match (name, actual_types) {
        ("_+_", [left, right]) => {
            standard_add_accepts_static_types(left, right)
                || super::infer::infer_unboxed_numeric_binary_type(left, right).is_some()
        }
        ("_-_", [left, right]) => {
            standard_subtract_accepts_static_types(left, right)
                || super::infer::infer_unboxed_numeric_binary_type(left, right).is_some()
        }
        ("_*_" | "_/_", [left, right]) => {
            super::infer::infer_unboxed_numeric_binary_type(left, right).is_some()
        }
        // Modulo is defined only for matching integer domains, not double.
        ("_%_", [left, right]) => infer_unboxed_integer_binary_type(left, right).is_some(),
        ("_+_", _) | ("_-_", _) | ("_*_", _) | ("_/_", _) | ("_%_", _) => false,
        _ => return None,
    };
    Some(accepts)
}

fn infer_unboxed_integer_binary_type(left: &Type, right: &Type) -> Option<Type> {
    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    (left == right && matches!(left, Type::Int | Type::Uint)).then(|| left.clone())
}

fn standard_add_accepts_static_types(left: &Type, right: &Type) -> bool {
    matches!(
        (left, right),
        (Type::String, Type::String) | (Type::Bytes, Type::Bytes) | (Type::List(_), Type::List(_))
    ) || (is_well_known_type(left, "timestamp") && is_well_known_type(right, "duration"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

fn standard_subtract_accepts_static_types(left: &Type, right: &Type) -> bool {
    (is_well_known_type(left, "timestamp") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "timestamp") && is_well_known_type(right, "duration"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

pub(crate) fn standard_relation_operator_accepts_call(
    name: &str,
    actual_types: &[Type],
) -> Option<bool> {
    let relation_operator = matches!(name, "_<_" | "_<=_" | "_>_" | "_>=_");
    if !relation_operator {
        return None;
    }
    let [left, right] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    Some(
        standard_ordered_scalar_types_accept_call(left, right)
            || standard_ordered_well_known_types_accept_call(left, right)
            // Heterogeneous numeric relation overloads are accepted in the
            // default environment. If the feature is disabled,
            // validate_static_cross_type_numeric_comparisons rejects them
            // before this standard-overload table runs.
            || (numeric_domain(left).is_some() && numeric_domain(right).is_some()),
    )
}

fn standard_ordered_scalar_types_accept_call(left: &Type, right: &Type) -> bool {
    matches!(
        (left, right),
        (Type::Bool, Type::Bool) | (Type::String, Type::String) | (Type::Bytes, Type::Bytes)
    )
}

fn standard_ordered_well_known_types_accept_call(left: &Type, right: &Type) -> bool {
    (is_well_known_type(left, "timestamp") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

fn standard_ternary_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "_?_:_" {
        return None;
    }
    let [condition, _then, _else] = actual_types else {
        return Some(false);
    };
    if accepts_gradual_static_type(condition) {
        return Some(true);
    }
    let condition = wrapper_inner_type(condition).unwrap_or(condition);
    Some(matches!(condition, Type::Bool))
}

fn standard_index_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "_[_]" {
        return None;
    }
    let [target, index] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let target = wrapper_inner_type(target).unwrap_or(target);
    let accepts = match target {
        Type::List(_) => {
            let index = wrapper_inner_type(index).unwrap_or(index);
            // Cel-go accepts int and uint indices into lists.
            matches!(index, Type::Int | Type::Uint)
        }
        Type::Map(key, _) => {
            let key = wrapper_inner_type(key).unwrap_or(key);
            let index = wrapper_inner_type(index).unwrap_or(index);
            accepts_gradual_static_type(key)
                || index == key
                || (numeric_domain(index).is_some() && numeric_domain(key).is_some())
        }
        // Abstract types (optionals etc.), well-known types (Struct/Value/
        // ListValue), and message types carry their own indexing semantics
        // handled by the runtime; defer rather than reject.
        Type::Abstract { .. } | Type::WellKnown(_) | Type::Message(_) => true,
        _ => false,
    };
    Some(accepts)
}

fn standard_membership_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "@in" {
        return None;
    }
    let [needle, haystack] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let needle = wrapper_inner_type(needle).unwrap_or(needle);
    let accepts = match haystack {
        Type::List(element) => {
            let element = wrapper_inner_type(element).unwrap_or(element);
            // Element-level equality follows the same default policy as the
            // standalone equality operator, so cross-numeric needles are
            // still admitted in the default environment.
            needle == element
                || matches!(element, Type::Dyn | Type::TypeParam(_))
                || (numeric_domain(needle).is_some() && numeric_domain(element).is_some())
        }
        Type::Map(key, _) => {
            let key = wrapper_inner_type(key).unwrap_or(key);
            needle == key
                || matches!(key, Type::Dyn | Type::TypeParam(_))
                || (numeric_domain(needle).is_some() && numeric_domain(key).is_some())
        }
        // `'sub' in 'haystack'` is a Rust-CEL substring shortcut preserved by
        // the runtime; defer to evaluation when both sides are strings.
        Type::String => matches!(needle, Type::String),
        _ => false,
    };
    Some(accepts)
}

pub(crate) fn standard_equality_operator_accepts_call(
    name: &str,
    actual_types: &[Type],
) -> Option<bool> {
    let equality_operator = matches!(name, "_==_" | "_!=_");
    if !equality_operator {
        return None;
    }
    let [left, right] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    // Null compares against any nullable type (wrappers, messages, well-known,
    // abstract types). Evaluate this BEFORE wrapper unwrapping so wrapper<X>
    // is still seen as nullable.
    if matches!(left, Type::Null) && is_nullable_type(right) {
        return Some(true);
    }
    if matches!(right, Type::Null) && is_nullable_type(left) {
        return Some(true);
    }

    // Aggregate, type-value, and well-known equality is left to runtime
    // dispatch — element/field types may broaden via dyn at runtime and
    // type values compare across distinct underlying type parameters.
    if matches!(
        left,
        Type::List(_)
            | Type::Map(_, _)
            | Type::Message(_)
            | Type::Abstract { .. }
            | Type::Type(_)
            | Type::WellKnown(_)
    ) || matches!(
        right,
        Type::List(_)
            | Type::Map(_, _)
            | Type::Message(_)
            | Type::Abstract { .. }
            | Type::Type(_)
            | Type::WellKnown(_)
    ) {
        return Some(true);
    }

    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);

    // Matching primitive types are always equality-comparable.
    if left == right {
        return Some(true);
    }
    // Cross-numeric equality follows the same default-on policy as relations.
    if numeric_domain(left).is_some() && numeric_domain(right).is_some() {
        return Some(true);
    }
    Some(false)
}

fn standard_unary_negation_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "-_" {
        return None;
    }
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let accepts = match actual_types {
        [value] => {
            let value = wrapper_inner_type(value).unwrap_or(value);
            matches!(value, Type::Int | Type::Double)
        }
        _ => false,
    };
    Some(accepts)
}

fn standard_logical_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let logical_operator = matches!(name, "_&&_" | "_||_" | "!_");
    if !logical_operator {
        return None;
    }
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let accepts = matches!(
        (name, actual_types),
        ("_&&_" | "_||_", [Type::Bool, Type::Bool]) | ("!_", [Type::Bool])
    );
    Some(accepts)
}

fn standard_size_accepts_call(actual_types: &[Type]) -> bool {
    // The three JSON WKT types carry WellKnown names rather than their
    // semantic CEL equivalents because the runtime decoder dispatches on
    // those names.  Accept them here with their semantic counterparts:
    //   WellKnown("value")      ≡ Dyn   (any JSON value)
    //   WellKnown("list_value") ≡ List  (JSON array)
    //   WellKnown("struct")     ≡ Map   (JSON object)
    if let [Type::WellKnown(name)] = actual_types {
        return matches!(name.as_str(), "value" | "list_value" | "struct");
    }
    matches!(
        actual_types,
        [Type::Dyn
            | Type::TypeParam(_)
            | Type::String
            | Type::Bytes
            | Type::List(_)
            | Type::Map(_, _)]
    )
}

fn is_standard_string_predicate(name: &str) -> bool {
    matches!(name, "contains" | "endsWith" | "matches" | "startsWith")
}

fn is_strings_extension_integer_arg_method(name: &str) -> bool {
    matches!(name, "charAt" | "substring" | "indexOf" | "lastIndexOf")
}

fn is_strings_extension_string_arg_method(name: &str) -> bool {
    matches!(name, "replace" | "split")
}

fn is_strings_extension_format_method(name: &str) -> bool {
    matches!(name, "format")
}

fn standard_strings_extension_format_accepts_call(actual_types: &[Type]) -> bool {
    // string.format(list) -> string
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    match &actual_types[1..] {
        [arg] => accepts_gradual_static_type(arg) || matches!(arg, Type::List(_)),
        _ => false,
    }
}

fn is_strings_extension_join_method(name: &str) -> bool {
    matches!(name, "join")
}

/// Zero-argument string-receiver helpers from the strings extension.
///
/// These take only the receiver (no arguments) and have no list counterpart, so
/// — unlike `reverse`, which is shared with the lists extension and disambiguated
/// by receiver type — they classify unconditionally as [`Extension::Strings`].
/// They are evaluated by `eval::eval_string_receiver_method`; classifying them
/// here is what gates them behind the strings opt-in for restricted
/// environments.
fn is_strings_extension_no_arg_method(name: &str) -> bool {
    matches!(name, "lowerAscii" | "upperAscii" | "trim")
}

/// List-receiver helpers whose overloads are validated through type inference
/// (`checker::infer`) rather than the [`standard_lists_extension_receiver_accepts_call`]
/// table, and so are *not* covered by [`is_lists_extension_receiver_method`].
///
/// They are still part of the lists extension surface and are evaluated by
/// `eval::eval_list_receiver_method`; classifying them here gates them behind the
/// lists opt-in so a restricted environment cannot reach them when
/// [`Extension::Lists`] was not enabled.
fn is_lists_extension_inferred_method(name: &str) -> bool {
    matches!(name, "first" | "last" | "unwrapOpt")
}

fn is_extension_qualified_function(name: &str) -> bool {
    matches!(
        name,
        "regex.extract"
            | "regex.extractAll"
            | "regex.replace"
            | "sets.contains"
            | "sets.equivalent"
            | "sets.intersects"
            | "base64.encode"
            | "base64.decode"
            | "strings.quote"
            | "lists.range"
            | "proto.hasExt"
            | "proto.getExt"
            | "ip.isCanonical"
            | "optional.of"
            | "optional.ofNonZeroValue"
            | "optional.none"
    )
}

fn standard_extension_qualified_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    let is_string = |ty: &Type| matches!(*ty, Type::String);
    let is_list = |ty: &Type| matches!(*ty, Type::List(_));
    match (name, unwrapped.as_slice()) {
        // regex.extract(string, string) -> optional<string>
        // regex.extractAll(string, string) -> list<string>
        ("regex.extract" | "regex.extractAll", [a, b]) => is_string(a) && is_string(b),
        // regex.replace(string, string, string [, int])
        ("regex.replace", [a, b, c]) => is_string(a) && is_string(b) && is_string(c),
        ("regex.replace", [a, b, c, Type::Int]) => is_string(a) && is_string(b) && is_string(c),
        // sets.* take (list, list)
        ("sets.contains" | "sets.equivalent" | "sets.intersects", [a, b]) => {
            is_list(a) && is_list(b)
        }
        // base64.encode(bytes) -> string ; base64.decode(string) -> bytes
        ("base64.encode", [Type::Bytes]) => true,
        ("base64.decode", [Type::String]) => true,
        // strings.quote(string) -> string
        ("strings.quote", [Type::String]) => true,
        // lists.range(int) -> list<int>
        ("lists.range", [Type::Int]) => true,
        // proto.hasExt(message, type<X>) -> bool — second arg must be a type.
        // proto.getExt has the same shape. We accept any message/abstract
        // shape on the first arg and require Type::Type or a checker
        // type value on the second.
        ("proto.hasExt" | "proto.getExt", [_, Type::Type(_)]) => true,
        // ip.isCanonical(string) -> bool
        ("ip.isCanonical", [Type::String]) => true,
        // optional.* are polymorphic constructors with fixed arity.
        ("optional.none", []) => true,
        ("optional.of" | "optional.ofNonZeroValue", [_]) => true,
        _ => false,
    }
}

fn is_math_extension_scalar_function(name: &str) -> bool {
    matches!(
        name,
        "math.abs"
            | "math.sign"
            | "math.ceil"
            | "math.floor"
            | "math.round"
            | "math.trunc"
            | "math.sqrt"
            | "math.isInf"
            | "math.isNaN"
            | "math.isFinite"
    )
}

fn standard_math_extension_scalar_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    let is_numeric = |ty: &Type| matches!(*ty, Type::Int | Type::Uint | Type::Double);
    match (name, unwrapped.as_slice()) {
        // math.abs / math.sign / math.sqrt accept any numeric scalar.
        ("math.abs" | "math.sign" | "math.sqrt", [a]) => is_numeric(a),
        // math.ceil / floor / round / trunc require double.
        ("math.ceil" | "math.floor" | "math.round" | "math.trunc", [Type::Double]) => true,
        // math.isInf / isNaN / isFinite require double.
        ("math.isInf" | "math.isNaN" | "math.isFinite", [Type::Double]) => true,
        _ => false,
    }
}

fn is_math_extension_bit_operation(name: &str) -> bool {
    matches!(
        name,
        "math.bitAnd"
            | "math.bitOr"
            | "math.bitXor"
            | "math.bitNot"
            | "math.bitShiftLeft"
            | "math.bitShiftRight"
    )
}

fn standard_math_extension_bit_operation_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    match (name, unwrapped.as_slice()) {
        ("math.bitNot", [a]) => matches!(a, Type::Int | Type::Uint),
        (
            "math.bitAnd" | "math.bitOr" | "math.bitXor",
            [Type::Int, Type::Int] | [Type::Uint, Type::Uint],
        ) => true,
        (
            "math.bitShiftLeft" | "math.bitShiftRight",
            [Type::Int, Type::Int] | [Type::Uint, Type::Int],
        ) => true,
        _ => false,
    }
}

fn is_lists_extension_receiver_method(name: &str) -> bool {
    // `reverse` is intentionally omitted because both strings and lists
    // ship a reverse method and the string overload is validated through
    // the string-receiver path; this list-only table would otherwise
    // reject `string.reverse()` calls.
    matches!(name, "slice" | "distinct" | "sort" | "flatten")
}

fn standard_lists_extension_receiver_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::List(_)) {
        return false;
    }
    let args = &actual_types[1..];
    let is_int_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::Int);
    match (name, args) {
        // slice(int, int) -> list<T>
        ("slice", [a, b]) => is_int_or_dyn(a) && is_int_or_dyn(b),
        // distinct() | sort() -> list<T>
        ("distinct" | "sort", []) => true,
        // flatten() | flatten(int) -> list<...>
        ("flatten", []) => true,
        ("flatten", [a]) => is_int_or_dyn(a),
        _ => false,
    }
}

fn standard_strings_extension_join_accepts_call(actual_types: &[Type]) -> bool {
    // list<string>.join() | list<string>.join(string) -> string
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    let receiver_is_string_list = matches!(
        receiver,
        Type::List(element) if matches!(element.as_ref(), Type::String | Type::Dyn | Type::TypeParam(_))
    );
    if !receiver_is_string_list {
        return false;
    }
    match &actual_types[1..] {
        [] => true,
        [arg] => accepts_gradual_static_type(arg) || matches!(arg, Type::String),
        _ => false,
    }
}

fn standard_strings_extension_string_arg_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    let args = &actual_types[1..];
    let is_string_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::String);
    let is_int_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::Int);
    match (name, args) {
        ("replace", [a, b]) => is_string_or_dyn(a) && is_string_or_dyn(b),
        ("replace", [a, b, c]) => is_string_or_dyn(a) && is_string_or_dyn(b) && is_int_or_dyn(c),
        ("split", [a]) => is_string_or_dyn(a),
        ("split", [a, b]) => is_string_or_dyn(a) && is_int_or_dyn(b),
        _ => false,
    }
}

fn standard_strings_extension_integer_arg_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    // Receiver-style call: types[0] is the receiver, rest are args.
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    let args = &actual_types[1..];
    match (name, args) {
        // charAt(int)
        ("charAt", [arg]) => accepts_gradual_static_type(arg) || matches!(arg, Type::Int),
        // substring(int) | substring(int, int)
        ("substring", [arg]) => accepts_gradual_static_type(arg) || matches!(arg, Type::Int),
        ("substring", [a, b]) => {
            (accepts_gradual_static_type(a) || matches!(a, Type::Int))
                && (accepts_gradual_static_type(b) || matches!(b, Type::Int))
        }
        // indexOf(string) | indexOf(string, int)
        // lastIndexOf(string) | lastIndexOf(string, int)
        ("indexOf" | "lastIndexOf", [a]) => {
            accepts_gradual_static_type(a) || matches!(a, Type::String)
        }
        ("indexOf" | "lastIndexOf", [a, b]) => {
            (accepts_gradual_static_type(a) || matches!(a, Type::String))
                && (accepts_gradual_static_type(b) || matches!(b, Type::Int))
        }
        _ => false,
    }
}

fn is_standard_time_accessor(name: &str) -> bool {
    matches!(
        name,
        "getDate"
            | "getDayOfMonth"
            | "getDayOfWeek"
            | "getDayOfYear"
            | "getFullYear"
            | "getMonth"
            | "getHours"
            | "getMinutes"
            | "getSeconds"
            | "getMilliseconds"
    )
}

fn standard_time_accessor_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    // Receiver-style time accessors take an optional timezone string. If the
    // receiver is gradual (dyn or a type parameter) the checker defers to
    // runtime dispatch.
    let receiver_dyn = actual_types
        .first()
        .is_some_and(accepts_gradual_static_type);
    if receiver_dyn {
        return true;
    }
    let timestamp_receiver = actual_types.first().is_some_and(is_timestamp_like_type);
    let duration_receiver = actual_types.first().is_some_and(is_duration_like_type);
    let duration_capable = matches!(
        name,
        "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds"
    );

    if !(timestamp_receiver || (duration_capable && duration_receiver)) {
        return false;
    }

    match actual_types.len() {
        // No argument: receiver only.
        1 => true,
        // One argument: timezone string. Duration-only accessors do not accept
        // a timezone argument.
        2 => {
            if !timestamp_receiver {
                return false;
            }
            let tz = &actual_types[1];
            accepts_gradual_static_type(tz) || matches!(tz, Type::String)
        }
        _ => false,
    }
}

fn standard_string_predicate_accepts_call(actual_types: &[Type]) -> bool {
    match actual_types {
        // Dynamic receivers preserve CEL's gradual-typing behavior. The
        // evaluator still validates the concrete method and argument shape once
        // the unknown receiver is resolved or propagated.
        [Type::Dyn | Type::TypeParam(_), ..] => true,
        [Type::String, argument] => accepts_static_string_argument(argument),
        _ => false,
    }
}

fn accepts_static_string_argument(ty: &Type) -> bool {
    matches!(ty, Type::Dyn | Type::TypeParam(_) | Type::String)
}

/// Accepts the global `matches(string, string) -> bool` overload
/// (`matches_string_string`). Both arguments must be string-like (or gradual),
/// mirroring the receiver predicate's argument rule.
fn standard_global_matches_accepts_call(actual_types: &[Type]) -> bool {
    match actual_types {
        [first, second] => {
            accepts_static_string_argument(first) && accepts_static_string_argument(second)
        }
        _ => false,
    }
}

fn standard_conversion_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let [actual] = actual_types else {
        return standard_conversion_result_type(name).map(|_| false);
    };
    if accepts_gradual_static_type(actual) {
        return standard_conversion_result_type(name).map(|_| true);
    }
    let accepts = match name {
        "bool" => matches!(actual, Type::Bool | Type::String),
        "bytes" => matches!(actual, Type::Bytes | Type::String),
        "double" => matches!(actual, Type::Double | Type::Int | Type::Uint | Type::String),
        "duration" => is_well_known_type(actual, "duration") || matches!(actual, Type::String),
        "int" => {
            matches!(actual, Type::Int | Type::Uint | Type::Double | Type::String)
                || is_well_known_type(actual, "timestamp")
                || is_well_known_type(actual, "duration")
        }
        "timestamp" => {
            is_well_known_type(actual, "timestamp") || matches!(actual, Type::Int | Type::String)
        }
        "uint" => matches!(actual, Type::Uint | Type::Int | Type::Double | Type::String),
        "string" => {
            matches!(
                actual,
                Type::String | Type::Bool | Type::Bytes | Type::Double | Type::Int | Type::Uint
            ) || is_well_known_type(actual, "timestamp")
                || is_well_known_type(actual, "duration")
                || is_network_ip_type(actual)
                || is_network_cidr_type(actual)
        }
        _ => return None,
    };
    Some(accepts)
}

pub(crate) fn accepts_gradual_static_type(ty: &Type) -> bool {
    matches!(ty, Type::Dyn | Type::TypeParam(_))
}

pub(crate) fn no_matching_overload_error(name: &str, actual_types: &[Type]) -> ErrorSet {
    ErrorSet::check(format!(
        "found no matching overload for '{name}' applied to '({})'",
        format_declared_call_arg_types(actual_types)
    ))
}

pub(crate) fn declared_function_has_matching_overload(
    decl: &crate::decls::FunctionDecl,
    actual_types: &[Type],
    receiver: bool,
) -> bool {
    use std::collections::BTreeMap;
    decl.overloads().iter().any(|overload| {
        if overload.is_instance_function() != receiver
            || overload.params().len() != actual_types.len()
        {
            return false;
        }
        let mut substitutions = BTreeMap::new();
        overload
            .params()
            .iter()
            .zip(actual_types)
            .all(|(expected, actual)| {
                super::unify::match_declared_type(expected, actual, &mut substitutions)
            })
    })
}

pub(crate) fn format_declared_call_arg_types(actual_types: &[Type]) -> String {
    actual_types
        .iter()
        .map(format_declared_type)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn format_declared_type(value: &Type) -> String {
    match value {
        Type::Dyn | Type::TypeParam(_) => "dyn".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::Int => "int".to_owned(),
        Type::Uint => "uint".to_owned(),
        Type::Double => "double".to_owned(),
        Type::String => "string".to_owned(),
        Type::Bytes => "bytes".to_owned(),
        Type::Null => "null_type".to_owned(),
        Type::List(element) => format!("list<{}>", format_declared_type(element)),
        Type::Map(key, value) => format!(
            "map<{},{}>",
            format_declared_type(key),
            format_declared_type(value)
        ),
        Type::Type(inner) => format!("type<{}>", format_declared_type(inner)),
        Type::Wrapper(inner) => format!("wrapper<{}>", format_declared_type(inner)),
        Type::WellKnown(name) => name.clone(),
        Type::Message(name) => format!("message<{name}>"),
        Type::Abstract { name, parameters } => {
            let parameters = parameters
                .iter()
                .map(format_declared_type)
                .collect::<Vec<_>>()
                .join(",");
            format!("abstract<{name}:{parameters}>")
        }
    }
}
