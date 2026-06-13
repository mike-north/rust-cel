//! Type unification, type-parameter instantiation, and value-type inference.
//!
//! These helpers are used by the type-inference pass ([`super::infer`]) and
//! also by [`crate::decls`] for overload matching at check time.

use std::collections::BTreeMap;

use crate::types::Type;
use crate::value::Value;

use super::infer::{network_cidr_type, network_ip_type, optional_type};

/// Returns `true` when `a` and `b` are the two syntactic forms of the same
/// well-known timestamp or duration type:
/// - `WellKnown("timestamp")` ≡ `Message("google.protobuf.Timestamp")`
/// - `WellKnown("duration")`  ≡ `Message("google.protobuf.Duration")`
///
/// The check is symmetric: either argument may be the `WellKnown` or the
/// `Message` form, and the comparison holds in both directions.
pub(crate) fn are_equivalent_wkt_forms(a: &Type, b: &Type) -> bool {
    (is_timestamp_like_type(a) && is_timestamp_like_type(b))
        || (is_duration_like_type(a) && is_duration_like_type(b))
}

pub(crate) fn is_timestamp_like_type(value: &Type) -> bool {
    is_well_known_type(value, "timestamp")
        || matches!(value, Type::Message(name) if name == "google.protobuf.Timestamp")
}

pub(crate) fn is_duration_like_type(value: &Type) -> bool {
    is_well_known_type(value, "duration")
        || matches!(value, Type::Message(name) if name == "google.protobuf.Duration")
}

pub(crate) fn is_well_known_type(value: &Type, name: &str) -> bool {
    matches!(value, Type::WellKnown(actual) if actual == name)
}

pub(crate) fn is_nullable_type(value: &Type) -> bool {
    matches!(
        value,
        Type::Abstract { .. } | Type::Message(_) | Type::Wrapper(_) | Type::WellKnown(_)
    )
}

