//! Public CEL type-system value types: the [`Type`] model, [`UnknownSet`],
//! and the [`AttributePattern`]/[`AttributeQualifier`] partial-activation
//! pattern types.

/// CEL type model used by the public API.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Type {
    /// CEL dynamic type.
    Dyn,
    /// CEL boolean type.
    Bool,
    /// CEL signed integer type.
    Int,
    /// CEL unsigned integer type.
    Uint,
    /// CEL double-precision floating-point type.
    Double,
    /// CEL string type.
    String,
    /// CEL bytes type.
    Bytes,
    /// CEL list type.
    List(Box<Type>),
    /// CEL map type.
    Map(Box<Type>, Box<Type>),
    /// CEL null type.
    Null,
    /// CEL type value with the target type carried by checked AST metadata.
    Type(Box<Type>),
    /// CEL protobuf wrapper type, represented by its wrapped primitive type.
    Wrapper(Box<Type>),
    /// CEL well-known protobuf type, represented by CEL's canonical
    /// well-known type name such as `duration` or `timestamp`.
    WellKnown(String),
    /// CEL protobuf message type, represented by its fully-qualified type
    /// name until descriptor-backed type metadata is available.
    Message(String),
    /// CEL abstract type with type parameters, such as `optional_type<int>`.
    Abstract {
        /// Abstract type name.
        name: String,
        /// Concrete or flexible type parameters.
        parameters: Vec<Type>,
    },
    /// Checker-internal flexible type parameter. Public checked output
    /// finalizes unresolved parameters to `Dyn`.
    TypeParam(String),
}

/// Expression ids that evaluated to unknown.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnknownSet {
    expr_ids: Vec<i64>,
}

impl UnknownSet {
    /// Builds an unknown set from expression ids.
    pub fn new(mut expr_ids: Vec<i64>) -> Self {
        expr_ids.sort_unstable();
        expr_ids.dedup();
        Self { expr_ids }
    }

    /// Returns expression ids associated with the unknown result.
    pub fn expr_ids(&self) -> &[i64] {
        &self.expr_ids
    }
}

/// A CEL attribute pattern used to mark partial activation inputs unknown.
///
/// CEL reference implementations let embedders say that an attribute such as
/// `request.auth.claims.email` is unknown even when other request fields are
/// present. Patterns overlap an evaluated attribute when they have the same
/// root and every shared qualifier matches. Wildcard qualifiers match any
/// single select or index qualifier, and integer/unsigned integer qualifier
/// comparisons use CEL numeric equality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributePattern {
    root: String,
    qualifiers: Vec<AttributeQualifier>,
}

impl AttributePattern {
    /// Creates a pattern rooted at a CEL variable name.
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            qualifiers: Vec::new(),
        }
    }

    /// Adds a string field or string-key qualifier to the pattern.
    pub fn qual_string(mut self, qualifier: impl Into<String>) -> Self {
        self.qualifiers
            .push(AttributeQualifier::String(qualifier.into()));
        self
    }

    /// Adds a signed integer index qualifier to the pattern.
    pub fn qual_int(mut self, qualifier: i64) -> Self {
        self.qualifiers.push(AttributeQualifier::Int(qualifier));
        self
    }

    /// Adds an unsigned integer index qualifier to the pattern.
    pub fn qual_uint(mut self, qualifier: u64) -> Self {
        self.qualifiers.push(AttributeQualifier::Uint(qualifier));
        self
    }

    /// Adds a boolean index qualifier to the pattern.
    pub fn qual_bool(mut self, qualifier: bool) -> Self {
        self.qualifiers.push(AttributeQualifier::Bool(qualifier));
        self
    }

    /// Adds a single-qualifier wildcard to the pattern.
    pub fn wildcard(mut self) -> Self {
        self.qualifiers.push(AttributeQualifier::Wildcard);
        self
    }

    /// Returns the root variable name.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Returns the ordered attribute qualifiers after the root.
    pub fn qualifiers(&self) -> &[AttributeQualifier] {
        &self.qualifiers
    }

    /// Returns true when this pattern overlaps an evaluated attribute path.
    pub fn overlaps_attribute(&self, root: &str, qualifiers: &[AttributeQualifier]) -> bool {
        if self.root != root {
            return false;
        }
        self.qualifiers
            .iter()
            .zip(qualifiers)
            .all(attribute_qualifier_matches)
    }
}

fn attribute_qualifier_matches(pattern: (&AttributeQualifier, &AttributeQualifier)) -> bool {
    match pattern {
        (AttributeQualifier::Wildcard, _) => true,
        (AttributeQualifier::Int(left), AttributeQualifier::Uint(right)) => {
            *left >= 0 && *left as u64 == *right
        }
        (AttributeQualifier::Uint(left), AttributeQualifier::Int(right)) => {
            *right >= 0 && *left == *right as u64
        }
        (left, right) => left == right,
    }
}

/// One qualifier in an [`AttributePattern`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeQualifier {
    /// String field selection or string-key map/list index.
    String(String),
    /// Signed integer index.
    Int(i64),
    /// Unsigned integer index.
    Uint(u64),
    /// Boolean index.
    Bool(bool),
    /// Wildcard matching any single qualifier.
    Wildcard,
}
