//! First-class standard-library subsetting and per-extension opt-in.
//!
//! By default a CEL [`Env`](crate::Env) exposes the full standard library plus
//! every built-in extension group, matching cel-go's default environment. This
//! module lets an embedder narrow that surface in two independent ways:
//!
//! * **Standard-library subsetting** ([`StdLibSubset`]) — include or exclude
//!   individual standard functions and operators, mirroring cel-go's
//!   `cel.StdLib(cel.IncludeFunctions(...))` / `cel.ExcludeFunctions(...)`
//!   `LibrarySubset` configuration.
//! * **Per-extension opt-in** ([`Extension`]) — enable extension groups one at a
//!   time instead of all-at-once, mirroring cel-go's `ext.Strings()`,
//!   `ext.Math()`, etc.
//!
//! # Security
//!
//! These knobs let a deployment expose a **minimal function surface** to
//! untrusted expressions. An expression that references a function or extension
//! the environment does not expose fails *static checking* with a clear
//! `found no matching overload` / undeclared-reference diagnostic, before any
//! evaluation occurs — so untrusted input cannot reach a disabled builtin.
//!
//! The default ([`LibrarySelection::default`]) keeps every standard function and
//! every extension available, so existing environments and the conformance
//! corpus are unaffected.

use std::collections::BTreeSet;

/// A built-in CEL extension group that can be enabled independently.
///
/// In the default environment every group is available. Calling
/// [`EnvBuilder::with_extension`](crate::EnvBuilder::with_extension) switches the
/// environment into explicit opt-in mode, after which **only** the named groups
/// (plus the standard library) are exposed to the checker.
///
/// The groups mirror the promoted cel-go / cel-spec extension libraries
/// (`ext.Strings()`, `ext.Math()`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Extension {
    /// String helpers: `charAt`, `indexOf`, `lastIndexOf`, `substring`,
    /// `replace`, `split`, `join`, `format`, `lowerAscii`, `upperAscii`, `trim`,
    /// `reverse`, and `strings.quote`.
    Strings,
    /// Numeric helpers under the `math.` namespace: `math.abs`, `math.sign`,
    /// `math.ceil`/`floor`/`round`/`trunc`, `math.sqrt`, `math.isInf`/`isNaN`/
    /// `isFinite`, and the `math.bit*` family.
    Math,
    /// List helpers: `slice`, `distinct`, `sort`, `flatten`, `reverse`, `first`,
    /// `last`, `unwrapOpt`, and `lists.range`.
    Lists,
    /// Set helpers under the `sets.` namespace: `sets.contains`,
    /// `sets.equivalent`, `sets.intersects`.
    Sets,
    /// Encoder helpers under the `base64.` namespace: `base64.encode`,
    /// `base64.decode`.
    Encoders,
    /// Regular-expression helpers under the `regex.` namespace: `regex.extract`,
    /// `regex.extractAll`, `regex.replace`.
    Regex,
    /// Protobuf extension-field helpers: `proto.hasExt`, `proto.getExt`.
    Protos,
    /// Optional-value constructors under the `optional.` namespace:
    /// `optional.of`, `optional.ofNonZeroValue`, `optional.none`.
    Optional,
    /// Network helpers: IP/CIDR predicates such as `ip.isCanonical`.
    Network,
}

impl Extension {
    /// Every extension group, in declaration order.
    ///
    /// Used to materialize the "all extensions on" default and to iterate over
    /// the full set of groups in tests and tooling.
    pub const ALL: &'static [Extension] = &[
        Extension::Strings,
        Extension::Math,
        Extension::Lists,
        Extension::Sets,
        Extension::Encoders,
        Extension::Regex,
        Extension::Protos,
        Extension::Optional,
        Extension::Network,
    ];

    /// Returns the stable lowercase identifier for this group (for example
    /// `"strings"`), matching the cel-go extension library name.
    pub fn name(self) -> &'static str {
        match self {
            Extension::Strings => "strings",
            Extension::Math => "math",
            Extension::Lists => "lists",
            Extension::Sets => "sets",
            Extension::Encoders => "encoders",
            Extension::Regex => "regex",
            Extension::Protos => "protos",
            Extension::Optional => "optional",
            Extension::Network => "network",
        }
    }
}

/// A subset of the CEL standard library expressed as an include or exclude list
/// of function names.
///
/// This mirrors cel-go's `LibrarySubset`: a subset is configured in **one**
/// direction at a time. Use [`StdLibSubset::including`] to expose only the named
/// functions (an allow-list — the most restrictive, security-friendly shape) or
/// [`StdLibSubset::excluding`] to expose everything except the named functions
/// (a deny-list).
///
/// Function names are the canonical CEL names used in checked expressions:
/// operators use their underscore-delimited spellings (`"_+_"`, `"_==_"`,
/// `"@in"`, `"_[_]"`, `"!_"`, `"-_"`, `"_?_:_"`), while named functions use their
/// source spelling (`"size"`, `"contains"`, `"int"`, `"timestamp"`, the
/// `getX` time accessors, …).
///
/// A subset constrains only the **standard library**. Extension functions are
/// governed separately by [`Extension`] opt-in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StdLibSubset {
    mode: SubsetMode,
    functions: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SubsetMode {
    /// No restriction beyond the default standard library.
    #[default]
    Unrestricted,
    /// Only the listed functions are exposed.
    Include,
    /// Every standard function except the listed ones is exposed.
    Exclude,
}

