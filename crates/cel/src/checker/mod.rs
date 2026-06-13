//! Static type-checker for CEL expressions.
//!
//! This module contains the type-inference and validation passes that operate
//! on a parsed [`crate::ast::Expr`] tree before it is wrapped in a
//! [`crate::CheckedAst`].  The public surface of the checker is deliberately
//! narrow; everything in here is `pub(crate)` or private, and the higher-level
//! entry points live on [`crate::Env`].

mod depth;
mod infer;
mod overloads;
mod unify;
mod validate;

// Re-export the items that the rest of the crate (lib.rs, decls.rs) reference
// directly through `crate::` paths so the module split is transparent to
// callers.
pub(crate) use depth::validate_checker_ast_depth;
pub use depth::MAX_CHECKER_AST_DEPTH;
pub(crate) use infer::{
    canonical_json_field_name, canonical_json_select_field_name, finalize_inferred_type,
    infer_type, qualify_type_name,
};
pub(crate) use unify::{infer_value_type, match_declared_type};
pub(crate) use validate::{
    validate_declared_function_calls, validate_message_literal_fields,
    validate_static_cross_type_numeric_comparisons,
};