pub(crate) fn match_declared_type(
    expected: &Type,
    actual: &Type,
    substitutions: &mut BTreeMap<String, Type>,
) -> bool {
    if let Type::TypeParam(name) = expected {
        // A declared type parameter binds to the actual type on first contact
        // and must AGREE with that binding on every later occurrence within the
        // same call. Earlier revisions bound via `unify_type`, which widens a
        // genuine `int` vs `string` conflict to `dyn` and always accepted the
        // call — silently masking ill-typed generic calls that cel-go rejects.
        //
        // `unify_param_binding` instead returns `None` when two concrete
        // bindings genuinely conflict, so the overload no longer matches. `dyn`
        // (and unresolved checker-internal type parameters) still unify with any
        // binding, preserving CEL's gradual-typing permissiveness.
        let next = match substitutions.remove(name) {
            Some(existing) => match unify_param_binding(&existing, actual) {
                Some(bound) => bound,
                None => {
                    // Restore the prior binding so a sibling overload candidate
                    // (matched with a fresh substitution map) is unaffected, then
                    // report the conflict as a non-match.
                    substitutions.insert(name.clone(), existing);
                    return false;
                }
            },
            None => actual.clone(),
        };
        substitutions.insert(name.clone(), next);
        return true;
    }

    // Empty aggregate literals and unresolved comprehension-local values carry
    // checker-internal type parameters. They should not produce a no-overload
    // diagnostic when a concrete declared parameter can still constrain them.
    if expected == actual
        || matches!(expected, Type::Dyn)
        || matches!(actual, Type::Dyn | Type::TypeParam(_))
    {
        return true;
    }

    match (expected, actual) {
        (Type::List(expected), Type::List(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        (Type::Map(expected_key, expected_value), Type::Map(actual_key, actual_value)) => {
            match_declared_type(expected_key, actual_key, substitutions)
                && match_declared_type(expected_value, actual_value, substitutions)
        }
        (Type::Type(expected), Type::Type(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        (Type::Wrapper(expected), Type::Wrapper(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        // CEL wrappers are nullable around primitive payloads, so declared
        // wrapper parameters can accept either the boxed primitive or null.
        (Type::Wrapper(expected), actual) if expected.as_ref() == actual => true,
        (expected, Type::Null) if is_nullable_type(expected) => true,
        (
            Type::Abstract {
                name: expected_name,
                parameters: expected_params,
            },
            Type::Abstract {
                name: actual_name,
                parameters: actual_params,
            },
        ) if expected_name == actual_name && expected_params.len() == actual_params.len() => {
            expected_params
                .iter()
                .zip(actual_params)
                .all(|(expected, actual)| match_declared_type(expected, actual, substitutions))
        }
        // Well-known types appear in two forms depending on whether the checker
        // resolved them from a WellKnownType proto enum (`WellKnown("timestamp")`)
        // or from a fully-qualified message name (`Message("google.protobuf.Timestamp")`).
        // Treat both forms as equivalent so that registry overloads declared with
        // the `WellKnown` form also match `Message`-form actuals (and vice versa).
        (expected, actual) if are_equivalent_wkt_forms(expected, actual) => true,
        _ => false,
    }
}

/// Reconciles an existing type-parameter binding with a later occurrence's
/// actual type, returning the agreed binding or `None` when the two genuinely
/// conflict.
///
/// This is the "meet" used for type-parameter agreement during overload
/// matching, and is deliberately distinct from [`unify_type`] (the "join" used
/// for homogeneous-aggregate inference, which widens unrelated types to `dyn`).
/// Here, two *different concrete* types are a hard conflict — that is what makes
/// `fn pair(A, A) -> A` reject `pair(1, 'x')`. The only widening permitted is
/// CEL's gradual-typing escape hatch: `dyn` (and unresolved checker-internal
/// type parameters such as the element type of an empty list literal) agree
/// with any binding.
fn unify_param_binding(existing: &Type, actual: &Type) -> Option<Type> {
    if existing == actual {
        return Some(existing.clone());
    }
    match (existing, actual) {
        // Gradual typing: a `dyn` occurrence neither refines nor conflicts with
        // a concrete binding. Once any occurrence is `dyn`, the parameter can no
        // longer be proven monomorphic, so the binding collapses to `dyn`. This
        // keeps the checker sound for dynamic values without over-rejecting.
        (Type::Dyn, _) | (_, Type::Dyn) => Some(Type::Dyn),
        // Unresolved checker-internal type parameters (empty-aggregate element
        // types, `optional.none` payloads) carry no constraint of their own;
        // defer to the other side's binding.
        (Type::TypeParam(_), other) | (other, Type::TypeParam(_)) => Some(other.clone()),
        // Structured types agree only when their components agree. Reconstruct
        // the binding from the reconciled component bindings.
        (Type::List(existing), Type::List(actual)) => {
            unify_param_binding(existing, actual).map(|inner| Type::List(Box::new(inner)))
        }
        (Type::Map(existing_key, existing_value), Type::Map(actual_key, actual_value)) => {
            let key = unify_param_binding(existing_key, actual_key)?;
            let value = unify_param_binding(existing_value, actual_value)?;
            Some(Type::Map(Box::new(key), Box::new(value)))
        }
        (Type::Type(existing), Type::Type(actual)) => {
            unify_param_binding(existing, actual).map(|inner| Type::Type(Box::new(inner)))
        }
        (Type::Wrapper(existing), Type::Wrapper(actual)) => {
            unify_param_binding(existing, actual).map(|inner| Type::Wrapper(Box::new(inner)))
        }
        (
            Type::Abstract {
                name: existing_name,
                parameters: existing_params,
            },
            Type::Abstract {
                name: actual_name,
                parameters: actual_params,
            },
        ) if existing_name == actual_name && existing_params.len() == actual_params.len() => {
            let parameters = existing_params
                .iter()
                .zip(actual_params)
                .map(|(existing, actual)| unify_param_binding(existing, actual))
                .collect::<Option<Vec<_>>>()?;
            Some(Type::Abstract {
                name: existing_name.clone(),
                parameters,
            })
        }
        // A wrapped primitive and its boxed wrapper agree on the wider wrapper
        // type, mirroring `match_declared_type`'s nullable-wrapper handling.
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner))
            if inner.as_ref() == other =>
        {
            Some(Type::Wrapper(inner.clone()))
        }
        // Null agrees with any nullable binding (wrappers, messages, well-known,
        // abstract types), keeping the nullable type as the binding.
        (Type::Null, other) | (other, Type::Null) if is_nullable_type(other) => Some(other.clone()),
        // The two syntactic forms of a well-known timestamp/duration type are
        // equivalent; keep the existing form as the binding.
        (existing, actual) if are_equivalent_wkt_forms(existing, actual) => Some(existing.clone()),
        // Two distinct concrete types are a genuine conflict — the call binds the
        // parameter to incompatible types and must not type-check.
        _ => None,
    }
}

pub(crate) fn instantiate_type(value: &Type, substitutions: &BTreeMap<String, Type>) -> Type {
    match value {
        Type::TypeParam(name) => substitutions
            .get(name)
            .cloned()
            .unwrap_or_else(|| Type::TypeParam(name.clone())),
        Type::List(element) => Type::List(Box::new(instantiate_type(element, substitutions))),
        Type::Map(key, value) => Type::Map(
            Box::new(instantiate_type(key, substitutions)),
            Box::new(instantiate_type(value, substitutions)),
        ),
        Type::Type(inner) => Type::Type(Box::new(instantiate_type(inner, substitutions))),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(instantiate_type(inner, substitutions))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name: name.clone(),
            parameters: parameters
                .iter()
                .map(|parameter| instantiate_type(parameter, substitutions))
                .collect(),
        },
        other => other.clone(),
    }
}

pub(crate) fn infer_value_type(value: &Value) -> Type {
    match value {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Uint(_) => Type::Uint,
        Value::Double(_) => Type::Double,
        Value::String(_) => Type::String,
        Value::Bytes(_) => Type::Bytes,
        Value::Enum { .. } => Type::Int,
        Value::List(values) if values.is_empty() => {
            Type::List(Box::new(Type::TypeParam("_empty_list".to_owned())))
        }
        Value::List(values) => Type::List(Box::new(infer_homogeneous_type(
            values.iter().map(infer_value_type),
        ))),
        Value::Map(entries) => Type::Map(
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(key, _)| infer_value_type(key)),
            )),
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(_, value)| infer_value_type(value)),
            )),
        ),
        Value::Object { type_name, .. } => Type::Message(type_name.clone()),
        Value::Timestamp { .. } => Type::WellKnown("timestamp".to_owned()),
        Value::Duration { .. } => Type::WellKnown("duration".to_owned()),
        Value::Ip(_) => network_ip_type(),
        Value::Cidr(_) => network_cidr_type(),
        Value::Optional(Some(value)) => optional_type(infer_value_type(value)),
        Value::Optional(None) => optional_type(Type::TypeParam("_optional_none".to_owned())),
        Value::Type(_) => Type::Type(Box::new(Type::Dyn)),
    }
}

