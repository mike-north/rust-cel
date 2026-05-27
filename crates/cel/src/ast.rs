//! Internal expression tree shared by the parser and evaluator.
//!
//! The AST intentionally stays private to the crate until the parser/checker
//! protobuf conversion surfaces are designed around conformance requirements.

use crate::Value;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Literal(Value),
    Ident(String),
    AbsoluteIdent(String),
    List(Vec<Expr>),
    // Internal marker for CEL's optional list element syntax, `?expr`.
    // The evaluator unwraps present optionals and omits absent ones while
    // evaluating list literals.
    OptionalListElement(Box<Expr>),
    Map(Vec<(Expr, Expr)>),
    // Internal marker for CEL's optional map entry syntax, `{?key: value}`.
    // The marker belongs to the whole entry; the evaluator uses it to omit
    // entries whose value expression evaluates to optional.none().
    OptionalMapEntryKey(Box<Expr>),
    // Message literals are currently descriptor-free: they preserve the type
    // name and explicit field initializers so evaluator slices can prove CEL
    // grammar and field-selection behavior before protobuf descriptors land.
    Message {
        type_name: String,
        fields: Vec<(String, Expr)>,
    },
    // Internal marker for CEL's optional message field syntax,
    // `Type{?field: value}`. Present optionals initialize the field with their
    // unwrapped value; absent optionals omit the field.
    OptionalMessageField(Box<Expr>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Conditional {
        condition: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    // Internal marker for CEL's optional index syntax, `target[?index]`.
    OptionalIndexSelector(Box<Expr>),
    Select {
        target: Box<Expr>,
        field: String,
    },
    // CEL optional field selection syntax, `target.?field`, returns an
    // optional value instead of failing when the field is absent.
    OptionalSelect {
        target: Box<Expr>,
        field: String,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
    ReceiverCall {
        target: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}