impl StdLibSubset {
    /// Builds an allow-list subset exposing **only** the named standard
    /// functions. Any standard function not named here fails static checking.
    ///
    /// This is the security-minded shape: an expression can only call the
    /// functions explicitly allowed.
    pub fn including<I, S>(functions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            mode: SubsetMode::Include,
            functions: functions.into_iter().map(Into::into).collect(),
        }
    }

    /// Builds a deny-list subset exposing every standard function **except** the
    /// named ones. Each named function fails static checking; everything else
    /// remains available.
    pub fn excluding<I, S>(functions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            mode: SubsetMode::Exclude,
            functions: functions.into_iter().map(Into::into).collect(),
        }
    }

    /// Returns whether the standard function `name` is exposed under this subset.
    pub fn allows_function(&self, name: &str) -> bool {
        match self.mode {
            SubsetMode::Unrestricted => true,
            SubsetMode::Include => self.functions.contains(name),
            SubsetMode::Exclude => !self.functions.contains(name),
        }
    }
}

/// The set of standard-library and extension functions an environment exposes.
///
/// Stored on every [`Env`](crate::Env). The [`Default`] selection — the one a
/// plain [`Env::default`](crate::Env::default) or
/// [`Env::builder`](crate::Env::builder) starts from — exposes the **entire**
/// standard library and **all** extension groups, so the public behavior of an
/// environment that never calls the subsetting builders is unchanged.
///
/// Two orthogonal restrictions are tracked:
///
/// * A standard-library [`StdLibSubset`] (`None` means the full stdlib).
/// * Extension availability: either all groups (the default) or an explicit
///   opt-in set built up by [`EnvBuilder::with_extension`](crate::EnvBuilder::with_extension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySelection {
    stdlib: Option<StdLibSubset>,
    extensions: ExtensionSelection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExtensionSelection {
    /// Every extension group is available (the default).
    All,
    /// Only the listed groups are available.
    Only(BTreeSet<Extension>),
}

impl Default for LibrarySelection {
    fn default() -> Self {
        Self {
            stdlib: None,
            extensions: ExtensionSelection::All,
        }
    }
}

impl LibrarySelection {
    /// Replaces the standard-library subset.
    pub(crate) fn set_stdlib_subset(&mut self, subset: StdLibSubset) {
        self.stdlib = Some(subset);
    }

    /// Switches into explicit extension opt-in mode (if not already) and enables
    /// `extension`.
    pub(crate) fn enable_extension(&mut self, extension: Extension) {
        match &mut self.extensions {
            ExtensionSelection::All => {
                let mut set = BTreeSet::new();
                set.insert(extension);
                self.extensions = ExtensionSelection::Only(set);
            }
            ExtensionSelection::Only(set) => {
                set.insert(extension);
            }
        }
    }

    /// Returns whether the standard function `name` is exposed.
    pub(crate) fn allows_standard_function(&self, name: &str) -> bool {
        self.stdlib
            .as_ref()
            .map_or(true, |subset| subset.allows_function(name))
    }

    /// Returns whether extension group `extension` is exposed.
    pub(crate) fn allows_extension(&self, extension: Extension) -> bool {
        match &self.extensions {
            ExtensionSelection::All => true,
            ExtensionSelection::Only(set) => set.contains(&extension),
        }
    }

    /// Returns whether this selection imposes any restriction at all. When
    /// `false`, the checker can skip the per-call availability walk entirely,
    /// keeping the default (full-library) path identical to before.
    pub(crate) fn is_unrestricted(&self) -> bool {
        self.stdlib.is_none() && matches!(self.extensions, ExtensionSelection::All)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_selection_is_unrestricted() {
        let selection = LibrarySelection::default();
        assert!(selection.is_unrestricted());
        assert!(selection.allows_standard_function("size"));
        for extension in Extension::ALL {
            assert!(selection.allows_extension(*extension));
        }
    }

    #[test]
    fn include_subset_allows_only_named_functions() {
        let subset = StdLibSubset::including(["size", "_+_"]);
        assert!(subset.allows_function("size"));
        assert!(subset.allows_function("_+_"));
        assert!(!subset.allows_function("contains"));
        assert!(!subset.allows_function("_-_"));
    }

    #[test]
    fn exclude_subset_rejects_only_named_functions() {
        let subset = StdLibSubset::excluding(["contains"]);
        assert!(!subset.allows_function("contains"));
        assert!(subset.allows_function("size"));
        assert!(subset.allows_function("_+_"));
    }

    #[test]
    fn enabling_one_extension_disables_the_rest() {
        let mut selection = LibrarySelection::default();
        selection.enable_extension(Extension::Strings);
        assert!(!selection.is_unrestricted());
        assert!(selection.allows_extension(Extension::Strings));
        assert!(!selection.allows_extension(Extension::Math));
        selection.enable_extension(Extension::Math);
        assert!(selection.allows_extension(Extension::Math));
    }

    #[test]
    fn extension_names_are_stable() {
        assert_eq!(Extension::Strings.name(), "strings");
        assert_eq!(Extension::Math.name(), "math");
        assert_eq!(Extension::Network.name(), "network");
        assert_eq!(Extension::ALL.len(), 9);
    }
}