pub(crate) fn infer_homogeneous_type(types: impl IntoIterator<Item = Type>) -> Type {
    types.into_iter().reduce(unify_type).unwrap_or(Type::Dyn)
}

pub(crate) fn unify_type(left: Type, right: Type) -> Type {
    if left == right {
        return left;
    }
    match (left, right) {
        (Type::TypeParam(_), other) | (other, Type::TypeParam(_)) => other,
        (Type::List(left), Type::List(right)) => Type::List(Box::new(unify_type(*left, *right))),
        (Type::Map(left_key, left_value), Type::Map(right_key, right_value)) => Type::Map(
            Box::new(unify_type(*left_key, *right_key)),
            Box::new(unify_type(*left_value, *right_value)),
        ),
        (Type::Type(left), Type::Type(right)) => {
            let inner = unify_type(*left, *right);
            if inner == Type::Dyn {
                Type::Dyn
            } else {
                Type::Type(Box::new(inner))
            }
        }
        (Type::Wrapper(left), Type::Wrapper(right)) => {
            let inner = unify_type(*left, *right);
            if inner == Type::Dyn {
                Type::Dyn
            } else {
                Type::Wrapper(Box::new(inner))
            }
        }
        // CEL wrapper types are nullable unions around primitive payloads. In
        // aggregate and ternary inference, combining a wrapper with its
        // primitive payload preserves the wider wrapper type.
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner)) if *inner == other => {
            Type::Wrapper(inner)
        }
        (
            Type::Abstract {
                name: left_name,
                parameters: left_params,
            },
            Type::Abstract {
                name: right_name,
                parameters: right_params,
            },
        ) if left_name == right_name && left_params.len() == right_params.len() => Type::Abstract {
            name: left_name,
            parameters: left_params
                .into_iter()
                .zip(right_params)
                .map(|(left, right)| unify_type(left, right))
                .collect(),
        },
        (Type::Null, other) if is_nullable_type(&other) => other,
        (other, Type::Null) if is_nullable_type(&other) => other,
        (Type::Dyn, _) | (_, Type::Dyn) => Type::Dyn,
        _ => Type::Dyn,
    }
}
