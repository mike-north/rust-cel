use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use cel::{
    Activation, Env, FunctionDecl, FunctionOverload, MapValue, ProtoEnumConstant,
    ProtoEnumSemantics, Type, UnknownSet, Value,
};
use protobuf::descriptor::{
    field_descriptor_proto, DescriptorProto, EnumDescriptorProto, FieldDescriptorProto,
    FileDescriptorSet,
};
use protobuf::well_known_types::any::Any as PbAny;
use protobuf::well_known_types::struct_::{
    value as pb_struct_value, ListValue as PbListValue, NullValue, Struct as PbStruct,
    Value as PbJsonValue,
};
use protobuf::Message;
use thiserror::Error;

use crate::matcher::{ConformanceValue, ExpectedResult, TypedExpectedResult};
use crate::pb;

/// Relative path to the upstream simple conformance corpus.
pub const SIMPLE_TESTDATA_DIR: &str = "third_party/cel-spec/tests/simple/testdata";
/// Relative path to rust-cel's mined suite-format conformance corpus.
pub const SUITE_TESTDATA_DIR: &str = "conformance/suite/testdata";

/// Errors produced while loading the vendored CEL conformance corpus.
#[derive(Debug, Error)]
pub enum CorpusError {
    /// The corpus directory or a textproto file could not be read.
    #[error("failed to read {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// A required `name` field was missing.
    #[error("{path} does not contain a top-level name")]
    MissingFileName {
        /// File with the missing name.
        path: PathBuf,
    },
    /// A textproto fixture could not be decoded with the generated bindings.
    #[error("failed to parse {path}: {message}")]
    ParseTextproto {
        /// File that failed to parse.
        path: PathBuf,
        /// Parser diagnostic from `rust-protobuf`.
        message: String,
    },
    /// A test appeared before a section name was parsed.
    #[error("{path} contains test {test_name:?} before a section name")]
    MissingSectionName {
        /// File with the malformed case.
        path: PathBuf,
        /// Parsed test name.
        test_name: String,
    },
    /// A test appeared before the file name was parsed.
    #[error("{path} contains test {test_name:?} before a file name")]
    MissingParentFileName {
        /// File with the malformed case.
        path: PathBuf,
        /// Parsed test name.
        test_name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    Section { name_seen: bool },
    Test { name_seen: bool },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnumValueMode {
    LegacyInt,
    Strong,
}

fn enum_value_mode_for_section(section: &str) -> EnumValueMode {
    if section.starts_with("strong_") {
        EnumValueMode::Strong
    } else {
        EnumValueMode::LegacyInt
    }
}

/// Complete loaded conformance corpus.
#[derive(Debug, Clone)]
pub struct Corpus {
    /// Parsed upstream and mined conformance test files.
    pub test_files: Vec<SimpleTestFile>,
}

impl Corpus {
    /// Iterates stable `file/section/test` case identifiers.
    pub fn case_ids(&self) -> impl Iterator<Item = String> + '_ {
        self.test_files.iter().flat_map(|file| {
            file.sections
                .iter()
                .flat_map(|section| section.tests.iter().map(|test| test.id.clone()))
        })
    }

    /// Returns the number of test cases in the corpus.
    pub fn case_count(&self) -> usize {
        self.test_files
            .iter()
            .map(|file| {
                file.sections
                    .iter()
                    .map(|section| section.tests.len())
                    .sum::<usize>()
            })
            .sum()
    }
}

/// Parsed upstream `SimpleTestFile` metadata needed for audit and dispatch.
#[derive(Debug, Clone)]
pub struct SimpleTestFile {
    /// Upstream file name from the textproto payload.
    pub name: String,
    /// Path to the vendored textproto file relative to the workspace root.
    pub source: PathBuf,
    /// Sections contained by the file.
    pub sections: Vec<SimpleTestSection>,
}

/// Parsed upstream section metadata.
#[derive(Debug, Clone)]
pub struct SimpleTestSection {
    /// Section name from the textproto payload.
    pub name: String,
    /// Test cases contained by the section.
    pub tests: Vec<SimpleTestCase>,
}

/// Parsed upstream test case metadata.
#[derive(Debug, Clone)]
pub struct SimpleTestCase {
    /// Stable `file/section/test` identifier.
    pub id: String,
    /// Test name from the textproto payload.
    pub name: String,
    /// CEL expression text when the upstream file parsed fully.
    pub expr: Option<String>,
    /// CEL namespace container that controls unqualified identifier lookup.
    pub container: Option<String>,
    /// Expected result for simple value/error/unknown cases.
    pub expected: Option<ExpectedResult>,
    /// Evaluation bindings that can be represented by the current value slice.
    pub bindings: BTreeMap<String, Value>,
    /// Evaluation bindings whose upstream `ExprValue` kind is unknown.
    pub unknown_bindings: BTreeMap<String, UnknownSet>,
    /// Binding names whose upstream `ExprValue` kind is not executable yet.
    pub unsupported_bindings: Vec<String>,
    /// True when the upstream case requires parse-plus-eval without checking.
    pub disable_check: bool,
    /// True when the upstream case validates checking without evaluation.
    pub check_only: bool,
    /// True when the upstream case declares additional checker symbols.
    pub has_type_env: bool,
    /// Parsed checker declarations that the native runner can either apply or
    /// reject with a precise unsupported reason.
    pub type_env: TypeEnv,
}

/// Native subset of upstream checker declarations attached to a test case.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TypeEnv {
    /// Identifier declarations that can be installed as CEL environment
    /// variables before checking the case expression.
    pub variables: BTreeMap<String, Type>,
    /// Function declarations that can be installed as CEL environment
    /// functions before checking the case expression.
    pub functions: BTreeMap<String, FunctionDecl>,
    /// Descriptor-derived message field types that can be installed before
    /// checking field selections on declared protobuf message variables.
    pub message_fields: BTreeMap<String, BTreeMap<String, Type>>,
    /// Descriptor-derived message fields keyed by protobuf field number.
    ///
    /// The text-format suite importer needs field names for checker metadata,
    /// while binary `Any` payloads need field numbers to decode wire values.
    pub message_fields_by_number: BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    /// Descriptor-derived protobuf extension fields keyed by extendee type.
    ///
    /// Each inner map is keyed by the fully-qualified extension name (matching
    /// the bracket-syntax textproto spelling, e.g. `"example.score"`).  The
    /// outer map is keyed by the extendee message type with its leading dot
    /// stripped (e.g., `"example.Base"`).  This registry lets the textproto
    /// decoder resolve `[example.score]` even when the field is absent from the
    /// regular per-type `message_fields` entry built from `DescriptorProto.field`.
    pub extension_fields: DescriptorExtensionsByName,
    /// Descriptor-derived protobuf enum constants keyed by fully-qualified
    /// constant name.
    pub enum_constants: BTreeMap<String, ProtoEnumConstant>,
    /// Imported protobuf type aliases keyed by their CEL simple name.
    pub imports: BTreeMap<String, String>,
    /// Suite extension libraries that are already covered by the native
    /// environment's promoted extension subset.
    pub extensions: Vec<String>,
    /// Suite feature flags that the native runner can safely preserve as
    /// metadata without changing the executable environment.
    pub features: Vec<String>,
    /// True when suite metadata enables protobuf JSON-name field lookup.
    ///
    /// `env_config.proto` carries this as `cel.feature.json_field_names`.
    /// The native Env lowers JSON lower-camel names to canonical proto field
    /// names during checking so declared message variables and message
    /// literals agree at runtime.
    pub json_field_names: bool,
    /// True when suite metadata explicitly disables static cross-domain
    /// numeric comparison overloads.
    ///
    /// Dynamic operands still use CEL runtime numeric comparison semantics, but
    /// statically typed int/uint/double relations must fail during checking.
    pub cross_type_numeric_comparisons_disabled: bool,
    /// Suite AST validators that can be enforced by the native runner over the
    /// parsed expression tree.
    pub validators: Vec<SuiteValidator>,
    /// True when suite metadata requests SourceInfo macro-call tracking.
    ///
    /// Macro-call tracking affects parse/check metadata rather than runtime
    /// evaluation. The ConformanceService bridge already emits macro call
    /// metadata for expanded macros, so the suite importer can treat the
    /// enabled flag as supported metadata while still rejecting unsupported
    /// behavioral feature flags.
    pub macro_call_tracking: bool,
    /// True when suite metadata disables the standard CEL declarations.
    ///
    /// `env_config.proto` supports both the modern `stdlib.disabled` spelling
    /// and the deprecated `disable_standard_cel_declarations` field. In either
    /// form, only explicitly declared identifiers and functions may be used.
    pub no_std_env: bool,
    /// Explicit standard-library subset metadata from suite-format cases.
    ///
    /// An empty subset is equivalent to the default CEL environment and can be
    /// preserved as supported metadata. Disabling the whole standard
    /// declaration set, macro subsets, and name-level function subsets are
    /// enforceable by the native conformance runner. Overload-specific
    /// function subsets are enforceable for overload ids covered by the
    /// service adapter's current built-in overload table.
    pub stdlib: Option<StdlibSubset>,
    /// Declaration names and reasons that remain unsupported by the native
    /// checker. The runner fails closed when this list is non-empty.
    pub unsupported: Vec<String>,
    /// Singular fields from proto2 files, keyed by message type name.
    ///
    /// Proto2 singular (non-repeated) fields have explicit field presence even
    /// when their value is zero or default.  `has(msg.field)` must return
    /// `true` whenever the field has been explicitly set, even when its value
    /// equals the type's zero/default value.  This map is derived from
    /// `message_fields_by_number` where `DescriptorField.is_proto2` is true and
    /// is threaded into the native `Env` so the evaluator can apply
    /// existence-based presence semantics to proto2 singulars.
    pub proto2_singular_fields: BTreeMap<String, BTreeSet<String>>,
    /// Fields that are members of a `oneof` declaration, keyed by message type name.
    ///
    /// Proto3 `oneof` members (and proto3 optional-keyword fields, which the
    /// compiler encodes as synthetic oneof members with `proto3_optional = true`
    /// and an `oneof_index` pointing to a synthetic `_<fieldname>` oneof) have
    /// explicit field presence: `has(msg.field)` returns `true` whenever the
    /// field is the active oneof member, even when its value is zero or default.
    /// This map is derived from `message_fields_by_number` where
    /// `DescriptorField.in_oneof` is true and is threaded into the native `Env`
    /// so the evaluator can apply existence-based presence semantics to all oneof
    /// members including synthetic-oneof proto3 optional fields.
    pub oneof_fields: BTreeMap<String, BTreeSet<String>>,
}

/// Descriptor-backed protobuf field metadata for suite-format fixtures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptorField {
    /// Field number used for protobuf wire-format encoding and decoding.
    pub number: i32,
    /// Field name as exposed through CEL selection.
    pub name: String,
    /// CEL type derived from the protobuf field descriptor.
    pub ty: Type,
    /// Original protobuf field kind used for wire-format decoding decisions.
    pub proto_type: field_descriptor_proto::Type,
    /// Fully-qualified protobuf message type for message fields.
    ///
    /// Map fields are repeated message fields whose entry message carries the
    /// real key/value descriptors. Keeping that entry type lets the textproto
    /// importer decode descriptor-sensitive map values such as enum labels.
    pub message_type: Option<String>,
    /// Fully-qualified protobuf enum type for enum fields.
    ///
    /// CEL's suite-format textproto fixtures encode enum fields by label,
    /// while the runner compares values in CEL's numeric enum domain. Keeping
    /// the descriptor enum type beside field metadata lets the importer decode
    /// labels without introducing a general descriptor pool yet.
    pub enum_type: Option<String>,
    /// Whether repeated primitive values should be serialized as packed wire data.
    ///
    /// Bracketed text-format Any payloads are converted back to protobuf wire
    /// bytes for CEL `google.protobuf.Any` values. Proto3 repeated packable
    /// scalar fields are serialized canonically as one length-delimited packed
    /// field unless the descriptor explicitly disables packing.
    pub packed: bool,
    /// Raw `FieldDescriptorProto.default_value` for proto2 scalar defaults.
    ///
    /// The conformance runner parses this only when installing descriptor
    /// defaults into the native environment. It stays raw here so field
    /// metadata remains comparable and independent from CEL's floating-point
    /// `Value` equality limitations.
    pub default_value: Option<String>,
    /// Whether this field is a member of a `oneof` declaration.
    ///
    /// Proto3 `oneof` members have explicit presence even when their value
    /// is zero/default: `has(msg.field)` must return `true` when `field` is
    /// the active oneof member, regardless of its value. This mirrors the
    /// CEL specification's rule that any field with explicit presence
    /// (proto2 optional, proto3 oneof, message-typed field) uses
    /// existence-based rather than zero-value-based presence semantics.
    pub in_oneof: bool,
    /// Whether this field comes from a proto2 file and is singular (non-repeated).
    ///
    /// In proto2 ALL singular fields have explicit field presence: `has(msg.field)`
    /// must return `true` whenever the field has been explicitly set, even when its
    /// value equals the type's zero/default value. Proto3 non-oneof scalar fields
    /// use zero-value-absence semantics instead. This flag lets the evaluator
    /// apply existence-based presence to proto2 singulars without affecting
    /// proto3 scalars or repeated/map fields.
    pub is_proto2: bool,
}

pub(crate) fn descriptor_field_defaults_for_type_env(
    type_env: &TypeEnv,
    proto_enum_semantics: ProtoEnumSemantics,
) -> BTreeMap<String, BTreeMap<String, Value>> {
    let enum_mode = enum_value_mode_from_proto_enum_semantics(proto_enum_semantics);
    type_env
        .message_fields_by_number
        .iter()
        .filter_map(|(type_name, fields_by_number)| {
            let defaults = fields_by_number
                .values()
                .filter_map(|field| {
                    descriptor_field_default_value(field, &type_env.enum_constants, enum_mode)
                        .map(|value| (field.name.clone(), value))
                })
                .collect::<BTreeMap<_, _>>();
            (!defaults.is_empty()).then(|| (type_name.clone(), defaults))
        })
        .collect()
}

fn enum_value_mode_from_proto_enum_semantics(
    proto_enum_semantics: ProtoEnumSemantics,
) -> EnumValueMode {
    match proto_enum_semantics {
        ProtoEnumSemantics::LegacyInt => EnumValueMode::LegacyInt,
        ProtoEnumSemantics::Strong => EnumValueMode::Strong,
        // `ProtoEnumSemantics` is `#[non_exhaustive]`; fail closed rather than
        // silently picking a default enum representation for a future variant.
        other => panic!("unsupported ProtoEnumSemantics variant: {other:?}"),
    }
}

fn descriptor_field_default_value(
    field: &DescriptorField,
    enum_constants: &BTreeMap<String, ProtoEnumConstant>,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let raw = field.default_value.as_deref()?;
    if matches!(field.ty, Type::List(_) | Type::Map(_, _)) {
        return None;
    }
    match field.proto_type {
        field_descriptor_proto::Type::TYPE_DOUBLE => {
            parse_descriptor_default_float(raw, false).map(Value::Double)
        }
        field_descriptor_proto::Type::TYPE_FLOAT => {
            parse_descriptor_default_float(raw, true).map(Value::Double)
        }
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SINT64
        | field_descriptor_proto::Type::TYPE_SINT32 => raw.parse::<i64>().ok().map(Value::Int),
        field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32 => raw.parse::<u64>().ok().map(Value::Uint),
        field_descriptor_proto::Type::TYPE_BOOL => raw.parse::<bool>().ok().map(Value::Bool),
        field_descriptor_proto::Type::TYPE_STRING => Some(Value::String(raw.into())),
        field_descriptor_proto::Type::TYPE_BYTES => Some(Value::Bytes(raw.as_bytes().into())),
        field_descriptor_proto::Type::TYPE_ENUM => {
            let enum_type = field.enum_type.as_deref()?;
            descriptor_backed_enum_label_value(enum_type, raw, enum_constants, enum_mode)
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

type DescriptorFieldsByName = BTreeMap<String, BTreeMap<String, Type>>;
type DescriptorFieldsByNumber = BTreeMap<String, BTreeMap<i32, DescriptorField>>;
type DescriptorEnumConstants = BTreeMap<String, ProtoEnumConstant>;
/// Extension fields keyed by `(extendee_type, fully_qualified_extension_name)`.
///
/// `extendee_type` has the leading dot stripped (e.g., `"example.Base"`).
/// `fully_qualified_extension_name` matches the bracket-syntax name used in
/// textproto (e.g., `"example.score"` or `"example.Scope.label"`).
type DescriptorExtensionsByName = BTreeMap<String, BTreeMap<String, DescriptorField>>;

// Shared descriptor state for the binary Any bridge. Keeping it together makes
// recursive message and map decoding use the same fail-closed descriptor view.
struct DescriptorWireContext<'a> {
    message_fields: &'a BTreeMap<String, BTreeMap<String, Type>>,
    message_fields_by_number: &'a BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    /// Extension fields keyed by `(extendee_type, fully_qualified_extension_name)`.
    ///
    /// When a wire field number is absent from `message_fields_by_number` for
    /// the current type, the decoder checks this registry by scanning for a
    /// `DescriptorField` whose `.number` matches, allowing extension fields
    /// encoded by field number to be decoded and exposed under their short name.
    extension_fields: &'a DescriptorExtensionsByName,
    enum_mode: EnumValueMode,
}

// Shared descriptor state for suite textproto Any values. This mirrors the
// wire context, but also needs enum constants because textproto enum payloads
// carry labels rather than numeric wire values.
struct DescriptorTextContext<'a> {
    message_fields: &'a BTreeMap<String, BTreeMap<String, Type>>,
    message_fields_by_number: &'a BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    enum_constants: &'a BTreeMap<String, ProtoEnumConstant>,
    /// Extension fields keyed by `(extendee_type, fully_qualified_extension_name)`.
    ///
    /// When a field name arrived via bracket syntax (e.g., `[example.score]`),
    /// the parser returns the full dotted name.  If the name is absent from the
    /// regular per-type `message_fields` map, the textproto decoder falls back to
    /// this registry, using `(current_type_name, bracketed_name)` as the key.
    extension_fields: &'a DescriptorExtensionsByName,
    enum_mode: EnumValueMode,
}

/// Parsed suite validator metadata from `env.validators`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteValidator {
    /// Canonical validator name, for example `cel.validator.timestamp`.
    pub name: String,
    /// Primitive scalar configuration values keyed by validator-specific name.
    pub config: BTreeMap<String, ValidatorConfigValue>,
}

impl SuiteValidator {
    /// Builds a validator metadata value with no configuration.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            config: BTreeMap::new(),
        }
    }

    /// Returns a copy with one configuration key added.
    pub fn with_config(mut self, name: impl Into<String>, value: ValidatorConfigValue) -> Self {
        self.config.insert(name.into(), value);
        self
    }
}

/// Primitive scalar value used by suite validator configuration maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatorConfigValue {
    /// Whole numeric config value. Non-whole numbers fail closed during import.
    Number(i64),
    /// String config value.
    String(String),
    /// Boolean config value.
    Bool(bool),
    /// Null config value.
    Null,
}

/// Parsed `LibrarySubset` metadata for suite `env.stdlib` declarations.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StdlibSubset {
    /// Whether the standard library is disabled for the case.
    pub disabled: bool,
    /// Whether standard-library macros are disabled for the case.
    pub disable_macros: bool,
    /// Macro names explicitly included by the subset.
    pub include_macros: Vec<String>,
    /// Macro names explicitly excluded by the subset.
    pub exclude_macros: Vec<String>,
    /// Function declarations explicitly included by the subset.
    pub include_functions: Vec<String>,
    /// Overload IDs explicitly included for standard-library function names.
    pub include_function_overloads: BTreeMap<String, Vec<String>>,
    /// Function declarations explicitly excluded by the subset.
    pub exclude_functions: Vec<String>,
    /// Overload IDs explicitly excluded for standard-library function names.
    pub exclude_function_overloads: BTreeMap<String, Vec<String>>,
}

/// Returns the workspace root based on this crate's location.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives under workspace/crates/cel-conformance")
        .to_path_buf()
}

/// Loads vendored upstream simple files and rust-cel mined suite files.
pub fn load_corpus(root: &Path) -> Result<Corpus, CorpusError> {
    let simple_dir = root.join(SIMPLE_TESTDATA_DIR);
    let mut paths = textproto_paths(&simple_dir)?;
    let mut test_files = Vec::with_capacity(paths.len());
    for path in paths {
        test_files.push(parse_simple_test_file(root, &path)?);
    }

    let suite_dir = root.join(SUITE_TESTDATA_DIR);
    paths = optional_textproto_paths(&suite_dir)?;
    test_files.reserve(paths.len());
    for path in paths {
        test_files.push(load_test_suite_file(root, &path)?);
    }

    Ok(Corpus { test_files })
}

fn textproto_paths(corpus_dir: &Path) -> Result<Vec<PathBuf>, CorpusError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(corpus_dir).map_err(|source| CorpusError::Io {
        path: corpus_dir.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| CorpusError::Io {
            path: corpus_dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("textproto") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn optional_textproto_paths(corpus_dir: &Path) -> Result<Vec<PathBuf>, CorpusError> {
    if corpus_dir.exists() {
        textproto_paths(corpus_dir)
    } else {
        Ok(Vec::new())
    }
}

/// Loads a suite-format conformance file into the runner's simple-case model.
///
/// The upstream `TestSuite` proto is a newer, more general fixture shape than
/// `SimpleTestFile`. This importer intentionally supports the common
/// language-neutral subset first and marks unsupported input/environment forms
/// in the same fail-closed metadata used by the native runner.
pub fn load_test_suite_file(root: &Path, path: &Path) -> Result<SimpleTestFile, CorpusError> {
    let text = fs::read_to_string(path).map_err(|source| CorpusError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let normalized_text = normalize_textproto_for_rust_protobuf(&text);
    let parsed = protobuf::text_format::parse_from_str::<pb::suite::TestSuite>(&normalized_text)
        .map_err(|error| CorpusError::ParseTextproto {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    simple_test_file_from_suite_proto(root, path, parsed)
}

fn parse_simple_test_file(root: &Path, path: &Path) -> Result<SimpleTestFile, CorpusError> {
    let text = fs::read_to_string(path).map_err(|source| CorpusError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let normalized_text = normalize_textproto_for_rust_protobuf(&text);
    if let Ok(parsed) =
        protobuf::text_format::parse_from_str::<pb::simple::SimpleTestFile>(&normalized_text)
    {
        return simple_test_file_from_proto(root, path, parsed);
    }

    parse_simple_test_file_metadata(root, path, &text)
}

fn simple_test_file_from_proto(
    root: &Path,
    path: &Path,
    parsed: pb::simple::SimpleTestFile,
) -> Result<SimpleTestFile, CorpusError> {
    let source = path.strip_prefix(root).unwrap_or(path).to_path_buf();

    if parsed.name.is_empty() {
        return Err(CorpusError::MissingFileName {
            path: path.to_path_buf(),
        });
    }

    let mut sections = Vec::<SimpleTestSection>::with_capacity(parsed.section.len());
    let mut id_counts = BTreeMap::<String, usize>::new();

    for upstream_section in parsed.section {
        let mut section = SimpleTestSection {
            name: upstream_section.name,
            tests: Vec::with_capacity(upstream_section.test.len()),
        };
        let enum_mode = enum_value_mode_for_section(&section.name);
        for upstream_test in upstream_section.test {
            let base_id = format!("{}/{}/{}", parsed.name, section.name, upstream_test.name);
            let next_count = id_counts
                .entry(base_id.clone())
                .and_modify(|count| *count += 1)
                .or_insert(1);
            let id = if *next_count == 1 {
                base_id
            } else {
                format!("{base_id}#{next_count}")
            };
            let (bindings, unknown_bindings, unsupported_bindings) =
                bindings_from_proto(&upstream_test, enum_mode);
            let has_type_env = !upstream_test.type_env.is_empty();
            let type_env = type_env_from_proto(&upstream_test.type_env);
            section.tests.push(SimpleTestCase {
                id,
                name: upstream_test.name.clone(),
                expr: Some(upstream_test.expr.clone()),
                container: non_empty(upstream_test.container.clone()),
                expected: expected_result_from_proto(&upstream_test, enum_mode),
                bindings,
                unknown_bindings,
                unsupported_bindings,
                disable_check: upstream_test.disable_check,
                check_only: upstream_test.check_only,
                has_type_env,
                type_env,
            });
        }
        sections.push(section);
    }

    Ok(SimpleTestFile {
        name: parsed.name,
        source,
        sections,
    })
}

fn simple_test_file_from_suite_proto(
    root: &Path,
    path: &Path,
    parsed: pb::suite::TestSuite,
) -> Result<SimpleTestFile, CorpusError> {
    let source = path.strip_prefix(root).unwrap_or(path).to_path_buf();

    if parsed.name.is_empty() {
        return Err(CorpusError::MissingFileName {
            path: path.to_path_buf(),
        });
    }

    let mut sections = Vec::<SimpleTestSection>::with_capacity(parsed.sections.len());
    let mut id_counts = BTreeMap::<String, usize>::new();

    for upstream_section in parsed.sections {
        let mut section = SimpleTestSection {
            name: upstream_section.name,
            tests: Vec::with_capacity(upstream_section.tests.len()),
        };
        let enum_mode = enum_value_mode_for_section(&section.name);
        for upstream_test in upstream_section.tests {
            let base_id = format!("{}/{}/{}", parsed.name, section.name, upstream_test.name);
            let next_count = id_counts
                .entry(base_id.clone())
                .and_modify(|count| *count += 1)
                .or_insert(1);
            let id = if *next_count == 1 {
                base_id
            } else {
                format!("{base_id}#{next_count}")
            };
            let (container, type_env, has_type_env) =
                suite_env_metadata(upstream_test.env.as_ref());
            let (mut bindings, unknown_bindings, mut unsupported_bindings) =
                suite_bindings_from_proto(
                    &upstream_test.input,
                    enum_mode,
                    container.as_deref(),
                    &type_env,
                );
            if let Some(input_context) = upstream_test.input_context.as_ref() {
                if upstream_test.input.is_empty() {
                    unsupported_bindings.extend(suite_input_context_bindings_from_proto(
                        input_context,
                        &mut bindings,
                        container.as_deref(),
                        &type_env,
                        enum_mode,
                    ));
                } else if input_context.input_context_kind.is_some() {
                    unsupported_bindings.push("input_context.with_input".to_owned());
                }
                unsupported_bindings.sort();
            }
            let expected = expected_result_from_suite_proto(
                &upstream_test,
                enum_mode,
                &bindings,
                container.as_deref(),
                &type_env,
            );

            section.tests.push(SimpleTestCase {
                id,
                name: upstream_test.name.clone(),
                expr: Some(upstream_test.expr.clone()),
                container,
                expected,
                bindings,
                unknown_bindings,
                unsupported_bindings,
                disable_check: upstream_test.disable_check,
                check_only: suite_test_is_check_only(&upstream_test),
                has_type_env,
                type_env,
            });
        }
        sections.push(section);
    }

    Ok(SimpleTestFile {
        name: parsed.name,
        source,
        sections,
    })
}

fn suite_env_metadata(
    env: Option<&pb::env_config::Environment>,
) -> (Option<String>, TypeEnv, bool) {
    let Some(env) = env else {
        return (None, TypeEnv::default(), false);
    };

    let mut type_env = type_env_from_proto(&env.declarations);
    let message_type_extension_consumed =
        add_suite_message_type_extension_metadata(env, &mut type_env);
    add_suite_context_variable_metadata(env, &mut type_env);
    add_suite_import_metadata(env, &mut type_env);
    add_suite_extension_metadata(env, &mut type_env);
    add_suite_feature_metadata(env, &mut type_env);
    add_suite_validator_metadata(env, &mut type_env);
    add_suite_stdlib_metadata(env, &mut type_env);
    add_suite_standard_declarations_metadata(env, &mut type_env);
    add_suite_env_unsupported_features(env, &mut type_env, message_type_extension_consumed);
    type_env.extensions.sort();
    type_env.extensions.dedup();
    type_env.features.sort();
    type_env.features.dedup();
    type_env.unsupported.sort();
    let has_type_env = !type_env.variables.is_empty()
        || !type_env.functions.is_empty()
        || !type_env.message_fields.is_empty()
        || !type_env.message_fields_by_number.is_empty()
        || !type_env.enum_constants.is_empty()
        || !type_env.imports.is_empty()
        || !type_env.extensions.is_empty()
        || !type_env.features.is_empty()
        || type_env.json_field_names
        || !type_env.validators.is_empty()
        || type_env.macro_call_tracking
        || type_env.stdlib.is_some()
        || type_env.no_std_env
        || !type_env.unsupported.is_empty();

    (non_empty(env.container.clone()), type_env, has_type_env)
}

fn add_suite_message_type_extension_metadata(
    env: &pb::env_config::Environment,
    type_env: &mut TypeEnv,
) -> bool {
    let Some(message_type_extension) = env.message_type_extension.as_ref() else {
        return false;
    };
    let (message_fields, message_fields_by_number, enum_constants, extension_fields) =
        suite_message_fields_from_descriptor_set(message_type_extension);
    if message_fields.is_empty() && enum_constants.is_empty() && extension_fields.is_empty() {
        false
    } else {
        // Inject extension fields' short names into the regular per-type field
        // map so that `context_variable` and `declarations` type-checking can
        // find them alongside ordinary fields.  This is textproto-only: the
        // wire decoder uses field numbers, not names, so binary Any payloads
        // for extension fields are not covered here.
        for (extendee, ext_map) in &extension_fields {
            let type_fields = type_env.message_fields.entry(extendee.clone()).or_default();
            for ext_field in ext_map.values() {
                type_fields
                    .entry(ext_field.name.clone())
                    .or_insert_with(|| ext_field.ty.clone());
            }
        }
        type_env.message_fields.extend(message_fields);
        // Derive proto2_singular_fields and oneof_fields alongside
        // message_fields_by_number so the evaluator can apply existence-based
        // presence semantics: proto2 singular fields and oneof members (including
        // proto3 optional-keyword fields encoded as synthetic oneof members).
        for (type_name, fields_by_number) in &message_fields_by_number {
            let proto2_set: BTreeSet<String> = fields_by_number
                .values()
                .filter(|f| f.is_proto2)
                .map(|f| f.name.clone())
                .collect();
            if !proto2_set.is_empty() {
                type_env
                    .proto2_singular_fields
                    .insert(type_name.clone(), proto2_set);
            }
            let oneof_set: BTreeSet<String> = fields_by_number
                .values()
                .filter(|f| f.in_oneof)
                .map(|f| f.name.clone())
                .collect();
            if !oneof_set.is_empty() {
                type_env.oneof_fields.insert(type_name.clone(), oneof_set);
            }
        }
        type_env
            .message_fields_by_number
            .extend(message_fields_by_number);
        type_env.enum_constants.extend(enum_constants);
        type_env.extension_fields.extend(extension_fields);
        true
    }
}

fn add_suite_context_variable_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    let Some(context_variable) = env.context_variable.as_ref() else {
        return;
    };

    if !env.declarations.is_empty() {
        type_env
            .unsupported
            .push("env.context_variable.with_declarations".to_owned());
        return;
    }

    let context_type_name = context_variable.type_name.trim_start_matches('.');
    if let Some(fields) = type_env.message_fields.get(context_type_name) {
        type_env.variables.extend(fields.clone());
        return;
    }

    match suite_context_variable_fields(&context_variable.type_name) {
        Some(fields) => {
            type_env.variables.extend(fields);
        }
        None => type_env.unsupported.push(format!(
            "env.context_variable: unsupported type {}",
            context_variable.type_name
        )),
    }
}

fn suite_message_fields_from_descriptor_set(
    descriptor_set: &FileDescriptorSet,
) -> (
    DescriptorFieldsByName,
    DescriptorFieldsByNumber,
    DescriptorEnumConstants,
    DescriptorExtensionsByName,
) {
    // TestSuite environments may carry runtime descriptors for message types
    // that are not part of the pinned conformance protos. The importer records
    // their field metadata directly and leaves full descriptor-pool resolution
    // to the protobuf slice.
    let mut message_fields = BTreeMap::new();
    let mut message_fields_by_number = BTreeMap::new();
    let mut enum_constants = BTreeMap::new();
    let mut extension_fields: DescriptorExtensionsByName = BTreeMap::new();
    for file in &descriptor_set.file {
        for enum_descriptor in &file.enum_type {
            collect_descriptor_enum_constants(
                file.package(),
                "",
                enum_descriptor,
                &mut enum_constants,
            );
        }
        for message in &file.message_type {
            collect_descriptor_message_fields(
                file.package(),
                "",
                file.syntax(),
                message,
                &mut message_fields,
                &mut message_fields_by_number,
                &mut enum_constants,
            );
            // Collect message-scoped extension fields whose full name is
            // qualified by both the file package and the enclosing message name.
            let message_full_name =
                descriptor_message_full_name(file.package(), "", message.name());
            for ext_field in &message.extension {
                collect_descriptor_extension_field(
                    file.package(),
                    &message_full_name,
                    file.syntax(),
                    ext_field,
                    &mut extension_fields,
                );
            }
        }
        // Collect file-level extension fields whose full name is qualified only
        // by the file package.
        for ext_field in &file.extension {
            collect_descriptor_extension_field(
                file.package(),
                "",
                file.syntax(),
                ext_field,
                &mut extension_fields,
            );
        }
    }
    (
        message_fields,
        message_fields_by_number,
        enum_constants,
        extension_fields,
    )
}

fn collect_descriptor_message_fields(
    package_name: &str,
    parent_name: &str,
    syntax: &str,
    message: &DescriptorProto,
    message_fields: &mut BTreeMap<String, BTreeMap<String, Type>>,
    message_fields_by_number: &mut BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    enum_constants: &mut BTreeMap<String, ProtoEnumConstant>,
) {
    let full_name = descriptor_message_full_name(package_name, parent_name, message.name());
    for enum_descriptor in &message.enum_type {
        collect_descriptor_enum_constants("", &full_name, enum_descriptor, enum_constants);
    }
    let map_entry_types = descriptor_map_entry_types(message, &full_name);
    if let Some(fields) = descriptor_message_fields(message, &full_name, &map_entry_types) {
        message_fields.insert(full_name.clone(), fields);
    };
    if let Some(fields_by_number) =
        descriptor_message_fields_by_number(message, &full_name, &map_entry_types, syntax)
    {
        message_fields_by_number.insert(full_name.clone(), fields_by_number);
    }

    for nested in &message.nested_type {
        collect_descriptor_message_fields(
            "",
            &full_name,
            syntax,
            nested,
            message_fields,
            message_fields_by_number,
            enum_constants,
        );
    }
}

fn collect_descriptor_extension_field(
    package_name: &str,
    scope_name: &str,
    syntax: &str,
    field: &FieldDescriptorProto,
    extension_fields: &mut DescriptorExtensionsByName,
) {
    // Resolve the extendee type, stripping the mandatory leading dot that
    // protobuf uses to mark a fully-qualified type reference.
    let extendee = field
        .extendee
        .as_deref()
        .unwrap_or("")
        .trim_start_matches('.');
    if extendee.is_empty() {
        return;
    }

    // Build the fully-qualified extension name: `package.scope.field_name`.
    // File-level extensions omit the scope segment; message-scoped extensions
    // include it.  This matches the bracket-syntax spelling used in textproto.
    let full_ext_name = if scope_name.is_empty() {
        if package_name.is_empty() {
            field.name().to_owned()
        } else {
            format!("{}.{}", package_name, field.name())
        }
    } else {
        format!("{}.{}", scope_name, field.name())
    };

    let short_name = field.name().to_owned();
    let proto_type = match field.type_.as_ref() {
        Some(t) => t.enum_value_or_default(),
        None => return,
    };
    let map_entry_types = BTreeMap::new();
    let Some(ty) = descriptor_field_cel_type(field, extendee, &map_entry_types) else {
        return;
    };
    let enum_type = descriptor_field_enum_type(field, extendee, proto_type);
    let message_type = descriptor_field_message_type(field, extendee, proto_type);
    let packed = descriptor_field_is_packed(field, syntax, proto_type);

    let descriptor_field = DescriptorField {
        number: match field.number {
            Some(n) => n,
            None => return,
        },
        name: short_name,
        ty,
        proto_type,
        message_type,
        enum_type,
        packed,
        default_value: field.default_value.clone(),
        // Extension fields are not part of any oneof declaration; the
        // FieldDescriptorProto.oneof_index field is only meaningful for
        // regular message fields, not extensions.
        in_oneof: false,
        is_proto2: descriptor_field_is_proto2_singular(field, syntax),
    };

    extension_fields
        .entry(extendee.to_owned())
        .or_default()
        .insert(full_ext_name, descriptor_field);
}

fn collect_descriptor_enum_constants(
    package_name: &str,
    parent_name: &str,
    enum_descriptor: &EnumDescriptorProto,
    enum_constants: &mut BTreeMap<String, ProtoEnumConstant>,
) {
    let enum_name = descriptor_message_full_name(package_name, parent_name, enum_descriptor.name());
    for value in &enum_descriptor.value {
        if let Some(number) = value.number {
            enum_constants.insert(
                format!("{}.{}", enum_name, value.name()),
                ProtoEnumConstant::new(enum_name.clone(), number),
            );
        }
    }
}

fn descriptor_message_fields(
    message: &DescriptorProto,
    full_name: &str,
    map_entry_types: &BTreeMap<String, (Type, Type)>,
) -> Option<BTreeMap<String, Type>> {
    message
        .field
        .iter()
        .map(|field| {
            Some((
                field.name().to_owned(),
                descriptor_field_cel_type(field, full_name, map_entry_types)?,
            ))
        })
        .collect()
}

fn descriptor_message_fields_by_number(
    message: &DescriptorProto,
    full_name: &str,
    map_entry_types: &BTreeMap<String, (Type, Type)>,
    syntax: &str,
) -> Option<BTreeMap<i32, DescriptorField>> {
    message
        .field
        .iter()
        .map(|field| {
            let proto_type = field.type_.as_ref()?.enum_value_or_default();
            let enum_type = descriptor_field_enum_type(field, full_name, proto_type);
            let message_type = descriptor_field_message_type(field, full_name, proto_type);
            let packed = descriptor_field_is_packed(field, syntax, proto_type);
            Some((
                field.number?,
                DescriptorField {
                    number: field.number?,
                    name: field.name().to_owned(),
                    ty: descriptor_field_cel_type(field, full_name, map_entry_types)?,
                    proto_type,
                    message_type,
                    enum_type,
                    packed,
                    default_value: field.default_value.clone(),
                    in_oneof: field.oneof_index.is_some(),
                    is_proto2: descriptor_field_is_proto2_singular(field, syntax),
                },
            ))
        })
        .collect()
}

fn descriptor_field_enum_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
    proto_type: field_descriptor_proto::Type,
) -> Option<String> {
    matches!(proto_type, field_descriptor_proto::Type::TYPE_ENUM)
        .then(|| descriptor_field_type_name(field.type_name(), scope_name))
        .flatten()
}

fn descriptor_field_message_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
    proto_type: field_descriptor_proto::Type,
) -> Option<String> {
    matches!(proto_type, field_descriptor_proto::Type::TYPE_MESSAGE)
        .then(|| descriptor_field_type_name(field.type_name(), scope_name))
        .flatten()
}

fn descriptor_field_is_packed(
    field: &FieldDescriptorProto,
    syntax: &str,
    proto_type: field_descriptor_proto::Type,
) -> bool {
    if !matches!(
        field
            .label
            .as_ref()
            .map(|label| label.enum_value_or_default()),
        Some(field_descriptor_proto::Label::LABEL_REPEATED)
    ) || !descriptor_proto_type_is_packable(proto_type)
    {
        return false;
    }

    if let Some(options) = field.options.as_ref() {
        if options.has_packed() {
            return options.packed();
        }
    }

    syntax == "proto3"
}

/// Returns `true` when `field` comes from a proto2 file and is a singular
/// (non-repeated) field, meaning it has explicit field presence.
///
/// Per the protobuf language spec, `syntax = "proto2"` (or no syntax field,
/// which defaults to proto2) gives ALL singular fields explicit presence:
/// `has(msg.field)` must return `true` whenever the field has been explicitly
/// set, even if its value equals the type's zero/default value.
///
/// Proto3 non-oneof scalars use zero-value-absence semantics instead.
/// LABEL_REPEATED fields (including maps) use non-empty-collection semantics
/// regardless of syntax.
fn descriptor_field_is_proto2_singular(field: &FieldDescriptorProto, syntax: &str) -> bool {
    if syntax == "proto3" {
        return false;
    }
    // Only singular (non-repeated) fields have explicit presence in proto2.
    !matches!(
        field
            .label
            .as_ref()
            .map(|label| label.enum_value_or_default()),
        Some(field_descriptor_proto::Label::LABEL_REPEATED)
    )
}

fn descriptor_proto_type_is_packable(proto_type: field_descriptor_proto::Type) -> bool {
    matches!(
        proto_type,
        field_descriptor_proto::Type::TYPE_DOUBLE
            | field_descriptor_proto::Type::TYPE_FLOAT
            | field_descriptor_proto::Type::TYPE_INT64
            | field_descriptor_proto::Type::TYPE_UINT64
            | field_descriptor_proto::Type::TYPE_INT32
            | field_descriptor_proto::Type::TYPE_FIXED64
            | field_descriptor_proto::Type::TYPE_FIXED32
            | field_descriptor_proto::Type::TYPE_BOOL
            | field_descriptor_proto::Type::TYPE_UINT32
            | field_descriptor_proto::Type::TYPE_ENUM
            | field_descriptor_proto::Type::TYPE_SFIXED32
            | field_descriptor_proto::Type::TYPE_SFIXED64
            | field_descriptor_proto::Type::TYPE_SINT32
            | field_descriptor_proto::Type::TYPE_SINT64
    )
}

fn descriptor_map_entry_types(
    message: &DescriptorProto,
    parent_name: &str,
) -> BTreeMap<String, (Type, Type)> {
    let mut map_entries = BTreeMap::new();
    for nested in &message.nested_type {
        // Protobuf map fields are encoded as repeated message fields whose
        // nested entry message has map_entry=true. Only those canonical entry
        // messages become CEL maps; ordinary repeated messages stay CEL lists.
        if !nested
            .options
            .as_ref()
            .is_some_and(|options| options.map_entry())
        {
            continue;
        }
        let nested_name = descriptor_message_full_name("", parent_name, nested.name());
        let key = nested
            .field
            .iter()
            .find(|field| field.name() == "key")
            .and_then(|field| descriptor_singular_field_cel_type(field, &nested_name));
        let value = nested
            .field
            .iter()
            .find(|field| field.name() == "value")
            .and_then(|field| descriptor_singular_field_cel_type(field, &nested_name));
        if let (Some(key), Some(value)) = (key, value) {
            map_entries.insert(nested_name, (key, value));
        }
    }
    map_entries
}

fn descriptor_message_full_name(
    package_name: &str,
    parent_name: &str,
    message_name: &str,
) -> String {
    if parent_name.is_empty() {
        if package_name.is_empty() {
            message_name.to_owned()
        } else {
            format!("{package_name}.{message_name}")
        }
    } else {
        format!("{parent_name}.{message_name}")
    }
}

fn descriptor_field_cel_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
    map_entry_types: &BTreeMap<String, (Type, Type)>,
) -> Option<Type> {
    let singular_type = descriptor_singular_field_cel_type(field, scope_name)?;

    if matches!(
        field
            .label
            .as_ref()
            .map(|label| label.enum_value_or_default()),
        Some(field_descriptor_proto::Label::LABEL_REPEATED)
    ) {
        if let Some(type_name) = descriptor_field_type_name(field.type_name(), scope_name) {
            if let Some((key, value)) = map_entry_types.get(&type_name) {
                return Some(Type::Map(Box::new(key.clone()), Box::new(value.clone())));
            }
        }
        Some(Type::List(Box::new(singular_type)))
    } else {
        Some(singular_type)
    }
}

fn descriptor_singular_field_cel_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
) -> Option<Type> {
    Some(match field.type_.as_ref()?.enum_value_or_default() {
        field_descriptor_proto::Type::TYPE_DOUBLE | field_descriptor_proto::Type::TYPE_FLOAT => {
            Type::Double
        }
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SINT64
        | field_descriptor_proto::Type::TYPE_SINT32 => Type::Int,
        field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32 => Type::Uint,
        field_descriptor_proto::Type::TYPE_BOOL => Type::Bool,
        field_descriptor_proto::Type::TYPE_STRING => Type::String,
        field_descriptor_proto::Type::TYPE_BYTES => Type::Bytes,
        field_descriptor_proto::Type::TYPE_ENUM => Type::Int,
        field_descriptor_proto::Type::TYPE_MESSAGE => {
            descriptor_well_known_cel_type(field.type_name()).or_else(|| {
                Some(Type::Message(descriptor_field_type_name(
                    field.type_name(),
                    scope_name,
                )?))
            })?
        }
        field_descriptor_proto::Type::TYPE_GROUP => return None,
    })
}

fn descriptor_well_known_cel_type(type_name: &str) -> Option<Type> {
    // Descriptor-backed suite cases refer to protobuf well-known types by their
    // canonical fully-qualified descriptor name. CEL evaluates these as native
    // well-known values or wrapper primitives rather than opaque messages.
    match type_name.trim_start_matches('.') {
        "google.protobuf.BoolValue" => Some(Type::Wrapper(Box::new(Type::Bool))),
        "google.protobuf.BytesValue" => Some(Type::Wrapper(Box::new(Type::Bytes))),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => {
            Some(Type::Wrapper(Box::new(Type::Double)))
        }
        "google.protobuf.Int32Value" | "google.protobuf.Int64Value" => {
            Some(Type::Wrapper(Box::new(Type::Int)))
        }
        "google.protobuf.StringValue" => Some(Type::Wrapper(Box::new(Type::String))),
        "google.protobuf.UInt32Value" | "google.protobuf.UInt64Value" => {
            Some(Type::Wrapper(Box::new(Type::Uint)))
        }
        "google.protobuf.Duration" => Some(Type::WellKnown("duration".to_owned())),
        "google.protobuf.Timestamp" => Some(Type::WellKnown("timestamp".to_owned())),
        "google.protobuf.Any" => Some(Type::WellKnown("any".to_owned())),
        "google.protobuf.FieldMask" => Some(Type::WellKnown("field_mask".to_owned())),
        "google.protobuf.Empty" => Some(Type::WellKnown("empty".to_owned())),
        "google.protobuf.Struct" => Some(Type::WellKnown("struct".to_owned())),
        "google.protobuf.ListValue" => Some(Type::WellKnown("list_value".to_owned())),
        "google.protobuf.Value" => Some(Type::WellKnown("value".to_owned())),
        _ => None,
    }
}

fn descriptor_field_type_name(type_name: &str, scope_name: &str) -> Option<String> {
    if type_name.is_empty() {
        None
    } else if type_name.starts_with('.') {
        Some(type_name.trim_start_matches('.').to_owned())
    } else {
        // DescriptorProto type names are commonly fully-qualified with a
        // leading dot, but relative nested names are valid. Resolve the simple
        // fixture form against the containing message scope until a full
        // descriptor pool implements protobuf's complete C++ scoping rules.
        Some(format!("{scope_name}.{type_name}"))
    }
}

fn suite_context_variable_fields(type_name: &str) -> Option<BTreeMap<String, Type>> {
    let type_name = type_name.trim_start_matches('.');
    if !suite_is_conformance_test_all_types(type_name) {
        return None;
    }

    // env_config.proto defines context variables as a context proto whose
    // top-level fields become checker variables. Until descriptor-backed
    // reflection exists, this mirrors the stable cel-spec TestAllTypes schema
    // that the native checker already recognizes for field selections.
    let mut fields = BTreeMap::new();
    for kind in [
        "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32", "fixed64", "sfixed32",
        "sfixed64", "float", "double", "bool", "string", "bytes",
    ] {
        fields.insert(
            format!("single_{kind}"),
            suite_test_all_types_value_type(type_name, kind),
        );
        fields.insert(
            format!("repeated_{kind}"),
            Type::List(Box::new(suite_test_all_types_value_type(type_name, kind))),
        );
    }
    for kind in ["string_piece", "cord"] {
        fields.insert(
            format!("repeated_{kind}"),
            Type::List(Box::new(suite_test_all_types_value_type(type_name, kind))),
        );
    }
    for kind in [
        "any",
        "duration",
        "timestamp",
        "struct",
        "value",
        "int64_wrapper",
        "int32_wrapper",
        "double_wrapper",
        "float_wrapper",
        "uint64_wrapper",
        "uint32_wrapper",
        "string_wrapper",
        "bool_wrapper",
        "bytes_wrapper",
    ] {
        fields.insert(
            format!("single_{kind}"),
            suite_test_all_types_value_type(type_name, kind),
        );
        fields.insert(
            format!("repeated_{kind}"),
            Type::List(Box::new(suite_test_all_types_value_type(type_name, kind))),
        );
    }
    for (field, ty) in [
        ("optional_bool", Type::Bool),
        ("optional_string", Type::String),
        ("in", Type::Bool),
        ("list_value", Type::List(Box::new(Type::Dyn))),
        ("null_value", Type::Null),
        ("optional_null_value", Type::Null),
        ("field_mask", Type::List(Box::new(Type::String))),
        ("empty", Type::Message("google.protobuf.Empty".to_owned())),
        (
            "single_nested_message",
            suite_test_all_types_nested_message_type(type_name),
        ),
        ("single_nested_enum", Type::Int),
        (
            "standalone_message",
            suite_test_all_types_nested_message_type(type_name),
        ),
        ("standalone_enum", Type::Int),
        ("oneof_type", suite_test_all_types_nested_type(type_name)),
        (
            "oneof_msg",
            suite_test_all_types_nested_message_type(type_name),
        ),
        ("oneof_bool", Type::Bool),
    ] {
        fields.insert(field.to_owned(), ty);
    }
    for (field, ty) in [
        (
            "repeated_nested_message",
            Type::List(Box::new(suite_test_all_types_nested_message_type(
                type_name,
            ))),
        ),
        ("repeated_nested_enum", Type::List(Box::new(Type::Int))),
        (
            "repeated_lazy_message",
            Type::List(Box::new(suite_test_all_types_nested_message_type(
                type_name,
            ))),
        ),
        (
            "repeated_list_value",
            Type::List(Box::new(Type::List(Box::new(Type::Dyn)))),
        ),
        ("repeated_null_value", Type::List(Box::new(Type::Null))),
    ] {
        fields.insert(field.to_owned(), ty);
    }
    fields.insert(
        "map_int64_nested_type".to_owned(),
        Type::Map(
            Box::new(Type::Int),
            Box::new(suite_test_all_types_nested_type(type_name)),
        ),
    );
    for (key_kind, key_type) in [
        ("bool", Type::Bool),
        ("int32", Type::Int),
        ("int64", Type::Int),
        ("uint32", Type::Uint),
        ("uint64", Type::Uint),
        ("string", Type::String),
    ] {
        for value_kind in [
            "bool",
            "string",
            "bytes",
            "int32",
            "int64",
            "uint32",
            "uint64",
            "float",
            "double",
            "enum",
            "message",
            "duration",
            "timestamp",
            "null_value",
            "any",
            "struct",
            "value",
            "list_value",
            "int64_wrapper",
            "int32_wrapper",
            "double_wrapper",
            "float_wrapper",
            "uint64_wrapper",
            "uint32_wrapper",
            "string_wrapper",
            "bool_wrapper",
            "bytes_wrapper",
        ] {
            fields.insert(
                format!("map_{key_kind}_{value_kind}"),
                Type::Map(
                    Box::new(key_type.clone()),
                    Box::new(suite_test_all_types_value_type(type_name, value_kind)),
                ),
            );
        }
    }
    for field in [
        "as",
        "break",
        "const",
        "continue",
        "else",
        "for",
        "function",
        "if",
        "import",
        "let",
        "loop",
        "package",
        "namespace",
        "return",
        "var",
        "void",
        "while",
    ] {
        fields.insert(field.to_owned(), Type::Bool);
    }

    Some(fields)
}

fn suite_is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(
        type_name,
        "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes"
    )
}

fn suite_test_all_types_nested_message_type(type_name: &str) -> Type {
    Type::Message(format!("{type_name}.NestedMessage"))
}

fn suite_test_all_types_nested_type(type_name: &str) -> Type {
    Type::Message(match type_name {
        "cel.expr.conformance.proto2.TestAllTypes" => {
            "cel.expr.conformance.proto2.NestedTestAllTypes".to_owned()
        }
        "cel.expr.conformance.proto3.TestAllTypes" => {
            "cel.expr.conformance.proto3.NestedTestAllTypes".to_owned()
        }
        _ => unreachable!("checked conformance TestAllTypes name"),
    })
}

fn suite_test_all_types_value_type(type_name: &str, value_kind: &str) -> Type {
    match value_kind {
        "any" => Type::WellKnown("any".to_owned()),
        "duration" => Type::WellKnown("duration".to_owned()),
        "timestamp" => Type::WellKnown("timestamp".to_owned()),
        "struct" => Type::Map(Box::new(Type::String), Box::new(Type::Dyn)),
        "value" => Type::Dyn,
        "list_value" => Type::List(Box::new(Type::Dyn)),
        "null_value" => Type::Null,
        "field_mask" => Type::List(Box::new(Type::String)),
        "empty" => Type::Message("google.protobuf.Empty".to_owned()),
        "nested_message" | "message" => suite_test_all_types_nested_message_type(type_name),
        "nested_enum" | "enum" => Type::Int,
        "nested_type" => suite_test_all_types_nested_type(type_name),
        _ => value_kind
            .strip_suffix("_wrapper")
            .and_then(suite_test_all_types_scalar_type)
            .map(|wrapped| Type::Wrapper(Box::new(wrapped)))
            .or_else(|| suite_test_all_types_scalar_type(value_kind))
            .unwrap_or(Type::Dyn),
    }
}

fn suite_test_all_types_scalar_type(value_kind: &str) -> Option<Type> {
    match value_kind {
        "int32" | "int64" | "sint32" | "sint64" | "sfixed32" | "sfixed64" => Some(Type::Int),
        "uint32" | "uint64" | "fixed32" | "fixed64" => Some(Type::Uint),
        "float" | "double" => Some(Type::Double),
        "bool" => Some(Type::Bool),
        "string" | "string_piece" | "cord" => Some(Type::String),
        "bytes" => Some(Type::Bytes),
        _ => None,
    }
}

fn add_suite_extension_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    let mut configured_extensions: BTreeMap<&'static str, (String, String)> = BTreeMap::new();
    for extension in &env.extensions {
        if is_supported_suite_extension(&extension.name, &extension.version) {
            let canonical_name = canonical_suite_extension_name(&extension.name)
                .expect("supported suite extension has canonical name");
            let key = suite_extension_key(canonical_name, &extension.version);
            let version_identity = suite_extension_version_identity(&extension.version);
            if let Some((configured_identity, configured_key)) =
                configured_extensions.get(canonical_name)
            {
                if configured_identity != &version_identity {
                    type_env.unsupported.push(format!(
                        "env.extensions:{key} conflicts with already configured {configured_key}"
                    ));
                    continue;
                }
            } else {
                configured_extensions.insert(canonical_name, (version_identity, key.clone()));
            }
            type_env.extensions.push(key);
        } else {
            let key = suite_extension_key(&extension.name, &extension.version);
            type_env.unsupported.push(format!("env.extensions:{key}"));
        }
    }
}

fn suite_extension_key(name: &str, version: &str) -> String {
    if version.is_empty() {
        name.to_owned()
    } else {
        format!("{name}@{version}")
    }
}

fn suite_extension_version_identity(version: &str) -> String {
    // An omitted suite extension version means "latest" in the upstream
    // environment config flow. Treat it as identical to the explicit marker so
    // duplicate-version validation does not reject equivalent metadata.
    if version.is_empty() {
        "latest".to_owned()
    } else {
        version.to_owned()
    }
}

fn is_supported_suite_extension(name: &str, version: &str) -> bool {
    // The native environment currently enables the promoted CEL extension
    // subset unconditionally. Suite `env.extensions` entries for those
    // libraries are therefore metadata, while unknown extension names still
    // fail closed so future fixtures cannot silently execute under the wrong
    // environment.
    canonical_suite_extension_name(name).is_some() && is_valid_suite_extension_version(version)
}

fn canonical_suite_extension_name(name: &str) -> Option<&'static str> {
    // Accept the CEL-Go ExtensionOptionFactory spelling for promoted libraries
    // and normalize it to the short internal key. The runner's version
    // preflight uses these canonical keys, so full names such as
    // `cel.lib.ext.math@0` must become `math@0` before evaluation.
    Some(match name {
        "bindings" | "cel.lib.ext.cel.bindings" => "bindings",
        "block" => "block",
        "comprehensions" | "cel.lib.ext.comprev2" | "two-var-comprehensions" => "comprehensions",
        "encoders" | "cel.lib.ext.encoders" => "encoders",
        "lists" | "cel.lib.ext.lists" => "lists",
        "math" | "cel.lib.ext.math" => "math",
        "network" => "network",
        "optional" | "cel.lib.ext.optional" => "optional",
        "protos" | "cel.lib.ext.protos" => "protos",
        "regex" | "cel.lib.ext.regex" => "regex",
        "sets" | "cel.lib.ext.sets" => "sets",
        "strings" | "cel.lib.ext.strings" => "strings",
        _ => return None,
    })
}

fn is_valid_suite_extension_version(version: &str) -> bool {
    // Reference environment config files use either the moving `latest`
    // marker or a numeric version. Other strings are rejected so future
    // versioned fixtures do not silently run with the current latest subset.
    version.is_empty() || version == "latest" || version.parse::<u32>().is_ok()
}

const MACRO_CALL_TRACKING_FEATURE: &str = "cel.feature.macro_call_tracking";
const CROSS_TYPE_NUMERIC_COMPARISONS_FEATURE: &str = "cel.feature.cross_type_numeric_comparisons";
const BACKTICK_ESCAPE_SYNTAX_FEATURE: &str = "cel.feature.backtick_escape_syntax";
const JSON_FIELD_NAMES_FEATURE: &str = "cel.feature.json_field_names";

const DURATION_VALIDATOR: &str = "cel.validator.duration";
const REGEX_VALIDATOR: &str = "cel.validator.matches";
const TIMESTAMP_VALIDATOR: &str = "cel.validator.timestamp";
const HOMOGENEOUS_LITERALS_VALIDATOR: &str = "cel.validator.homogeneous_literals";
const COMPREHENSION_NESTING_LIMIT_VALIDATOR: &str = "cel.validator.comprehension_nesting_limit";

fn add_suite_feature_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    for feature in &env.features {
        let name = feature.name.trim();
        match (name, feature.enabled) {
            (MACRO_CALL_TRACKING_FEATURE, true) => {
                type_env.macro_call_tracking = true;
                type_env
                    .features
                    .push(MACRO_CALL_TRACKING_FEATURE.to_owned());
            }
            (CROSS_TYPE_NUMERIC_COMPARISONS_FEATURE, true) => type_env
                .features
                .push(CROSS_TYPE_NUMERIC_COMPARISONS_FEATURE.to_owned()),
            (BACKTICK_ESCAPE_SYNTAX_FEATURE, true) => type_env
                .features
                .push(BACKTICK_ESCAPE_SYNTAX_FEATURE.to_owned()),
            (JSON_FIELD_NAMES_FEATURE, true) => {
                type_env.json_field_names = true;
                type_env.features.push(JSON_FIELD_NAMES_FEATURE.to_owned());
            }
            (CROSS_TYPE_NUMERIC_COMPARISONS_FEATURE, false) => {
                // CEL-Go documents that disabled cross-type numeric
                // comparisons still allow dynamic operands to use the runtime
                // numeric comparison path. The native suite importer accepts
                // the disabled flag as metadata while the native checker
                // rejects statically typed cross-domain numeric relations.
                type_env.cross_type_numeric_comparisons_disabled = true;
            }
            (MACRO_CALL_TRACKING_FEATURE, false) => {
                // Disabled macro-call tracking explicitly preserves the
                // default no-tracking behavior; it should not make the suite
                // case unsupported.
            }
            (BACKTICK_ESCAPE_SYNTAX_FEATURE | JSON_FIELD_NAMES_FEATURE, false) => {
                // Disabled known feature flags preserve the default native
                // environment for this slice. Unknown disabled flags still
                // fail closed below because their semantic impact is unknown.
            }
            ("", _) => type_env
                .unsupported
                .push("env.features:<missing>".to_owned()),
            (name, false) => type_env
                .unsupported
                .push(format!("env.features:{name}:disabled")),
            (name, true) => type_env.unsupported.push(format!("env.features:{name}")),
        }
    }

    if env.enable_macro_call_tracking {
        type_env.macro_call_tracking = true;
        type_env
            .features
            .push(MACRO_CALL_TRACKING_FEATURE.to_owned());
    }
}

fn add_suite_validator_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    for validator in &env.validators {
        let name = validator.name.trim();
        if name.is_empty() {
            type_env
                .unsupported
                .push("env.validators:<missing>".to_owned());
            continue;
        }
        if !is_supported_suite_validator(name) {
            type_env.unsupported.push(format!("env.validators:{name}"));
            continue;
        }
        let config = match suite_validator_config(validator) {
            Ok(config) => config,
            Err(reason) => {
                type_env
                    .unsupported
                    .push(format!("env.validators:{name}.{reason}"));
                continue;
            }
        };
        if name == COMPREHENSION_NESTING_LIMIT_VALIDATOR && !config.contains_key("limit") {
            type_env
                .unsupported
                .push(format!("env.validators:{name}.limit"));
            continue;
        }
        type_env.validators.push(SuiteValidator {
            name: name.to_owned(),
            config,
        });
    }
}

fn is_supported_suite_validator(name: &str) -> bool {
    matches!(
        name,
        DURATION_VALIDATOR
            | REGEX_VALIDATOR
            | TIMESTAMP_VALIDATOR
            | HOMOGENEOUS_LITERALS_VALIDATOR
            | COMPREHENSION_NESTING_LIMIT_VALIDATOR
    )
}

fn suite_validator_config(
    validator: &pb::env_config::Validator,
) -> Result<BTreeMap<String, ValidatorConfigValue>, String> {
    let mut config = BTreeMap::new();
    for (key, value) in &validator.config {
        let value = suite_validator_config_value(value)
            .ok_or_else(|| format!("config.{key}:unsupported"))?;
        config.insert(key.clone(), value);
    }
    Ok(config)
}

fn suite_validator_config_value(value: &PbJsonValue) -> Option<ValidatorConfigValue> {
    match value.kind.as_ref()? {
        pb_struct_value::Kind::NullValue(_) => Some(ValidatorConfigValue::Null),
        pb_struct_value::Kind::NumberValue(value) if value.fract() == 0.0 => {
            Some(ValidatorConfigValue::Number(*value as i64))
        }
        pb_struct_value::Kind::StringValue(value) => {
            Some(ValidatorConfigValue::String(value.clone()))
        }
        pb_struct_value::Kind::BoolValue(value) => Some(ValidatorConfigValue::Bool(*value)),
        pb_struct_value::Kind::NumberValue(_)
        | pb_struct_value::Kind::StructValue(_)
        | pb_struct_value::Kind::ListValue(_) => None,
        _ => None,
    }
}

fn add_suite_stdlib_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    let Some(stdlib) = env.stdlib.as_ref() else {
        return;
    };

    let metadata = StdlibSubset {
        disabled: stdlib.disabled,
        disable_macros: stdlib.disable_macros,
        include_macros: stdlib.include_macros.clone(),
        exclude_macros: stdlib.exclude_macros.clone(),
        include_functions: stdlib
            .include_functions
            .iter()
            .map(|decl| decl.name.clone())
            .collect(),
        include_function_overloads: stdlib_function_overload_map(&stdlib.include_functions),
        exclude_functions: stdlib
            .exclude_functions
            .iter()
            .map(|decl| decl.name.clone())
            .collect(),
        exclude_function_overloads: stdlib_function_overload_map(&stdlib.exclude_functions),
    };

    // A suite can spell the default CEL environment as `env { stdlib {} }`.
    // The native runner enforces supported macro and function subsets by
    // validating the parsed tree before compilation. Name-only declarations are
    // accepted for whole functions, function declarations may narrow by
    // overload ID, and non-function declaration forms fail closed because
    // LibrarySubset function lists are semantically function-only.
    if metadata.disabled {
        type_env.no_std_env = true;
    }
    if stdlib
        .include_functions
        .iter()
        .any(stdlib_function_decl_has_unsupported_overloads)
    {
        type_env
            .unsupported
            .push("env.stdlib.include_functions.overloads".to_owned());
    }
    if stdlib
        .include_functions
        .iter()
        .any(stdlib_function_decl_has_non_function_kind)
    {
        type_env
            .unsupported
            .push("env.stdlib.include_functions.non_function".to_owned());
    }
    if stdlib
        .exclude_functions
        .iter()
        .any(stdlib_function_decl_has_unsupported_overloads)
    {
        type_env
            .unsupported
            .push("env.stdlib.exclude_functions.overloads".to_owned());
    }
    if stdlib
        .exclude_functions
        .iter()
        .any(stdlib_function_decl_has_non_function_kind)
    {
        type_env
            .unsupported
            .push("env.stdlib.exclude_functions.non_function".to_owned());
    }
    type_env.stdlib = Some(metadata);
}

fn stdlib_function_overload_map(decls: &[pb::checked::Decl]) -> BTreeMap<String, Vec<String>> {
    let mut overloads = BTreeMap::<String, Vec<String>>::new();
    for decl in decls {
        let ids = stdlib_function_decl_overload_ids(decl);
        if !ids.is_empty() {
            overloads.entry(decl.name.clone()).or_default().extend(ids);
        }
    }
    for ids in overloads.values_mut() {
        ids.sort();
        ids.dedup();
    }
    overloads
}

fn stdlib_function_decl_overload_ids(decl: &pb::checked::Decl) -> Vec<String> {
    let Some(pb::checked::decl::Decl_kind::Function(function)) = decl.decl_kind.as_ref() else {
        return Vec::new();
    };
    function
        .overloads
        .iter()
        .filter(|overload| !overload.overload_id.is_empty())
        .map(|overload| overload.overload_id.clone())
        .collect()
}

fn stdlib_function_decl_has_unsupported_overloads(decl: &pb::checked::Decl) -> bool {
    matches!(
        decl.decl_kind.as_ref(),
        Some(pb::checked::decl::Decl_kind::Function(function))
            if function
                .overloads
                .iter()
                .any(|overload| overload.overload_id.is_empty())
    )
}

fn stdlib_function_decl_has_non_function_kind(decl: &pb::checked::Decl) -> bool {
    matches!(
        decl.decl_kind.as_ref(),
        Some(pb::checked::decl::Decl_kind::Ident(_))
    )
}

fn add_suite_standard_declarations_metadata(
    env: &pb::env_config::Environment,
    type_env: &mut TypeEnv,
) {
    if env.disable_standard_cel_declarations {
        type_env.no_std_env = true;
    }
}

fn add_suite_import_metadata(env: &pb::env_config::Environment, type_env: &mut TypeEnv) {
    for import in &env.imports {
        let Some((alias, qualified)) = suite_import_alias(&import.name) else {
            type_env
                .unsupported
                .push(format!("env.imports:{}", import.name));
            continue;
        };
        match type_env.imports.get(&alias) {
            Some(existing) if existing != &qualified => {
                type_env.unsupported.push(format!("env.imports:{alias}"));
            }
            _ => {
                type_env.imports.insert(alias, qualified);
            }
        }
    }
}

fn suite_import_alias(type_name: &str) -> Option<(String, String)> {
    let qualified = type_name.trim().trim_start_matches('.').to_owned();
    let alias = qualified.rsplit('.').next()?.to_owned();
    // env_config.proto defines imports as qualified type names. A bare name
    // cannot prove which package or descriptor scope should own the alias, so
    // fail closed instead of treating it as a self-import.
    (qualified.contains('.') && !alias.is_empty()).then_some((alias, qualified))
}

fn add_suite_env_unsupported_features(
    env: &pb::env_config::Environment,
    type_env: &mut TypeEnv,
    message_type_extension_consumed: bool,
) {
    // Suite environments can describe imports, extension libraries, validator
    // hooks, descriptor sets, feature toggles, and standard-library controls.
    // The current native runner can consume declarations, imports, scoped
    // context-variable metadata, context-variable descriptor fields, supported
    // extension metadata, supported feature metadata, supported validators,
    // default stdlib metadata, no-stdlib metadata, and container metadata, so
    // every other present feature is surfaced as a precise fail-closed checker
    // reason.
    if env.message_type_extension.as_ref().is_some() && !message_type_extension_consumed {
        type_env
            .unsupported
            .push("env.message_type_extension".to_owned());
    }
}

fn suite_bindings_from_proto(
    input: &std::collections::HashMap<String, pb::suite::InputValue>,
    enum_mode: EnumValueMode,
    container: Option<&str>,
    type_env: &TypeEnv,
) -> (
    BTreeMap<String, Value>,
    BTreeMap<String, UnknownSet>,
    Vec<String>,
) {
    let mut bindings = BTreeMap::new();
    let unknown_bindings = BTreeMap::new();
    let mut unsupported = Vec::new();
    let mut expression_inputs = BTreeMap::<String, String>::new();

    for (name, input_value) in input {
        match input_value.kind.as_ref() {
            Some(pb::suite::input_value::Kind::Value(value)) => {
                if let Some(value) = value_from_proto_with_type_env(value, enum_mode, type_env) {
                    bindings.insert(name.clone(), value);
                } else {
                    unsupported.push(name.clone());
                }
            }
            Some(pb::suite::input_value::Kind::Expr(expr)) => {
                expression_inputs.insert(name.clone(), expr.clone());
            }
            None => unsupported.push(name.clone()),
        }
    }

    // suite.proto evaluates expression-valued inputs in the same runtime
    // environment as the test expression. Protobuf maps do not preserve source
    // order, so resolve these bindings to a fixed point instead of relying on
    // input iteration order for dependency chains like a = b + 1, b = x + 1.
    while !expression_inputs.is_empty() {
        let mut resolved_names = Vec::new();
        for (name, expr) in &expression_inputs {
            if let Some(value) =
                evaluate_suite_expr(expr, &bindings, container, type_env, enum_mode)
            {
                bindings.insert(name.clone(), value);
                resolved_names.push(name.clone());
            }
        }

        if resolved_names.is_empty() {
            unsupported.extend(expression_inputs.into_keys());
            break;
        }

        for name in resolved_names {
            expression_inputs.remove(&name);
        }
    }

    unsupported.sort();
    (bindings, unknown_bindings, unsupported)
}

fn evaluate_suite_expr(
    expr: &str,
    bindings: &BTreeMap<String, Value>,
    container: Option<&str>,
    type_env: &TypeEnv,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    if !type_env.unsupported.is_empty() {
        return None;
    }

    let mut builder = Env::builder();
    if let Some(container) = container {
        builder = builder.with_container(container.to_owned());
    }
    if enum_mode == EnumValueMode::Strong {
        builder = builder.with_proto_enum_semantics(ProtoEnumSemantics::Strong);
    }
    for (name, ty) in &type_env.variables {
        builder = builder.with_variable(name.clone(), ty.clone());
    }
    for (name, decl) in &type_env.functions {
        builder = builder.with_function(name.clone(), decl.clone());
    }
    for (type_name, fields) in &type_env.message_fields {
        builder = builder.with_message_type_fields(type_name.clone(), fields.clone());
    }
    for (type_name, defaults) in
        descriptor_field_defaults_for_type_env(type_env, proto_enum_semantics_from_mode(enum_mode))
    {
        builder = builder.with_message_type_field_defaults(type_name, defaults);
    }
    for imported_type in type_env.imports.values() {
        builder = builder.with_type_import(imported_type.clone());
    }
    let env = builder.build();

    // Suite expression fields, both variable inputs and expected-result
    // expressions, are evaluated in the same test environment as the primary
    // expression. The importer resolves them into concrete values so the
    // runner can keep a single simple-case execution path and still fail
    // closed on unsupported expressions.
    let program = env.compile(expr).ok()?;
    let mut activation = Activation::new();
    for (name, value) in bindings {
        activation.insert(name.clone(), value.clone());
    }
    program.eval(&activation).ok()
}

fn proto_enum_semantics_from_mode(enum_mode: EnumValueMode) -> ProtoEnumSemantics {
    match enum_mode {
        EnumValueMode::LegacyInt => ProtoEnumSemantics::LegacyInt,
        EnumValueMode::Strong => ProtoEnumSemantics::Strong,
    }
}

fn suite_input_context_bindings_from_proto(
    input_context: &pb::suite::InputContext,
    bindings: &mut BTreeMap<String, Value>,
    container: Option<&str>,
    type_env: &TypeEnv,
    enum_mode: EnumValueMode,
) -> Vec<String> {
    match input_context.input_context_kind.as_ref() {
        Some(pb::suite::input_context::Input_context_kind::ContextExpr(expr)) => {
            suite_flatten_input_context_value(
                evaluate_suite_expr(expr, bindings, container, type_env, enum_mode),
                "input_context",
                bindings,
            )
        }
        Some(pb::suite::input_context::Input_context_kind::ContextMessage(message)) => {
            suite_flatten_input_context_value(
                value_from_any_with_type_env(message, enum_mode, type_env),
                "input_context.context_message",
                bindings,
            )
        }
        None => vec!["input_context".to_owned()],
    }
}

fn suite_flatten_input_context_value(
    value: Option<Value>,
    unsupported_reason: &str,
    bindings: &mut BTreeMap<String, Value>,
) -> Vec<String> {
    let Some(Value::Object { fields, .. }) = value else {
        return vec![unsupported_reason.to_owned()];
    };

    // suite.proto input contexts expose fields from the context proto message
    // as top-level activation variables. Flatten only decoded message/object
    // values; scalar or unsupported context payloads stay fail-closed so they
    // cannot silently act like bindings.
    for (field, value) in fields.iter() {
        bindings.insert(field.clone(), value.clone());
    }
    Vec::new()
}

fn expected_result_from_suite_proto(
    test: &pb::suite::TestCase,
    enum_mode: EnumValueMode,
    bindings: &BTreeMap<String, Value>,
    container: Option<&str>,
    type_env: &TypeEnv,
) -> Option<ExpectedResult> {
    use pb::suite::test_output::Result_kind;

    let deduced_type = test.deduced_type.as_ref().and_then(type_key_from_proto);
    match test
        .output
        .as_ref()
        .and_then(|output| output.result_kind.as_ref())
    {
        Some(Result_kind::ResultValue(value)) => {
            let value = value_from_proto_with_type_env(value, enum_mode, type_env)
                .map(ConformanceValue::from)?;
            if let Some(deduced_type) = deduced_type {
                Some(ExpectedResult::Typed(TypedExpectedResult {
                    value,
                    deduced_type,
                }))
            } else {
                Some(ExpectedResult::Value(value))
            }
        }
        Some(Result_kind::ResultExpr(expr)) => {
            let value = ConformanceValue::from(evaluate_suite_expr(
                expr, bindings, container, type_env, enum_mode,
            )?);
            if let Some(deduced_type) = deduced_type {
                Some(ExpectedResult::Typed(TypedExpectedResult {
                    value,
                    deduced_type,
                }))
            } else {
                Some(ExpectedResult::Value(value))
            }
        }
        Some(Result_kind::EvalError(error_set)) => {
            Some(ExpectedResult::EvalError(error_set_messages(error_set)))
        }
        Some(Result_kind::Unknown(unknown)) => Some(ExpectedResult::Unknown(unknown.exprs.clone())),
        None => deduced_type.map(|deduced_type| ExpectedResult::TypeOnly { deduced_type }),
    }
}

fn suite_test_is_check_only(test: &pb::suite::TestCase) -> bool {
    test.deduced_type.as_ref().is_some()
        && test
            .output
            .as_ref()
            .and_then(|output| output.result_kind.as_ref())
            .is_none()
}

fn expected_result_from_proto(
    test: &pb::simple::SimpleTest,
    enum_mode: EnumValueMode,
) -> Option<ExpectedResult> {
    use pb::simple::simple_test::Result_matcher;

    match test.result_matcher.as_ref() {
        None => Some(ExpectedResult::default()),
        Some(Result_matcher::Value(value)) => value_from_proto(value, enum_mode)
            .map(ConformanceValue::from)
            .map(ExpectedResult::Value),
        Some(Result_matcher::EvalError(error_set)) => {
            Some(ExpectedResult::EvalError(error_set_messages(error_set)))
        }
        Some(Result_matcher::AnyEvalErrors(matcher)) => Some(ExpectedResult::AnyEvalErrors(
            error_set_matcher_messages(matcher),
        )),
        Some(Result_matcher::Unknown(unknown)) => {
            Some(ExpectedResult::Unknown(unknown.exprs.clone()))
        }
        Some(Result_matcher::AnyUnknowns(matcher)) => matcher
            .unknowns
            .first()
            .map(|unknown| ExpectedResult::Unknown(unknown.exprs.clone())),
        Some(Result_matcher::TypedResult(typed)) => {
            let deduced_type = type_key_from_proto(&typed.deduced_type)?;
            if let Some(result) = typed.result.as_ref() {
                return value_from_proto(result, enum_mode).map(|value| {
                    ExpectedResult::Typed(TypedExpectedResult {
                        value: ConformanceValue::from(value),
                        deduced_type,
                    })
                });
            }
            Some(ExpectedResult::TypeOnly { deduced_type })
        }
    }
}

fn type_key_from_proto(value: &pb::checked::Type) -> Option<String> {
    use pb::checked::type_::{PrimitiveType, Type_kind, WellKnownType};

    match value.type_kind.as_ref()? {
        Type_kind::Dyn(_) => Some("dyn".to_owned()),
        Type_kind::Null(_) => Some("null".to_owned()),
        Type_kind::Primitive(primitive) => match primitive.enum_value_or_default() {
            PrimitiveType::BOOL => Some("bool".to_owned()),
            PrimitiveType::INT64 => Some("int".to_owned()),
            PrimitiveType::UINT64 => Some("uint".to_owned()),
            PrimitiveType::DOUBLE => Some("double".to_owned()),
            PrimitiveType::STRING => Some("string".to_owned()),
            PrimitiveType::BYTES => Some("bytes".to_owned()),
            PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED => None,
        },
        Type_kind::Wrapper(primitive) => primitive_type_key(primitive.enum_value_or_default())
            .map(|key| format!("wrapper<{key}>")),
        Type_kind::WellKnown(well_known) => match well_known.enum_value_or_default() {
            WellKnownType::ANY => Some("well_known<any>".to_owned()),
            WellKnownType::TIMESTAMP => Some("well_known<timestamp>".to_owned()),
            WellKnownType::DURATION => Some("well_known<duration>".to_owned()),
            WellKnownType::WELL_KNOWN_TYPE_UNSPECIFIED => None,
        },
        Type_kind::ListType(list) => {
            let elem = type_key_from_proto(list.elem_type.as_ref()?)?;
            Some(format!("list<{elem}>"))
        }
        Type_kind::MapType(map) => {
            let key = type_key_from_proto(map.key_type.as_ref()?)?;
            let value = type_key_from_proto(map.value_type.as_ref()?)?;
            Some(format!("map<{key},{value}>"))
        }
        Type_kind::MessageType(message) => Some(format!("message<{message}>")),
        Type_kind::AbstractType(abstract_type) => {
            let params = abstract_type
                .parameter_types
                .iter()
                .map(type_key_from_proto)
                .collect::<Option<Vec<_>>>()?
                .join(",");
            Some(format!("abstract<{}:{params}>", abstract_type.name))
        }
        Type_kind::TypeParam(param) => Some(format!("param<{param}>")),
        Type_kind::Type(inner) => type_key_from_proto(inner).map(|inner| format!("type<{inner}>")),
        Type_kind::Function(_) | Type_kind::Error(_) => Some("dyn".to_owned()),
    }
}

fn primitive_type_key(value: pb::checked::type_::PrimitiveType) -> Option<&'static str> {
    use pb::checked::type_::PrimitiveType;

    match value {
        PrimitiveType::BOOL => Some("bool"),
        PrimitiveType::INT64 => Some("int"),
        PrimitiveType::UINT64 => Some("uint"),
        PrimitiveType::DOUBLE => Some("double"),
        PrimitiveType::STRING => Some("string"),
        PrimitiveType::BYTES => Some("bytes"),
        PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED => None,
    }
}

/// Sentinel prefix for proto2 singular-field marker declarations.
///
/// The conformance service test adapter encodes proto2 singular field
/// membership as ident declarations whose names start with this prefix,
/// followed by the fully-qualified message type name and field name separated
/// by a dot.  `type_env_from_proto` recognises this prefix and populates
/// `TypeEnv::proto2_singular_fields` so `env_from_type_env` in service.rs can
/// grant explicit presence to zero-value scalars in proto2 messages.
const PROTO2_SINGULAR_MARKER_PREFIX: &str = "__proto2_singular__";

/// The conformance service test adapter encodes oneof field membership as ident
/// declarations whose names start with this prefix, followed by the
/// fully-qualified message type name and field name separated by a dot.
/// `type_env_from_proto` recognises this prefix and populates
/// `TypeEnv::oneof_fields` so `env_from_type_env` in service.rs can grant
/// explicit presence to zero-value oneof scalar members in proto3 messages (and
/// proto3 optional-keyword fields, which the compiler encodes as synthetic oneof
/// members).
pub(crate) const ONEOF_MEMBER_MARKER_PREFIX: &str = "__oneof_member__";

pub(crate) fn type_env_from_proto(decls: &[pb::checked::Decl]) -> TypeEnv {
    let mut type_env = TypeEnv::default();
    let mut overload_ids = BTreeSet::new();
    for decl in decls {
        // Decode proto2 singular-field marker declarations before the regular
        // merge path, which would otherwise record them as unsupported variables.
        if let Some(rest) = decl.name.strip_prefix(PROTO2_SINGULAR_MARKER_PREFIX) {
            // The remainder is `{type_name}.{field_name}`. Split on the LAST
            // dot so that type names with dots (e.g. `example.Proto2Counter`)
            // are handled correctly.
            if let Some((type_name, field_name)) = rest.rsplit_once('.') {
                type_env
                    .proto2_singular_fields
                    .entry(type_name.to_owned())
                    .or_default()
                    .insert(field_name.to_owned());
            }
            continue;
        }
        // Decode oneof-member marker declarations before the regular merge path.
        if let Some(rest) = decl.name.strip_prefix(ONEOF_MEMBER_MARKER_PREFIX) {
            if let Some((type_name, field_name)) = rest.rsplit_once('.') {
                type_env
                    .oneof_fields
                    .entry(type_name.to_owned())
                    .or_default()
                    .insert(field_name.to_owned());
            }
            continue;
        }
        merge_type_env_decl(&mut type_env, decl, &mut overload_ids);
    }
    type_env.unsupported.sort();
    type_env
}

fn type_env_from_fallback_blocks(blocks: Vec<String>) -> TypeEnv {
    let mut type_env = TypeEnv::default();
    let mut overload_ids = BTreeSet::new();
    for body in blocks {
        let normalized = normalize_textproto_for_rust_protobuf(&body);
        match protobuf::text_format::parse_from_str::<pb::checked::Decl>(&normalized) {
            Ok(decl) => merge_type_env_decl(&mut type_env, &decl, &mut overload_ids),
            Err(error) => type_env
                .unsupported
                .push(format!("unparsed type_env declaration: {error}")),
        }
    }
    type_env.unsupported.sort();
    type_env
}

fn merge_type_env_decl(
    type_env: &mut TypeEnv,
    decl: &pb::checked::Decl,
    overload_ids: &mut BTreeSet<String>,
) {
    match decl.decl_kind.as_ref() {
        Some(pb::checked::decl::Decl_kind::Ident(ident)) => {
            if let Some(ty) = ident.type_.as_ref().and_then(type_from_proto) {
                type_env.variables.insert(decl.name.clone(), ty);
            } else {
                type_env
                    .unsupported
                    .push(format!("{}: unsupported identifier type", decl.name));
            }
        }
        Some(pb::checked::decl::Decl_kind::Function(function)) => {
            merge_function_decl(type_env, &decl.name, function, overload_ids);
        }
        None => type_env
            .unsupported
            .push(format!("{}: missing declaration kind", decl.name)),
    }
}

fn merge_function_decl(
    type_env: &mut TypeEnv,
    name: &str,
    function: &pb::checked::decl::FunctionDecl,
    overload_ids: &mut BTreeSet<String>,
) {
    let mut overloads = Vec::with_capacity(function.overloads.len());
    let mut accepted_param_sets: Vec<(usize, bool, Vec<Type>)> = Vec::new();
    for (index, overload) in function.overloads.iter().enumerate() {
        if overload.overload_id.is_empty() {
            // checked.proto requires overload IDs because CheckedExpr references
            // report resolved function overloads by ID. Suite declarations that
            // omit them are ambiguous metadata, so reject them rather than
            // inventing conformance-only identities.
            type_env
                .unsupported
                .push(format!("{name}: overload {index} missing overload_id"));
            continue;
        }
        if !overload_ids.insert(overload.overload_id.clone()) {
            // checked.proto requires overload IDs to be globally unique because
            // Reference.overload_id points back to a single declared overload.
            type_env.unsupported.push(format!(
                "{name}: duplicate overload_id {}",
                overload.overload_id
            ));
            continue;
        }
        let Some(result_type) = overload.result_type.as_ref().and_then(type_from_proto) else {
            type_env.unsupported.push(format!(
                "{name}: overload {index} has unsupported result type"
            ));
            continue;
        };
        let Some(params) = overload
            .params
            .iter()
            .map(type_from_proto)
            .collect::<Option<Vec<_>>>()
        else {
            type_env.unsupported.push(format!(
                "{name}: overload {index} has unsupported parameter type"
            ));
            continue;
        };
        if let Some(previous_index) = accepted_param_sets.iter().find_map(
            |(previous_index, is_instance_function, existing_params)| {
                (*is_instance_function == overload.is_instance_function
                    && erased_decl_types_overlap(existing_params, &params))
                .then_some(*previous_index)
            },
        ) {
            // checked.proto rejects overloads whose parameter types overlap
            // after type-parameter erasure because such declarations cannot
            // identify a single overload_id for every checked call.
            type_env.unsupported.push(format!(
                "{name}: overload {index} overlaps overload {previous_index} after type-parameter erasure"
            ));
            continue;
        }
        let mut native_overload = FunctionOverload::new(params, result_type);
        if overload.is_instance_function {
            native_overload = native_overload.with_instance_function();
        }
        accepted_param_sets.push((
            index,
            overload.is_instance_function,
            native_overload.params().to_vec(),
        ));
        overloads.push(native_overload.with_overload_id(overload.overload_id.clone()));
    }

    let unsupported_prefix = format!("{name}:");
    if overloads.is_empty() {
        if !type_env
            .unsupported
            .iter()
            .any(|reason| reason.starts_with(&unsupported_prefix))
        {
            type_env.unsupported.push(format!(
                "{name}: function declaration has no supported overloads"
            ));
        }
    } else if !type_env
        .unsupported
        .iter()
        .any(|reason| reason.starts_with(&unsupported_prefix))
    {
        type_env
            .functions
            .insert(name.to_owned(), FunctionDecl::new(overloads));
    }
}

fn erased_decl_types_overlap(left: &[Type], right: &[Type]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| erased_type_overlaps(left, right))
}

fn erased_type_overlaps(left: &Type, right: &Type) -> bool {
    if matches!(left, Type::Dyn | Type::TypeParam(_))
        || matches!(right, Type::Dyn | Type::TypeParam(_))
    {
        return true;
    }
    if left == right {
        return true;
    }

    match (left, right) {
        (Type::List(left), Type::List(right)) => erased_type_overlaps(left, right),
        (Type::Map(left_key, left_value), Type::Map(right_key, right_value)) => {
            erased_type_overlaps(left_key, right_key)
                && erased_type_overlaps(left_value, right_value)
        }
        (Type::Type(left), Type::Type(right)) => erased_type_overlaps(left, right),
        (Type::Wrapper(left), Type::Wrapper(right)) => erased_type_overlaps(left, right),
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner)) => {
            erased_type_overlaps(inner, other)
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
        ) if left_name == right_name && left_params.len() == right_params.len() => left_params
            .iter()
            .zip(right_params)
            .all(|(left, right)| erased_type_overlaps(left, right)),
        _ => false,
    }
}

fn type_from_proto(value: &pb::checked::Type) -> Option<Type> {
    use pb::checked::type_::Type_kind;

    match value.type_kind.as_ref()? {
        Type_kind::Dyn(_) => Some(Type::Dyn),
        Type_kind::Null(_) => Some(Type::Null),
        Type_kind::Primitive(primitive) => {
            primitive_type_from_proto(primitive.enum_value_or_default())
        }
        Type_kind::Wrapper(primitive) => {
            primitive_type_from_proto(primitive.enum_value_or_default())
                .map(|inner| Type::Wrapper(Box::new(inner)))
        }
        Type_kind::ListType(list) => Some(Type::List(Box::new(type_from_proto(
            list.elem_type.as_ref()?,
        )?))),
        Type_kind::MapType(map) => Some(Type::Map(
            Box::new(type_from_proto(map.key_type.as_ref()?)?),
            Box::new(type_from_proto(map.value_type.as_ref()?)?),
        )),
        Type_kind::MessageType(message) => Some(Type::Message(message.clone())),
        Type_kind::WellKnown(well_known) => {
            well_known_type_from_proto(well_known.enum_value_or_default())
        }
        Type_kind::AbstractType(abstract_type) => Some(Type::Abstract {
            name: abstract_type.name.clone(),
            parameters: abstract_type
                .parameter_types
                .iter()
                .map(type_from_proto)
                .collect::<Option<Vec<_>>>()?,
        }),
        Type_kind::TypeParam(param) => Some(Type::TypeParam(param.clone())),
        Type_kind::Type(inner) => Some(Type::Type(Box::new(type_from_proto(inner)?))),
        Type_kind::Function(_) | Type_kind::Error(_) => None,
    }
}

fn well_known_type_from_proto(value: pb::checked::type_::WellKnownType) -> Option<Type> {
    use pb::checked::type_::WellKnownType;

    match value {
        WellKnownType::ANY => Some(Type::WellKnown("any".to_owned())),
        WellKnownType::TIMESTAMP => Some(Type::WellKnown("timestamp".to_owned())),
        WellKnownType::DURATION => Some(Type::WellKnown("duration".to_owned())),
        WellKnownType::WELL_KNOWN_TYPE_UNSPECIFIED => None,
    }
}

fn primitive_type_from_proto(value: pb::checked::type_::PrimitiveType) -> Option<Type> {
    use pb::checked::type_::PrimitiveType;

    match value {
        PrimitiveType::BOOL => Some(Type::Bool),
        PrimitiveType::INT64 => Some(Type::Int),
        PrimitiveType::UINT64 => Some(Type::Uint),
        PrimitiveType::DOUBLE => Some(Type::Double),
        PrimitiveType::STRING => Some(Type::String),
        PrimitiveType::BYTES => Some(Type::Bytes),
        PrimitiveType::PRIMITIVE_TYPE_UNSPECIFIED => None,
    }
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn bindings_from_proto(
    test: &pb::simple::SimpleTest,
    enum_mode: EnumValueMode,
) -> (
    BTreeMap<String, Value>,
    BTreeMap<String, UnknownSet>,
    Vec<String>,
) {
    let mut bindings = BTreeMap::new();
    let mut unknown_bindings = BTreeMap::new();
    let mut unsupported = Vec::new();

    for (name, expr_value) in &test.bindings {
        insert_binding_from_expr_value(
            name.clone(),
            expr_value,
            enum_mode,
            &mut bindings,
            &mut unknown_bindings,
            &mut unsupported,
        );
    }

    unsupported.sort();
    (bindings, unknown_bindings, unsupported)
}

fn bindings_from_fallback_blocks(
    blocks: Vec<String>,
    enum_mode: EnumValueMode,
) -> (
    BTreeMap<String, Value>,
    BTreeMap<String, UnknownSet>,
    Vec<String>,
) {
    let mut bindings = BTreeMap::new();
    let mut unknown_bindings = BTreeMap::new();
    let mut unsupported = Vec::new();

    for body in blocks {
        let Some(name) = parse_quoted_field(&body, "key") else {
            unsupported.push("<missing binding key>".to_owned());
            continue;
        };
        let Some(value_body) = find_block_body(&body, "value") else {
            unsupported.push(name);
            continue;
        };
        let normalized = normalize_textproto_for_rust_protobuf(&value_body);
        match protobuf::text_format::parse_from_str::<pb::eval::ExprValue>(&normalized) {
            Ok(expr_value) => insert_binding_from_expr_value(
                name,
                &expr_value,
                enum_mode,
                &mut bindings,
                &mut unknown_bindings,
                &mut unsupported,
            ),
            Err(_) => unsupported.push(name),
        }
    }

    unsupported.sort();
    (bindings, unknown_bindings, unsupported)
}

fn insert_binding_from_expr_value(
    name: String,
    expr_value: &pb::eval::ExprValue,
    enum_mode: EnumValueMode,
    bindings: &mut BTreeMap<String, Value>,
    unknown_bindings: &mut BTreeMap<String, UnknownSet>,
    unsupported: &mut Vec<String>,
) {
    match expr_value.kind.as_ref() {
        Some(pb::eval::expr_value::Kind::Value(value)) => {
            if let Some(value) = value_from_proto(value, enum_mode) {
                bindings.insert(name, value);
            } else {
                unsupported.push(name);
            }
        }
        Some(pb::eval::expr_value::Kind::Unknown(unknown)) => {
            unknown_bindings.insert(name, UnknownSet::new(unknown.exprs.clone()));
        }
        _ => unsupported.push(name),
    }
}

fn error_set_messages(error_set: &pb::eval::ErrorSet) -> Vec<String> {
    error_set
        .errors
        .iter()
        .filter(|status| !status.message.is_empty())
        .map(|status| status.message.clone())
        .collect()
}

fn error_set_matcher_messages(matcher: &pb::simple::ErrorSetMatcher) -> Vec<Vec<String>> {
    matcher.errors.iter().map(error_set_messages).collect()
}

fn value_from_proto(value: &pb::value::Value, enum_mode: EnumValueMode) -> Option<Value> {
    match value.kind.as_ref()? {
        pb::value::value::Kind::NullValue(_) => Some(Value::Null),
        pb::value::value::Kind::BoolValue(value) => Some(Value::Bool(*value)),
        pb::value::value::Kind::Int64Value(value) => Some(Value::Int(*value)),
        pb::value::value::Kind::Uint64Value(value) => Some(Value::Uint(*value)),
        pb::value::value::Kind::DoubleValue(value) => Some(Value::Double(*value)),
        pb::value::value::Kind::StringValue(value) => Some(Value::String(value.as_str().into())),
        pb::value::value::Kind::BytesValue(value) => Some(Value::Bytes(value.as_slice().into())),
        pb::value::value::Kind::EnumValue(value) => Some(Value::Enum {
            type_name: value.type_.clone(),
            value: value.value,
        }),
        pb::value::value::Kind::TypeValue(value) => Some(Value::Type(value.clone())),
        pb::value::value::Kind::ObjectValue(value) => value_from_any(value, enum_mode),
        pb::value::value::Kind::ListValue(list) => list
            .values
            .iter()
            .map(|value| value_from_proto(value, enum_mode))
            .collect::<Option<Vec<_>>>()
            .map(|values| Value::List(values.into())),
        pb::value::value::Kind::MapValue(map) => map
            .entries
            .iter()
            .map(|entry| {
                Some((
                    value_from_proto(entry.key.as_ref()?, enum_mode)?,
                    value_from_proto(entry.value.as_ref()?, enum_mode)?,
                ))
            })
            .collect::<Option<Vec<_>>>()
            .map(|entries| Value::Map(MapValue::from_entries(entries))),
    }
}

fn value_from_proto_with_type_env(
    value: &pb::value::Value,
    enum_mode: EnumValueMode,
    type_env: &TypeEnv,
) -> Option<Value> {
    match value.kind.as_ref()? {
        pb::value::value::Kind::ObjectValue(value) => {
            value_from_any_with_type_env(value, enum_mode, type_env)
        }
        pb::value::value::Kind::ListValue(list) => list
            .values
            .iter()
            .map(|value| value_from_proto_with_type_env(value, enum_mode, type_env))
            .collect::<Option<Vec<_>>>()
            .map(|values| Value::List(values.into())),
        pb::value::value::Kind::MapValue(map) => map
            .entries
            .iter()
            .map(|entry| {
                Some((
                    value_from_proto_with_type_env(entry.key.as_ref()?, enum_mode, type_env)?,
                    value_from_proto_with_type_env(entry.value.as_ref()?, enum_mode, type_env)?,
                ))
            })
            .collect::<Option<Vec<_>>>()
            .map(|entries| Value::Map(MapValue::from_entries(entries))),
        _ => value_from_proto(value, enum_mode),
    }
}

fn value_from_any(
    value: &protobuf::well_known_types::any::Any,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    if is_protobuf_wrapper_type_url(&value.type_url) {
        // Wrapper-typed conformance bindings are encoded as Any extensions,
        // but CEL evaluates the bound value as the wrapper's primitive payload.
        return descriptor_free_object_from_any(value, enum_mode)?.to_protobuf_wrapper_value();
    }
    match value.type_url.as_str() {
        "type.googleapis.com/google.protobuf.Duration" => {
            let (seconds, nanos) = decode_seconds_nanos_message(&value.value)?;
            Some(Value::Duration { seconds, nanos })
        }
        "type.googleapis.com/google.protobuf.Timestamp" => {
            let (seconds, nanos) = decode_seconds_nanos_message(&value.value)?;
            u32::try_from(nanos)
                .ok()
                .map(|nanos| Value::Timestamp { seconds, nanos })
        }
        "type.googleapis.com/google.protobuf.Any" => parse_any_well_known_message(value)
            .and_then(|value| value_from_google_protobuf_any(&value)),
        "type.googleapis.com/google.protobuf.Value" => parse_any_well_known_message(value)
            .and_then(|value| value_from_well_known_json_value(&value)),
        "type.googleapis.com/google.protobuf.ListValue" => parse_any_well_known_message(value)
            .and_then(|value| value_from_well_known_json_list(&value)),
        "type.googleapis.com/google.protobuf.Struct" => parse_any_well_known_message(value)
            .and_then(|value| value_from_well_known_json_struct(&value)),
        _ => descriptor_free_object_from_any(value, enum_mode),
    }
}

fn value_from_any_with_type_env(
    value: &protobuf::well_known_types::any::Any,
    enum_mode: EnumValueMode,
    type_env: &TypeEnv,
) -> Option<Value> {
    // Suite-format cases can attach FileDescriptorSet metadata to the
    // environment. Prefer that metadata for arbitrary Any payloads, then fall
    // back to the older fixture-scoped decoders for the vendored simple corpus.
    descriptor_backed_object_from_any(
        value,
        enum_mode,
        &type_env.message_fields,
        &type_env.message_fields_by_number,
        &type_env.enum_constants,
        &type_env.extension_fields,
    )
    .or_else(|| value_from_any(value, enum_mode))
}

fn descriptor_backed_object_from_any(
    value: &protobuf::well_known_types::any::Any,
    enum_mode: EnumValueMode,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_fields_by_number: &BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    enum_constants: &BTreeMap<String, ProtoEnumConstant>,
    extension_fields: &DescriptorExtensionsByName,
) -> Option<Value> {
    let type_name = value.type_url.strip_prefix("type.googleapis.com/")?;
    // Accept messages that have either regular fields or extension fields
    // registered for the target type.
    let known_type =
        message_fields.contains_key(type_name) || extension_fields.contains_key(type_name);
    known_type.then_some(())?;
    let text_context = DescriptorTextContext {
        message_fields,
        message_fields_by_number,
        enum_constants,
        extension_fields,
        enum_mode,
    };
    let fields = std::str::from_utf8(&value.value)
        .ok()
        .and_then(|body| parse_descriptor_backed_object_fields(type_name, body, &text_context))
        .or_else(|| {
            parse_descriptor_backed_wire_object(
                type_name,
                &value.value,
                message_fields,
                message_fields_by_number,
                extension_fields,
                enum_mode,
            )
        })?;
    Some(Value::Object {
        type_name: type_name.to_owned(),
        fields: fields.into(),
    })
}

fn parse_any_well_known_message<M>(value: &protobuf::well_known_types::any::Any) -> Option<M>
where
    M: protobuf::MessageFull,
{
    // rust-protobuf preserves unknown Any extension payloads from textproto as
    // text bytes. Try real wire bytes first so this also works for binary Any
    // fixtures, then fall back to the text body used by cel-spec files.
    M::parse_from_bytes(&value.value).ok().or_else(|| {
        let body = std::str::from_utf8(&value.value).ok()?;
        protobuf::text_format::parse_from_str::<M>(body).ok()
    })
}

fn value_from_google_protobuf_any(value: &PbAny) -> Option<Value> {
    let type_name = value.type_url.strip_prefix("type.googleapis.com/")?;
    if is_conformance_test_all_types(type_name) {
        return value_from_conformance_test_all_types_wire(type_name, &value.value);
    }
    Some(Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            (
                "type_url".to_owned(),
                Value::String(value.type_url.as_str().into()),
            ),
            (
                "value".to_owned(),
                Value::Bytes(value.value.as_slice().into()),
            ),
        ]
        .into(),
    })
}

fn is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(
        type_name,
        "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes"
    )
}

fn value_from_well_known_json_value(value: &PbJsonValue) -> Option<Value> {
    match value.kind.as_ref() {
        None | Some(pb_struct_value::Kind::NullValue(_)) => Some(Value::Null),
        Some(pb_struct_value::Kind::NumberValue(value)) => Some(Value::Double(*value)),
        Some(pb_struct_value::Kind::StringValue(value)) => {
            Some(Value::String(value.as_str().into()))
        }
        Some(pb_struct_value::Kind::BoolValue(value)) => Some(Value::Bool(*value)),
        Some(pb_struct_value::Kind::StructValue(value)) => value_from_well_known_json_struct(value),
        Some(pb_struct_value::Kind::ListValue(value)) => value_from_well_known_json_list(value),
        // rust-protobuf marks generated WKT oneofs as non-exhaustive, so keep
        // unknown future JSON value kinds unsupported instead of guessing.
        Some(_) => None,
    }
}

fn value_from_well_known_json_struct(value: &PbStruct) -> Option<Value> {
    let mut fields = value.fields.iter().collect::<Vec<_>>();
    // protobuf map field iteration order is not stable. Sort Struct keys so
    // generated conformance values remain deterministic across runs.
    fields.sort_by_key(|(key, _)| *key);

    fields
        .into_iter()
        .map(|(key, value)| {
            Some((
                Value::String(key.as_str().into()),
                value_from_well_known_json_value(value)?,
            ))
        })
        .collect::<Option<Vec<_>>>()
        .map(|entries| Value::Map(MapValue::from_entries(entries)))
}

fn value_from_well_known_json_list(value: &PbListValue) -> Option<Value> {
    value
        .values
        .iter()
        .map(value_from_well_known_json_value)
        .collect::<Option<Vec<_>>>()
        .map(|values| Value::List(values.into()))
}

fn is_protobuf_wrapper_type_url(type_url: &str) -> bool {
    matches!(
        type_url,
        "type.googleapis.com/google.protobuf.BoolValue"
            | "type.googleapis.com/google.protobuf.BytesValue"
            | "type.googleapis.com/google.protobuf.DoubleValue"
            | "type.googleapis.com/google.protobuf.FloatValue"
            | "type.googleapis.com/google.protobuf.Int32Value"
            | "type.googleapis.com/google.protobuf.Int64Value"
            | "type.googleapis.com/google.protobuf.StringValue"
            | "type.googleapis.com/google.protobuf.UInt32Value"
            | "type.googleapis.com/google.protobuf.UInt64Value"
    )
}

fn descriptor_free_object_from_any(
    value: &protobuf::well_known_types::any::Any,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    // cel-spec encodes expected protobuf objects as Any extensions. Until the
    // protobuf descriptor slice exists, compare only the preserved flat text
    // body so explicit message-literal cases can still be promoted.
    let type_name = value
        .type_url
        .strip_prefix("type.googleapis.com/")?
        .to_owned();
    let body = std::str::from_utf8(&value.value).ok()?;
    let fields = parse_descriptor_free_object_fields(&type_name, body, enum_mode)?;

    Some(Value::Object {
        type_name,
        fields: fields.into(),
    })
}

fn parse_descriptor_free_object_fields(
    type_name: &str,
    body: &str,
    enum_mode: EnumValueMode,
) -> Option<Vec<(String, Value)>> {
    let mut parser = DescriptorFreeObjectParser::new(type_name, body, enum_mode);
    let mut fields = Vec::new();

    loop {
        parser.skip_separators();
        if parser.is_eof() {
            return Some(fields);
        }

        let name = parser.parse_field_name()?;
        parser.skip_separators();
        let value = parser.parse_field_value(&name)?;
        push_descriptor_free_object_field(&mut fields, name, value);
    }
}

fn push_descriptor_free_object_field(
    fields: &mut Vec<(String, Value)>,
    name: String,
    value: Value,
) {
    if name == "repeated_nested_enum" {
        // Textproto serializes repeated enum fields as adjacent scalar labels.
        // The descriptor-free expected-value model exposes the CEL field as a
        // list so it can be compared with message literals evaluated natively.
        if let Some(existing) = fields
            .iter_mut()
            .find_map(|(field, value)| (field == &name).then_some(value))
        {
            if let Value::List(existing_values) = existing {
                let mut merged = existing_values.to_vec();
                merged.push(value);
                *existing = Value::List(merged.into());
                return;
            }
        }
        fields.push((name, Value::List(vec![value].into())));
        return;
    }

    // Protobuf map fields are serialized as repeated entry messages in
    // textproto. The descriptor-free parser represents each entry as a one-item
    // CEL map, then merges adjacent entries under the same field name so field
    // selection observes the whole map.
    if let Value::Map(next_entries) = value {
        if let Some(existing) = fields
            .iter_mut()
            .find_map(|(field, value)| (field == &name).then_some(value))
        {
            if let Value::Map(existing_entries) = existing {
                let mut merged = existing_entries.clone().into_entries();
                merged.extend(next_entries.into_entries());
                *existing = Value::Map(MapValue::from_entries(merged));
                return;
            }
        }
        fields.push((name, Value::Map(next_entries)));
        return;
    }

    fields.push((name, value));
}

fn parse_descriptor_backed_object_fields(
    type_name: &str,
    body: &str,
    context: &DescriptorTextContext<'_>,
) -> Option<Vec<(String, Value)>> {
    // This is still a textproto importer, not a general protobuf reflection
    // runtime. It uses descriptor-derived field types so suite fixtures with
    // arbitrary message names can exercise the same map/nested/scalar behavior
    // as the hard-coded conformance message bridge.
    let field_types = context.message_fields.get(type_name);
    let mut parser = DescriptorFreeObjectParser::new(type_name, body, context.enum_mode);
    let mut fields = Vec::new();

    loop {
        parser.skip_separators();
        if parser.is_eof() {
            return Some(fields);
        }

        let name = parser.parse_field_name()?;

        // A bracketed name that contains a dot is a fully-qualified extension
        // reference (e.g., `[example.score]` or `[example.Scope.label]`).  Try
        // the extension registry first so the short name is exposed as the CEL
        // field name, then fall back to the regular per-type field map for
        // ordinary field names.
        let (field_type, descriptor_field_owned) = if let Some(ext_field) = context
            .extension_fields
            .get(type_name)
            .and_then(|ext_map| ext_map.get(&name))
        {
            (ext_field.ty.clone(), Some(ext_field.clone()))
        } else {
            let ft = field_types?.get(&name)?.clone();
            (ft, None)
        };
        let descriptor_field_ref =
            descriptor_field_by_name(context.message_fields_by_number, type_name, &name);
        let descriptor_field = descriptor_field_owned.as_ref().or(descriptor_field_ref);

        // When the name came from the extension registry, expose it under the
        // short field name so that CEL selection (e.g., `score`) finds it.
        let exposed_name = descriptor_field
            .map(|f| f.name.clone())
            .unwrap_or_else(|| name.clone());

        parser.skip_separators();
        let value =
            parser.parse_descriptor_backed_field_value(&field_type, descriptor_field, context)?;
        push_descriptor_backed_object_field(&mut fields, exposed_name, value, &field_type);
    }
}

fn descriptor_field_by_name<'a>(
    message_fields_by_number: &'a BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    type_name: &str,
    field_name: &str,
) -> Option<&'a DescriptorField> {
    message_fields_by_number
        .get(type_name)?
        .values()
        .find(|field| field.name == field_name)
}

fn push_descriptor_backed_object_field(
    fields: &mut Vec<(String, Value)>,
    name: String,
    value: Value,
    field_type: &Type,
) {
    match (field_type, value) {
        (Type::List(_), Value::List(next_values)) => {
            if let Some(existing) = fields
                .iter_mut()
                .find_map(|(field, value)| (field == &name).then_some(value))
            {
                if let Value::List(existing_values) = existing {
                    let mut merged = existing_values.to_vec();
                    merged.extend(next_values.iter().cloned());
                    *existing = Value::List(merged.into());
                    return;
                }
            }
            fields.push((name, Value::List(next_values)));
        }
        (_, Value::Map(next_entries)) => {
            if let Some(existing) = fields
                .iter_mut()
                .find_map(|(field, value)| (field == &name).then_some(value))
            {
                if let Value::Map(existing_entries) = existing {
                    let mut merged = existing_entries.clone().into_entries();
                    merged.extend(next_entries.into_entries());
                    *existing = Value::Map(MapValue::from_entries(merged));
                    return;
                }
            }
            fields.push((name, Value::Map(next_entries)));
        }
        (_, value) => fields.push((name, value)),
    }
}

fn parse_descriptor_backed_wire_object(
    type_name: &str,
    bytes: &[u8],
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_fields_by_number: &BTreeMap<String, BTreeMap<i32, DescriptorField>>,
    extension_fields: &DescriptorExtensionsByName,
    enum_mode: EnumValueMode,
) -> Option<Vec<(String, Value)>> {
    // This is a conformance-suite bridge for binary Any fixtures, not the
    // general protobuf provider. It deliberately fails closed for descriptor
    // shapes the currently promoted suite cases do not cover.
    //
    // A message that only has extension fields (no regular fields) has no entry
    // in `message_fields_by_number`; allow that case via `unwrap_or_default`.
    let empty_by_number = BTreeMap::new();
    let fields_by_number = message_fields_by_number
        .get(type_name)
        .unwrap_or(&empty_by_number);
    let mut index = 0usize;
    let mut fields = Vec::new();
    let context = DescriptorWireContext {
        message_fields,
        message_fields_by_number,
        extension_fields,
        enum_mode,
    };

    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = i32::try_from(key >> 3).ok()?;
        let wire_type = key & 0x07;

        // First check regular fields by number; if not found, fall back to the
        // extension registry by scanning for a matching field number.
        let field = if let Some(f) = fields_by_number.get(&field_number) {
            f
        } else if let Some(ext_field) = extension_fields
            .get(type_name)
            .and_then(|ext_map| ext_map.values().find(|f| f.number == field_number))
        {
            ext_field
        } else {
            skip_wire_field(bytes, &mut index, wire_type)?;
            continue;
        };
        let value = parse_descriptor_backed_wire_field(
            &field.ty,
            Some(field),
            Some(field.proto_type),
            wire_type,
            bytes,
            &mut index,
            &context,
        )?;
        push_descriptor_backed_object_field(&mut fields, field.name.clone(), value, &field.ty);
    }

    Some(fields)
}

fn parse_descriptor_backed_wire_field(
    field_type: &Type,
    descriptor_field: Option<&DescriptorField>,
    proto_type: Option<field_descriptor_proto::Type>,
    wire_type: u64,
    bytes: &[u8],
    index: &mut usize,
    context: &DescriptorWireContext<'_>,
) -> Option<Value> {
    match field_type {
        Type::Map(key_type, value_type) => {
            if wire_type != 2 {
                return None;
            }
            let entry = read_length_delimited_field(bytes, index)?;
            let entry_type = descriptor_field.and_then(|field| field.message_type.as_deref());
            parse_descriptor_backed_wire_map_entry(entry, key_type, value_type, entry_type, context)
        }
        Type::Wrapper(inner) => {
            if wire_type != 2 {
                return None;
            }
            descriptor_wrapper_wire_value(inner, read_length_delimited_field(bytes, index)?)
        }
        Type::WellKnown(name) => {
            if wire_type != 2 {
                return None;
            }
            descriptor_well_known_wire_value(name, read_length_delimited_field(bytes, index)?)
        }
        Type::Message(type_name) => {
            if wire_type != 2 {
                return None;
            }
            let message = read_length_delimited_field(bytes, index)?;
            Some(Value::Object {
                type_name: type_name.clone(),
                fields: parse_descriptor_backed_wire_object(
                    type_name,
                    message,
                    context.message_fields,
                    context.message_fields_by_number,
                    context.extension_fields,
                    context.enum_mode,
                )?
                .into(),
            })
        }
        Type::List(element_type) => {
            if wire_type == 2 && descriptor_backed_wire_type_is_packable(element_type, proto_type) {
                return parse_descriptor_backed_packed_wire_list(
                    element_type,
                    proto_type,
                    bytes,
                    index,
                );
            }
            let value = parse_descriptor_backed_wire_field(
                element_type,
                descriptor_field,
                proto_type,
                wire_type,
                bytes,
                index,
                context,
            )?;
            Some(Value::List(vec![value].into()))
        }
        _ => parse_descriptor_backed_wire_scalar(field_type, proto_type, wire_type, bytes, index),
    }
}

fn descriptor_well_known_wire_value(name: &str, bytes: &[u8]) -> Option<Value> {
    match name {
        "duration" => {
            let (seconds, nanos) = decode_seconds_nanos_message(bytes)?;
            Some(Value::Duration { seconds, nanos })
        }
        "timestamp" => {
            let (seconds, nanos) = decode_seconds_nanos_message(bytes)?;
            u32::try_from(nanos)
                .ok()
                .map(|nanos| Value::Timestamp { seconds, nanos })
        }
        // Descriptor-backed Any fields decode the nested well-known message
        // into the same CEL object shape used by top-level Any fixtures.
        "any" => PbAny::parse_from_bytes(bytes)
            .ok()
            .and_then(|value| value_from_google_protobuf_any(&value)),
        "field_mask" => descriptor_field_mask_wire_value(bytes),
        "empty" => descriptor_empty_wire_value(bytes),
        // Descriptor-backed JSON well-known fields carry nested protobuf
        // messages on the wire, but CEL exposes them as native dyn/map/list
        // values just like top-level Any-packed JSON well-known messages.
        "struct" => PbStruct::parse_from_bytes(bytes)
            .ok()
            .and_then(|value| value_from_well_known_json_struct(&value)),
        "list_value" => PbListValue::parse_from_bytes(bytes)
            .ok()
            .and_then(|value| value_from_well_known_json_list(&value)),
        "value" => PbJsonValue::parse_from_bytes(bytes)
            .ok()
            .and_then(|value| value_from_well_known_json_value(&value)),
        _ => None,
    }
}

fn descriptor_well_known_text_value(
    name: &str,
    body: &str,
    context: &DescriptorTextContext<'_>,
) -> Option<Value> {
    match name {
        "duration" => descriptor_seconds_nanos_text_value(name, body),
        "timestamp" => descriptor_seconds_nanos_text_value(name, body),
        "any" => descriptor_any_text_value(body, context),
        "field_mask" => descriptor_field_mask_text_value(body),
        "empty" => descriptor_empty_text_value(body),
        "struct" => parse_well_known_text::<PbStruct>(body)
            .and_then(|value| value_from_well_known_json_struct(&value)),
        "list_value" => parse_well_known_text::<PbListValue>(body)
            .and_then(|value| value_from_well_known_json_list(&value)),
        "value" => parse_well_known_text::<PbJsonValue>(body)
            .and_then(|value| value_from_well_known_json_value(&value)),
        _ => None,
    }
}

fn descriptor_any_text_value(body: &str, context: &DescriptorTextContext<'_>) -> Option<Value> {
    parse_well_known_text::<PbAny>(body)
        .and_then(|value| value_from_google_protobuf_any(&value))
        .or_else(|| descriptor_any_extension_text_value(body, context))
}

fn descriptor_any_extension_text_value(
    body: &str,
    context: &DescriptorTextContext<'_>,
) -> Option<Value> {
    // Text-format Any commonly uses a bracketed type URL field whose body is
    // the embedded message in textproto form. The conformance runner keeps the
    // public CEL value as google.protobuf.Any, but it must pack that embedded
    // body into canonical wire bytes so `value` has the same shape as binary
    // Any fixtures.
    let mut parser = DescriptorFreeObjectParser::new("", body, context.enum_mode);
    parser.skip_separators();
    let type_url = parser.parse_field_name()?;
    let type_name = type_url.strip_prefix("type.googleapis.com/")?;
    context
        .message_fields
        .contains_key(type_name)
        .then_some(())?;
    parser.skip_separators();
    if parser.consume(':').is_some() {
        parser.skip_separators();
    }
    let payload_body = parser.parse_braced_block()?;
    parser.skip_separators();
    parser.is_eof().then_some(())?;

    let fields = parse_descriptor_backed_object_fields(type_name, &payload_body, context)?;
    let value = encode_descriptor_backed_object_fields(type_name, &fields, context)?;
    Some(Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            ("type_url".to_owned(), Value::String(type_url.into())),
            ("value".to_owned(), Value::Bytes(value.into())),
        ]
        .into(),
    })
}

fn descriptor_seconds_nanos_text_value(name: &str, body: &str) -> Option<Value> {
    // Duration and Timestamp textproto values share the same seconds/nanos
    // field layout. Decode only those canonical fields so unexpected WKT text
    // shapes fail closed instead of being treated as empty defaults.
    let mut parser = DescriptorFreeObjectParser::new("", body, EnumValueMode::LegacyInt);
    let mut seconds = 0i64;
    let mut nanos = 0i32;

    loop {
        parser.skip_separators();
        if parser.is_eof() {
            return match name {
                "duration" => Some(Value::Duration { seconds, nanos }),
                "timestamp" => u32::try_from(nanos)
                    .ok()
                    .map(|nanos| Value::Timestamp { seconds, nanos }),
                _ => None,
            };
        }
        let field = parser.parse_field_name()?;
        parser.skip_separators();
        parser.consume(':')?;
        parser.skip_separators();
        let value = parser.parse_scalar_value()?;
        match (field.as_str(), value) {
            ("seconds", Value::Int(value)) => seconds = value,
            ("nanos", Value::Int(value)) => nanos = i32::try_from(value).ok()?,
            _ => return None,
        }
    }
}

fn descriptor_field_mask_text_value(body: &str) -> Option<Value> {
    // Textproto FieldMask values are represented as repeated `paths` fields;
    // CEL compares FieldMask values through the same JSON comma-string form
    // used by the binary descriptor bridge.
    let mut parser = DescriptorFreeObjectParser::new("", body, EnumValueMode::LegacyInt);
    let mut paths = Vec::new();

    loop {
        parser.skip_separators();
        if parser.is_eof() {
            return Some(Value::String(paths.join(",").into()));
        }
        let name = parser.parse_field_name()?;
        if name != "paths" {
            return None;
        }
        parser.skip_separators();
        parser.consume(':')?;
        parser.skip_separators();
        let Value::String(path) = parser.parse_scalar_value()? else {
            return None;
        };
        paths.push(path);
    }
}

fn descriptor_empty_text_value(body: &str) -> Option<Value> {
    // Empty has no declared fields. Accept an empty textproto block and keep an
    // object value so CEL presence/equality can distinguish it from null.
    let mut parser = DescriptorFreeObjectParser::new("", body, EnumValueMode::LegacyInt);
    parser.skip_separators();
    parser.is_eof().then(|| Value::Object {
        type_name: "google.protobuf.Empty".to_owned(),
        fields: Vec::new().into(),
    })
}

fn descriptor_field_mask_wire_value(bytes: &[u8]) -> Option<Value> {
    // CEL exposes FieldMask through its JSON string representation in the
    // existing WKT fixtures, so descriptor-backed fields use the same adapter.
    let mut index = 0usize;
    let mut paths = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        match field_number {
            1 if wire_type == 2 => {
                paths.push(
                    String::from_utf8(read_length_delimited_field(bytes, &mut index)?.to_vec())
                        .ok()?,
                );
            }
            _ => skip_wire_field(bytes, &mut index, wire_type)?,
        }
    }
    Some(Value::String(paths.join(",").into()))
}

fn descriptor_empty_wire_value(bytes: &[u8]) -> Option<Value> {
    // Empty has no declared fields; preserve presence at the containing object
    // field by returning an object value even when the payload is empty.
    let mut index = 0usize;
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        skip_wire_field(bytes, &mut index, key & 0x07)?;
    }
    Some(Value::Object {
        type_name: "google.protobuf.Empty".to_owned(),
        fields: Vec::new().into(),
    })
}

fn descriptor_wrapper_wire_value(inner: &Type, bytes: &[u8]) -> Option<Value> {
    let mut index = 0usize;
    let mut value = None;

    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        match field_number {
            1 => {
                value = Some(parse_descriptor_backed_wire_scalar(
                    inner, None, wire_type, bytes, &mut index,
                )?);
            }
            _ => skip_wire_field(bytes, &mut index, wire_type)?,
        }
    }

    value.or_else(|| descriptor_wrapper_default(inner))
}

fn descriptor_wrapper_text_value(
    inner: &Type,
    descriptor_field: Option<&DescriptorField>,
    body: &str,
) -> Option<Value> {
    // Textproto wrapper messages use an optional scalar `value` field. Decode
    // them through the same primitive CEL view used by binary suite fixtures,
    // while keeping empty wrapper blocks as explicit protobuf defaults.
    let mut parser = DescriptorFreeObjectParser::new("", body, EnumValueMode::LegacyInt);
    parser.skip_separators();
    if parser.is_eof() {
        return descriptor_wrapper_default(inner);
    }

    let field = parser.parse_field_name()?;
    if field != "value" {
        return None;
    }
    parser.skip_separators();
    parser.consume(':')?;
    parser.skip_separators();
    let value = if matches!(inner, Type::Bytes) {
        parser
            .parse_quoted_bytes()
            .map(|bytes| Value::Bytes(bytes.into()))
    } else {
        parser.parse_scalar_value()
    }?;
    let value = coerce_descriptor_scalar_value(inner, value)?;
    parser.skip_separators();
    parser
        .is_eof()
        .then(|| adapt_descriptor_wrapper_text_payload(descriptor_field, value))?
}

fn adapt_descriptor_wrapper_text_payload(
    descriptor_field: Option<&DescriptorField>,
    value: Value,
) -> Option<Value> {
    match descriptor_field.and_then(|field| field.message_type.as_deref()) {
        Some("google.protobuf.FloatValue") => match value {
            Value::Double(value) => Some(Value::Double(f64::from(value as f32))),
            other => Some(other),
        },
        Some("google.protobuf.Int32Value") => match value {
            Value::Int(value) => i32::try_from(value)
                .ok()
                .map(|value| Value::Int(value.into())),
            other => Some(other),
        },
        Some("google.protobuf.UInt32Value") => match value {
            Value::Uint(value) => u32::try_from(value)
                .ok()
                .map(|value| Value::Uint(value.into())),
            other => Some(other),
        },
        _ => Some(value),
    }
}

fn descriptor_wrapper_default(inner: &Type) -> Option<Value> {
    match inner {
        Type::Bool => Some(Value::Bool(false)),
        Type::Bytes => Some(Value::Bytes(Vec::new().into())),
        Type::Double => Some(Value::Double(0.0)),
        Type::Int => Some(Value::Int(0)),
        Type::String => Some(Value::String(String::new().into())),
        Type::Uint => Some(Value::Uint(0)),
        _ => None,
    }
}

fn descriptor_backed_wire_type_is_packable(
    field_type: &Type,
    proto_type: Option<field_descriptor_proto::Type>,
) -> bool {
    // Packed repeated decoding must use the protobuf scalar kind rather than
    // the CEL type: fixed32/fixed64 share CEL uint but use fixed-width wire data.
    if let Some(proto_type) = proto_type {
        return matches!(
            proto_type,
            field_descriptor_proto::Type::TYPE_DOUBLE
                | field_descriptor_proto::Type::TYPE_FLOAT
                | field_descriptor_proto::Type::TYPE_INT64
                | field_descriptor_proto::Type::TYPE_UINT64
                | field_descriptor_proto::Type::TYPE_INT32
                | field_descriptor_proto::Type::TYPE_FIXED64
                | field_descriptor_proto::Type::TYPE_FIXED32
                | field_descriptor_proto::Type::TYPE_BOOL
                | field_descriptor_proto::Type::TYPE_UINT32
                | field_descriptor_proto::Type::TYPE_ENUM
                | field_descriptor_proto::Type::TYPE_SFIXED32
                | field_descriptor_proto::Type::TYPE_SFIXED64
                | field_descriptor_proto::Type::TYPE_SINT32
                | field_descriptor_proto::Type::TYPE_SINT64
        );
    }

    match field_type {
        Type::Bool | Type::Int | Type::Uint | Type::Double | Type::Null => true,
        Type::Wrapper(inner) => descriptor_backed_wire_type_is_packable(inner, None),
        _ => false,
    }
}

fn parse_descriptor_backed_packed_wire_list(
    element_type: &Type,
    proto_type: Option<field_descriptor_proto::Type>,
    bytes: &[u8],
    index: &mut usize,
) -> Option<Value> {
    let packed = read_length_delimited_field(bytes, index)?;
    let mut packed_index = 0usize;
    let mut values = Vec::new();

    while packed_index < packed.len() {
        values.push(parse_descriptor_backed_packed_wire_scalar(
            element_type,
            proto_type,
            packed,
            &mut packed_index,
        )?);
    }

    Some(Value::List(values.into()))
}

fn parse_descriptor_backed_packed_wire_scalar(
    element_type: &Type,
    proto_type: Option<field_descriptor_proto::Type>,
    bytes: &[u8],
    index: &mut usize,
) -> Option<Value> {
    if let Some(proto_type) = proto_type {
        let wire_type = descriptor_backed_packed_scalar_wire_type(proto_type)?;
        return parse_descriptor_backed_wire_scalar(
            element_type,
            Some(proto_type),
            wire_type,
            bytes,
            index,
        );
    }

    match element_type {
        Type::Bool | Type::Int | Type::Uint | Type::Null => {
            parse_descriptor_backed_wire_scalar(element_type, None, 0, bytes, index)
        }
        Type::Double => parse_descriptor_backed_wire_scalar(element_type, None, 1, bytes, index),
        Type::Wrapper(inner) => {
            parse_descriptor_backed_packed_wire_scalar(inner, proto_type, bytes, index)
        }
        _ => None,
    }
}

fn descriptor_backed_packed_scalar_wire_type(
    proto_type: field_descriptor_proto::Type,
) -> Option<u64> {
    Some(match proto_type {
        field_descriptor_proto::Type::TYPE_DOUBLE
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED64 => 1,
        field_descriptor_proto::Type::TYPE_FLOAT
        | field_descriptor_proto::Type::TYPE_FIXED32
        | field_descriptor_proto::Type::TYPE_SFIXED32 => 5,
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_BOOL
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_ENUM
        | field_descriptor_proto::Type::TYPE_SINT32
        | field_descriptor_proto::Type::TYPE_SINT64 => 0,
        field_descriptor_proto::Type::TYPE_STRING
        | field_descriptor_proto::Type::TYPE_GROUP
        | field_descriptor_proto::Type::TYPE_MESSAGE
        | field_descriptor_proto::Type::TYPE_BYTES => return None,
    })
}

fn parse_descriptor_backed_wire_map_entry(
    bytes: &[u8],
    key_type: &Type,
    value_type: &Type,
    entry_type: Option<&str>,
    context: &DescriptorWireContext<'_>,
) -> Option<Value> {
    let mut index = 0usize;
    // Protobuf map entries are ordinary messages on the wire. Use their field
    // descriptors so fixed-width, zig-zag, and future descriptor-sensitive
    // key/value kinds decode with the right wire scalar rules.
    let key_descriptor = entry_type.and_then(|type_name| {
        descriptor_field_by_name(context.message_fields_by_number, type_name, "key")
    });
    let value_descriptor = entry_type.and_then(|type_name| {
        descriptor_field_by_name(context.message_fields_by_number, type_name, "value")
    });
    let mut key = None;
    let mut value = None;

    while index < bytes.len() {
        let field_key = read_varint(bytes, &mut index)?;
        let field_number = field_key >> 3;
        let wire_type = field_key & 0x07;
        match field_number {
            1 => {
                key = Some(parse_descriptor_backed_wire_field(
                    key_type,
                    key_descriptor,
                    key_descriptor.map(|field| field.proto_type),
                    wire_type,
                    bytes,
                    &mut index,
                    context,
                )?);
            }
            2 => {
                value = Some(parse_descriptor_backed_wire_field(
                    value_type,
                    value_descriptor,
                    value_descriptor.map(|field| field.proto_type),
                    wire_type,
                    bytes,
                    &mut index,
                    context,
                )?);
            }
            _ => skip_wire_field(bytes, &mut index, wire_type)?,
        }
    }

    Some(Value::Map(MapValue::from_entries(vec![(key?, value?)])))
}

fn parse_descriptor_backed_wire_scalar(
    field_type: &Type,
    proto_type: Option<field_descriptor_proto::Type>,
    wire_type: u64,
    bytes: &[u8],
    index: &mut usize,
) -> Option<Value> {
    if let Some(proto_type) = proto_type {
        match proto_type {
            field_descriptor_proto::Type::TYPE_STRING
            | field_descriptor_proto::Type::TYPE_BYTES
            | field_descriptor_proto::Type::TYPE_GROUP
            | field_descriptor_proto::Type::TYPE_MESSAGE => {}
            _ => {
                return parse_descriptor_backed_proto_wire_scalar(
                    proto_type, wire_type, bytes, index,
                );
            }
        }
    }

    match field_type {
        Type::Bool if wire_type == 0 => Some(Value::Bool(read_varint(bytes, index)? != 0)),
        Type::Int if wire_type == 0 => Some(Value::Int(read_varint(bytes, index)? as i64)),
        Type::Uint if wire_type == 0 => Some(Value::Uint(read_varint(bytes, index)?)),
        Type::Double if wire_type == 1 => Some(Value::Double(f64::from_le_bytes(read_fixed_64(
            bytes, index,
        )?))),
        Type::Double if wire_type == 5 => Some(Value::Double(f64::from(f32::from_le_bytes(
            read_fixed_32(bytes, index)?,
        )))),
        Type::String if wire_type == 2 => {
            let value = read_length_delimited_field(bytes, index)?;
            String::from_utf8(value.to_vec())
                .ok()
                .map(|value| Value::String(value.into()))
        }
        Type::Bytes if wire_type == 2 => {
            let value = read_length_delimited_field(bytes, index)?;
            Some(Value::Bytes(value.into()))
        }
        Type::Null if wire_type == 0 => (read_varint(bytes, index)? == 0).then_some(Value::Null),
        Type::Wrapper(inner) => {
            parse_descriptor_backed_wire_scalar(inner, proto_type, wire_type, bytes, index)
        }
        _ => None,
    }
}

fn parse_descriptor_backed_proto_wire_scalar(
    proto_type: field_descriptor_proto::Type,
    wire_type: u64,
    bytes: &[u8],
    index: &mut usize,
) -> Option<Value> {
    // Interpret the wire payload through the original protobuf field kind, then
    // lower into the CEL value domain expected by suite-format object fixtures.
    match proto_type {
        field_descriptor_proto::Type::TYPE_DOUBLE if wire_type == 1 => Some(Value::Double(
            f64::from_le_bytes(read_fixed_64(bytes, index)?),
        )),
        field_descriptor_proto::Type::TYPE_FLOAT if wire_type == 5 => Some(Value::Double(
            f64::from(f32::from_le_bytes(read_fixed_32(bytes, index)?)),
        )),
        field_descriptor_proto::Type::TYPE_INT64 | field_descriptor_proto::Type::TYPE_INT32
            if wire_type == 0 =>
        {
            Some(Value::Int(read_varint(bytes, index)? as i64))
        }
        field_descriptor_proto::Type::TYPE_UINT64 | field_descriptor_proto::Type::TYPE_UINT32
            if wire_type == 0 =>
        {
            Some(Value::Uint(read_varint(bytes, index)?))
        }
        field_descriptor_proto::Type::TYPE_FIXED64 if wire_type == 1 => Some(Value::Uint(
            u64::from_le_bytes(read_fixed_64(bytes, index)?),
        )),
        field_descriptor_proto::Type::TYPE_FIXED32 if wire_type == 5 => Some(Value::Uint(
            u64::from(u32::from_le_bytes(read_fixed_32(bytes, index)?)),
        )),
        field_descriptor_proto::Type::TYPE_BOOL if wire_type == 0 => {
            Some(Value::Bool(read_varint(bytes, index)? != 0))
        }
        field_descriptor_proto::Type::TYPE_ENUM if wire_type == 0 => {
            Some(Value::Int(read_varint(bytes, index)? as i64))
        }
        field_descriptor_proto::Type::TYPE_SFIXED32 if wire_type == 5 => Some(Value::Int(
            i64::from(i32::from_le_bytes(read_fixed_32(bytes, index)?)),
        )),
        field_descriptor_proto::Type::TYPE_SFIXED64 if wire_type == 1 => {
            Some(Value::Int(i64::from_le_bytes(read_fixed_64(bytes, index)?)))
        }
        field_descriptor_proto::Type::TYPE_SINT32 | field_descriptor_proto::Type::TYPE_SINT64
            if wire_type == 0 =>
        {
            Some(Value::Int(decode_zig_zag(read_varint(bytes, index)?)))
        }
        field_descriptor_proto::Type::TYPE_STRING
        | field_descriptor_proto::Type::TYPE_GROUP
        | field_descriptor_proto::Type::TYPE_MESSAGE
        | field_descriptor_proto::Type::TYPE_BYTES
        | field_descriptor_proto::Type::TYPE_DOUBLE
        | field_descriptor_proto::Type::TYPE_FLOAT
        | field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32
        | field_descriptor_proto::Type::TYPE_BOOL
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_ENUM
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SINT32
        | field_descriptor_proto::Type::TYPE_SINT64 => None,
    }
}

fn decode_zig_zag(value: u64) -> i64 {
    // sint32/sint64 use protobuf zig-zag encoding to preserve small negatives.
    ((value >> 1) as i64) ^ (-((value & 1) as i64))
}

struct DescriptorFreeObjectParser {
    type_name: String,
    chars: Vec<char>,
    index: usize,
    enum_mode: EnumValueMode,
}

impl DescriptorFreeObjectParser {
    fn new(type_name: &str, input: &str, enum_mode: EnumValueMode) -> Self {
        Self {
            type_name: type_name.to_owned(),
            chars: input.chars().collect(),
            index: 0,
            enum_mode,
        }
    }

    fn is_eof(&self) -> bool {
        self.index >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.index).copied()
    }

    fn consume(&mut self, expected: char) -> Option<()> {
        if self.peek()? == expected {
            self.index += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_field_value(&mut self, field: &str) -> Option<Value> {
        if self.consume(':').is_some() {
            self.skip_separators();
            if self.peek() == Some('{') {
                let body = self.parse_braced_block()?;
                return parse_descriptor_free_message_block_value(field, &body, self.enum_mode);
            }
            if self.peek() == Some('[') {
                return self.parse_list_value(field);
            }
            // Descriptor-free expected objects have no schema lookup, so
            // scoped byte fields need textproto byte-literal decoding before
            // the generic scalar parser treats quoted input as a string.
            let value = if descriptor_free_bytes_field(&self.type_name, field) {
                self.parse_quoted_bytes()
                    .map(|bytes| Value::Bytes(bytes.into()))
            } else {
                self.parse_scalar_value()
            }
            .or_else(|| self.parse_enum_label_value(field))?;
            let value = adapt_descriptor_free_wrapper_field_value(field, value)?;
            let value = adapt_descriptor_free_conformance_scalar_field_value(
                &self.type_name,
                field,
                value,
            )?;
            return adapt_descriptor_free_enum_field_value(
                &self.type_name,
                field,
                value,
                self.enum_mode,
            );
        }
        if self.peek() == Some('{') {
            let body = self.parse_braced_block()?;
            return parse_descriptor_free_message_block_value(field, &body, self.enum_mode);
        }
        None
    }

    fn parse_descriptor_backed_field_value(
        &mut self,
        field_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        if self.consume(':').is_some() {
            self.skip_separators();
            if self.peek() == Some('{') {
                return self.parse_braced_descriptor_value(field_type, descriptor_field, context);
            }
            if self.peek() == Some('[') {
                return self.parse_bracketed_descriptor_value(
                    field_type,
                    descriptor_field,
                    context,
                );
            }
            return self.parse_scalar_or_repeated_descriptor_value(
                field_type,
                descriptor_field,
                context,
            );
        }

        if self.peek() == Some('{') {
            return self.parse_braced_descriptor_value(field_type, descriptor_field, context);
        }
        None
    }

    fn parse_braced_descriptor_value(
        &mut self,
        field_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        let body = self.parse_braced_block()?;
        match field_type {
            Type::Message(type_name) => Some(Value::Object {
                type_name: type_name.clone(),
                fields: parse_descriptor_backed_object_fields(type_name, &body, context)?.into(),
            }),
            Type::WellKnown(name) => descriptor_well_known_text_value(name, &body, context),
            Type::Wrapper(inner) => descriptor_wrapper_text_value(inner, descriptor_field, &body),
            Type::Map(key_type, value_type) => {
                let entry_type = descriptor_field.and_then(|field| field.message_type.as_deref());
                parse_descriptor_backed_map_entry(&body, key_type, value_type, entry_type, context)
            }
            Type::List(element_type) => {
                let value = descriptor_backed_repeated_element_from_braced_block(
                    &body,
                    element_type,
                    context,
                )?;
                Some(Value::List(vec![value].into()))
            }
            _ => None,
        }
    }

    fn parse_bracketed_descriptor_value(
        &mut self,
        field_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        let Type::List(element_type) = field_type else {
            return None;
        };
        let body = self.parse_bracketed_block()?;
        let mut parser = DescriptorFreeObjectParser::new(&self.type_name, &body, context.enum_mode);
        let mut values = Vec::new();

        loop {
            parser.skip_separators();
            if parser.is_eof() {
                return Some(Value::List(values.into()));
            }
            values.push(parser.parse_descriptor_backed_standalone_value(
                element_type,
                descriptor_field,
                context,
            )?);
        }
    }

    fn parse_descriptor_backed_standalone_value(
        &mut self,
        element_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        if self.peek() == Some('{') {
            let body = self.parse_braced_block()?;
            return descriptor_backed_repeated_element_from_braced_block(
                &body,
                element_type,
                context,
            );
        }
        self.parse_scalar_descriptor_value(element_type, descriptor_field, context)
    }

    fn parse_scalar_or_repeated_descriptor_value(
        &mut self,
        field_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        if let Type::List(element_type) = field_type {
            // Textproto encodes repeated scalar fields as adjacent field
            // assignments (`x: 1`, `x: 2`). Wrap each assignment so the shared
            // object-field merge path appends it to the CEL list value.
            let value =
                self.parse_scalar_descriptor_value(element_type, descriptor_field, context)?;
            return Some(Value::List(vec![value].into()));
        }
        self.parse_scalar_descriptor_value(field_type, descriptor_field, context)
    }

    fn parse_scalar_descriptor_value(
        &mut self,
        field_type: &Type,
        descriptor_field: Option<&DescriptorField>,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        if descriptor_field
            .is_some_and(|field| field.proto_type == field_descriptor_proto::Type::TYPE_ENUM)
        {
            return self
                .parse_descriptor_backed_enum_label_value(descriptor_field?, context)
                .or_else(|| {
                    let value = self.parse_scalar_value()?;
                    adapt_descriptor_backed_enum_field_value(
                        descriptor_field?,
                        value,
                        context.enum_mode,
                    )
                });
        }

        let value = if matches!(field_type, Type::Bytes) {
            self.parse_quoted_bytes()
                .map(|bytes| Value::Bytes(bytes.into()))
        } else {
            self.parse_scalar_value()
        }?;
        coerce_descriptor_scalar_value(field_type, value)
    }

    fn parse_descriptor_backed_enum_label_value(
        &mut self,
        descriptor_field: &DescriptorField,
        context: &DescriptorTextContext<'_>,
    ) -> Option<Value> {
        let enum_type = descriptor_field.enum_type.as_deref()?;
        let start = self.index;
        let label = self.parse_field_name()?;
        if !self.is_value_boundary() {
            self.index = start;
            return None;
        }
        descriptor_backed_enum_label_value(
            enum_type,
            &label,
            context.enum_constants,
            context.enum_mode,
        )
        .or_else(|| {
            self.index = start;
            None
        })
    }

    fn parse_list_value(&mut self, field: &str) -> Option<Value> {
        let body = self.parse_bracketed_block()?;
        let mut parser = DescriptorFreeObjectParser::new(&self.type_name, &body, self.enum_mode);
        let mut values = Vec::new();

        loop {
            parser.skip_separators();
            if parser.is_eof() {
                return Some(Value::List(values.into()));
            }
            values.push(parser.parse_standalone_value(field)?);
        }
    }

    fn parse_standalone_value(&mut self, field: &str) -> Option<Value> {
        if self.peek() == Some('{') {
            let body = self.parse_braced_block()?;
            return parse_descriptor_free_message_block_value(field, &body, self.enum_mode);
        }
        let value = if descriptor_free_bytes_field(&self.type_name, field) {
            self.parse_quoted_bytes()
                .map(|bytes| Value::Bytes(bytes.into()))
        } else {
            self.parse_scalar_value()
        }
        .or_else(|| self.parse_enum_label_value(field))?;
        let value = adapt_descriptor_free_wrapper_field_value(field, value)?;
        let value =
            adapt_descriptor_free_conformance_scalar_field_value(&self.type_name, field, value)?;
        adapt_descriptor_free_enum_field_value(&self.type_name, field, value, self.enum_mode)
    }

    fn skip_separators(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() || ch == ',' {
                self.index += 1;
                continue;
            }
            if ch == '#' {
                while let Some(ch) = self.peek() {
                    self.index += 1;
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn parse_field_name(&mut self) -> Option<String> {
        let first = self.peek()?;
        if first == '[' {
            return self.parse_bracketed_field_name();
        }
        if !(first.is_ascii_alphabetic() || first == '_') {
            return None;
        }
        let start = self.index;
        self.index += 1;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                self.index += 1;
            } else {
                break;
            }
        }
        Some(self.chars[start..self.index].iter().collect())
    }

    fn parse_bracketed_field_name(&mut self) -> Option<String> {
        self.consume('[')?;
        let start = self.index;
        while let Some(ch) = self.peek() {
            if ch == ']' {
                let name = self.chars[start..self.index]
                    .iter()
                    .collect::<String>()
                    .trim()
                    .to_owned();
                self.index += 1;
                return (!name.is_empty()).then_some(name);
            }
            self.index += 1;
        }
        None
    }

    fn parse_scalar_value(&mut self) -> Option<Value> {
        match self.peek()? {
            '"' | '\'' => self
                .parse_quoted_value()
                .map(|value| Value::String(value.into())),
            '+' | '-' => self
                .parse_signed_infinity_value()
                .or_else(|| self.parse_number_value()),
            '0'..='9' => self.parse_number_value(),
            'f' if self.consume_keyword("false") => Some(Value::Bool(false)),
            'i' if self.consume_keyword("inf") => Some(Value::Double(f64::INFINITY)),
            'n' => {
                if self.consume_keyword("null") {
                    Some(Value::Null)
                } else if self.consume_keyword("nan") {
                    Some(Value::Double(f64::NAN))
                } else {
                    None
                }
            }
            't' if self.consume_keyword("true") => Some(Value::Bool(true)),
            // Nested messages, lists, maps, enums, and extensions need real
            // protobuf descriptors. Keep them unsupported until that slice.
            _ => None,
        }
    }

    fn parse_enum_label_value(&mut self, field: &str) -> Option<Value> {
        descriptor_free_enum_field_type(&self.type_name, field)?;

        let start = self.index;
        let label = self.parse_field_name()?;
        if !self.is_value_boundary() {
            self.index = start;
            return None;
        }
        descriptor_free_enum_label_value(&self.type_name, field, &label, self.enum_mode).or_else(
            || {
                self.index = start;
                None
            },
        )
    }

    fn parse_quoted_value(&mut self) -> Option<String> {
        let quote = self.peek()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        self.index += 1;

        let mut escaped = false;
        let mut output = String::new();
        while let Some(ch) = self.peek() {
            self.index += 1;
            if escaped {
                output.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                return Some(output);
            } else {
                output.push(ch);
            }
        }
        None
    }

    fn parse_bracketed_block(&mut self) -> Option<String> {
        self.consume('[')?;
        let start = self.index;
        let mut bracket_depth = 1usize;
        let mut brace_depth = 0usize;
        let mut quote = None;
        let mut escaped = false;

        while let Some(ch) = self.peek() {
            self.index += 1;
            if escaped {
                escaped = false;
            } else if quote.is_some() && ch == '\\' {
                escaped = true;
            } else if ch == '"' || ch == '\'' {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                }
            } else if quote.is_none() && ch == '{' {
                brace_depth += 1;
            } else if quote.is_none() && ch == '}' {
                brace_depth = brace_depth.checked_sub(1)?;
            } else if quote.is_none() && ch == '[' {
                bracket_depth += 1;
            } else if quote.is_none() && ch == ']' {
                bracket_depth = bracket_depth.checked_sub(1)?;
                if bracket_depth == 0 && brace_depth == 0 {
                    return Some(self.chars[start..self.index - 1].iter().collect());
                }
            }
        }
        None
    }

    fn parse_quoted_bytes(&mut self) -> Option<Vec<u8>> {
        let quote = self.peek()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        self.index += 1;

        let mut output = Vec::new();
        while let Some(ch) = self.peek() {
            self.index += 1;
            if ch == quote {
                return Some(output);
            }
            if ch == '\\' {
                output.push(self.parse_byte_escape()?);
                continue;
            }
            let mut buffer = [0; 4];
            output.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
        }
        None
    }

    fn parse_byte_escape(&mut self) -> Option<u8> {
        let ch = self.peek()?;
        self.index += 1;
        match ch {
            '0'..='7' => {
                let mut value = ch.to_digit(8)?;
                for _ in 0..2 {
                    let Some(next) = self.peek() else {
                        break;
                    };
                    let Some(digit) = next.to_digit(8) else {
                        break;
                    };
                    self.index += 1;
                    value = value.checked_mul(8)?.checked_add(digit)?;
                }
                u8::try_from(value).ok()
            }
            'x' | 'X' => {
                let mut value = 0u32;
                let mut saw_digit = false;
                for _ in 0..2 {
                    let Some(next) = self.peek() else {
                        break;
                    };
                    let Some(digit) = next.to_digit(16) else {
                        break;
                    };
                    self.index += 1;
                    saw_digit = true;
                    value = value.checked_mul(16)?.checked_add(digit)?;
                }
                saw_digit.then_some(())?;
                u8::try_from(value).ok()
            }
            'a' => Some(0x07),
            'b' => Some(0x08),
            'f' => Some(0x0c),
            'n' => Some(b'\n'),
            'r' => Some(b'\r'),
            't' => Some(b'\t'),
            'v' => Some(0x0b),
            '\\' => Some(b'\\'),
            '\'' => Some(b'\''),
            '"' => Some(b'"'),
            '?' => Some(b'?'),
            other if other.is_ascii() => Some(other as u8),
            _ => None,
        }
    }

    fn parse_braced_block(&mut self) -> Option<String> {
        self.consume('{')?;
        let start = self.index;
        let mut depth = 1usize;
        let mut quote = None;
        let mut escaped = false;

        while let Some(ch) = self.peek() {
            self.index += 1;
            if escaped {
                escaped = false;
            } else if quote.is_some() && ch == '\\' {
                escaped = true;
            } else if ch == '"' || ch == '\'' {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                }
            } else if quote.is_none() && ch == '{' {
                depth += 1;
            } else if quote.is_none() && ch == '}' {
                depth -= 1;
                if depth == 0 {
                    return Some(self.chars[start..self.index - 1].iter().collect());
                }
            }
        }
        None
    }

    fn parse_number_value(&mut self) -> Option<Value> {
        let start = self.index;
        if matches!(self.peek(), Some('+') | Some('-')) {
            self.index += 1;
        }

        let mut saw_digit = self.consume_digits();
        let mut saw_fraction = false;
        if self.peek() == Some('.') {
            saw_fraction = true;
            self.index += 1;
            saw_digit |= self.consume_digits();
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            saw_fraction = true;
            self.index += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.index += 1;
            }
            if !self.consume_digits() {
                return None;
            }
        }
        if !saw_digit {
            return None;
        }

        let unsigned = self.peek() == Some('u');
        if unsigned {
            self.index += 1;
        }
        if !self.is_value_boundary() {
            return None;
        }

        let token = self.chars[start..self.index].iter().collect::<String>();
        if unsigned {
            token
                .strip_suffix('u')?
                .parse::<u64>()
                .ok()
                .map(Value::Uint)
        } else if saw_fraction {
            token.parse::<f64>().ok().map(Value::Double)
        } else {
            token.parse::<i64>().ok().map(Value::Int)
        }
    }

    fn parse_signed_infinity_value(&mut self) -> Option<Value> {
        let start = self.index;
        let sign = self.peek()?;
        if sign != '-' && sign != '+' {
            return None;
        }
        self.index += 1;
        if self.consume_keyword("inf") {
            Some(Value::Double(if sign == '-' {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }))
        } else {
            self.index = start;
            None
        }
    }

    fn consume_digits(&mut self) -> bool {
        let start = self.index;
        while matches!(self.peek(), Some('0'..='9')) {
            self.index += 1;
        }
        self.index > start
    }

    fn consume_keyword(&mut self, keyword: &str) -> bool {
        let start = self.index;
        if self.chars[start..]
            .iter()
            .copied()
            .take(keyword.len())
            .eq(keyword.chars())
        {
            self.index += keyword.len();
            if self.is_value_boundary() {
                true
            } else {
                self.index = start;
                false
            }
        } else {
            false
        }
    }

    fn is_value_boundary(&self) -> bool {
        self.peek()
            .map_or(true, |ch| ch.is_whitespace() || ch == ',' || ch == '#')
    }
}

fn descriptor_backed_repeated_element_from_braced_block(
    body: &str,
    element_type: &Type,
    context: &DescriptorTextContext<'_>,
) -> Option<Value> {
    match element_type {
        Type::Message(type_name) => Some(Value::Object {
            type_name: type_name.clone(),
            fields: parse_descriptor_backed_object_fields(type_name, body, context)?.into(),
        }),
        Type::WellKnown(name) => descriptor_well_known_text_value(name, body, context),
        Type::Wrapper(inner) => descriptor_wrapper_text_value(inner, None, body),
        Type::Map(key_type, value_type) => {
            parse_descriptor_backed_map_entry(body, key_type, value_type, None, context)
        }
        _ => None,
    }
}

fn parse_descriptor_backed_map_entry(
    body: &str,
    key_type: &Type,
    value_type: &Type,
    entry_type: Option<&str>,
    context: &DescriptorTextContext<'_>,
) -> Option<Value> {
    let mut parser = DescriptorFreeObjectParser::new("", body, context.enum_mode);
    let key_descriptor = entry_type.and_then(|type_name| {
        descriptor_field_by_name(context.message_fields_by_number, type_name, "key")
    });
    let value_descriptor = entry_type.and_then(|type_name| {
        descriptor_field_by_name(context.message_fields_by_number, type_name, "value")
    });
    let mut key = None;
    let mut value = None;

    loop {
        parser.skip_separators();
        if parser.is_eof() {
            return Some(Value::Map(MapValue::from_entries(vec![(key?, value?)])));
        }

        let name = parser.parse_field_name()?;
        parser.skip_separators();
        match name.as_str() {
            "key" => {
                key = Some(parser.parse_descriptor_backed_field_value(
                    key_type,
                    key_descriptor,
                    context,
                )?);
            }
            "value" => {
                value = Some(parser.parse_descriptor_backed_field_value(
                    value_type,
                    value_descriptor,
                    context,
                )?);
            }
            _ => return None,
        }
    }
}

fn encode_descriptor_backed_object_fields(
    type_name: &str,
    fields: &[(String, Value)],
    context: &DescriptorTextContext<'_>,
) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for (name, value) in fields {
        let field = descriptor_field_by_name(context.message_fields_by_number, type_name, name)?;
        encode_descriptor_backed_field_value(field, value, context, &mut bytes)?;
    }
    Some(bytes)
}

fn encode_descriptor_backed_field_value(
    field: &DescriptorField,
    value: &Value,
    context: &DescriptorTextContext<'_>,
    bytes: &mut Vec<u8>,
) -> Option<()> {
    match (&field.ty, value) {
        (Type::Map(key_type, value_type), Value::Map(entries)) => {
            let entry_type = field.message_type.as_deref()?;
            let number = u64::try_from(field.number).ok()?;
            for (key, value) in entries.iter() {
                let entry = encode_descriptor_backed_map_entry(
                    key_type, value_type, entry_type, key, value, context,
                )?;
                write_length_delimited_descriptor_field(number, &entry, bytes);
            }
            Some(())
        }
        (Type::List(element_type), Value::List(values)) => {
            if field.packed {
                let mut packed = Vec::new();
                for value in values.iter() {
                    encode_descriptor_backed_packed_scalar(
                        element_type,
                        field.proto_type,
                        value,
                        &mut packed,
                    )?;
                }
                write_length_delimited_descriptor_field(
                    u64::try_from(field.number).ok()?,
                    &packed,
                    bytes,
                );
            } else {
                for value in values.iter() {
                    encode_descriptor_backed_single_field(
                        field.number,
                        element_type,
                        field.proto_type,
                        field.message_type.as_deref(),
                        value,
                        context,
                        bytes,
                    )?;
                }
            }
            Some(())
        }
        _ => encode_descriptor_backed_single_field(
            field.number,
            &field.ty,
            field.proto_type,
            field.message_type.as_deref(),
            value,
            context,
            bytes,
        ),
    }
}

fn encode_descriptor_backed_single_field(
    number: i32,
    field_type: &Type,
    proto_type: field_descriptor_proto::Type,
    message_type: Option<&str>,
    value: &Value,
    context: &DescriptorTextContext<'_>,
    bytes: &mut Vec<u8>,
) -> Option<()> {
    let number = u64::try_from(number).ok()?;
    match proto_type {
        field_descriptor_proto::Type::TYPE_STRING => {
            let Value::String(value) = value else {
                return None;
            };
            write_length_delimited_descriptor_field(number, value.as_bytes(), bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_BYTES => {
            let Value::Bytes(value) = value else {
                return None;
            };
            write_length_delimited_descriptor_field(number, value, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_BOOL => {
            let Value::Bool(value) = value else {
                return None;
            };
            write_varint(number << 3, bytes);
            write_varint(u64::from(*value), bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_INT32 | field_descriptor_proto::Type::TYPE_INT64 => {
            let Value::Int(value) = value else {
                return None;
            };
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_ENUM => {
            let value = match value {
                Value::Uint(value) => *value,
                Value::Int(value) => u64::try_from(*value).ok()?,
                _ => return None,
            };
            write_varint(number << 3, bytes);
            write_varint(value, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SINT32 | field_descriptor_proto::Type::TYPE_SINT64 => {
            let Value::Int(value) = value else {
                return None;
            };
            write_varint(number << 3, bytes);
            write_varint(encode_zig_zag(*value), bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FIXED32 => {
            let value = match value {
                Value::Uint(value) => u32::try_from(*value).ok()?,
                Value::Int(value) => u32::try_from(*value).ok()?,
                _ => return None,
            };
            write_varint((number << 3) | 5, bytes);
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FIXED64 => {
            let value = match value {
                Value::Uint(value) => *value,
                Value::Int(value) => u64::try_from(*value).ok()?,
                _ => return None,
            };
            write_varint((number << 3) | 1, bytes);
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SFIXED32 => {
            let Value::Int(value) = value else {
                return None;
            };
            let value = i32::try_from(*value).ok()?;
            write_varint((number << 3) | 5, bytes);
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SFIXED64 => {
            let Value::Int(value) = value else {
                return None;
            };
            write_varint((number << 3) | 1, bytes);
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FLOAT => {
            let Value::Double(value) = value else {
                return None;
            };
            write_varint((number << 3) | 5, bytes);
            bytes.extend_from_slice(&(*value as f32).to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_DOUBLE => {
            let Value::Double(value) = value else {
                return None;
            };
            write_varint((number << 3) | 1, bytes);
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_MESSAGE => match field_type {
            Type::Wrapper(inner) => {
                let payload = encode_descriptor_backed_wrapper_message(inner, message_type, value)?;
                write_length_delimited_descriptor_field(number, &payload, bytes);
                Some(())
            }
            Type::WellKnown(name) => {
                let payload = encode_descriptor_backed_well_known_message(name, value)?;
                write_length_delimited_descriptor_field(number, &payload, bytes);
                Some(())
            }
            Type::Message(expected_type) => {
                let Value::Object { type_name, fields } = value else {
                    return None;
                };
                let nested_type = message_type.unwrap_or(expected_type);
                (type_name == nested_type).then_some(())?;
                let payload = encode_descriptor_backed_object_fields(nested_type, fields, context)?;
                write_length_delimited_descriptor_field(number, &payload, bytes);
                Some(())
            }
            _ => None,
        },
        field_descriptor_proto::Type::TYPE_GROUP => None,
    }
}

fn encode_descriptor_backed_map_entry(
    key_type: &Type,
    value_type: &Type,
    entry_type: &str,
    key: &Value,
    value: &Value,
    context: &DescriptorTextContext<'_>,
) -> Option<Vec<u8>> {
    // Protobuf map fields are repeated entry messages. Reuse descriptor field
    // metadata for the entry's key/value fields so enum, wrapper, and nested
    // message values keep the same encoding rules as ordinary fields.
    let mut bytes = Vec::new();
    let key_descriptor =
        descriptor_field_by_name(context.message_fields_by_number, entry_type, "key")?;
    let value_descriptor =
        descriptor_field_by_name(context.message_fields_by_number, entry_type, "value")?;
    if &key_descriptor.ty != key_type || &value_descriptor.ty != value_type {
        return None;
    }
    encode_descriptor_backed_field_value(key_descriptor, key, context, &mut bytes)?;
    encode_descriptor_backed_field_value(value_descriptor, value, context, &mut bytes)?;
    Some(bytes)
}

fn encode_descriptor_backed_packed_scalar(
    field_type: &Type,
    proto_type: field_descriptor_proto::Type,
    value: &Value,
    bytes: &mut Vec<u8>,
) -> Option<()> {
    match proto_type {
        field_descriptor_proto::Type::TYPE_BOOL => {
            let Value::Bool(value) = value else {
                return None;
            };
            write_varint(u64::from(*value), bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_INT32 | field_descriptor_proto::Type::TYPE_INT64 => {
            let Value::Int(value) = value else {
                return None;
            };
            write_varint(*value as u64, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_UINT32 | field_descriptor_proto::Type::TYPE_UINT64 => {
            let Value::Uint(value) = value else {
                return None;
            };
            write_varint(*value, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_ENUM => {
            let value = match value {
                Value::Enum { value, .. } => u64::try_from(*value).ok()?,
                Value::Int(value) => u64::try_from(*value).ok()?,
                Value::Uint(value) => *value,
                _ => return None,
            };
            write_varint(value, bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SINT32 | field_descriptor_proto::Type::TYPE_SINT64 => {
            let Value::Int(value) = value else {
                return None;
            };
            write_varint(encode_zig_zag(*value), bytes);
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FIXED32 => {
            let value = match value {
                Value::Uint(value) => u32::try_from(*value).ok()?,
                Value::Int(value) => u32::try_from(*value).ok()?,
                _ => return None,
            };
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FIXED64 => {
            let value = match value {
                Value::Uint(value) => *value,
                Value::Int(value) => u64::try_from(*value).ok()?,
                _ => return None,
            };
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SFIXED32 => {
            let Value::Int(value) = value else {
                return None;
            };
            bytes.extend_from_slice(&i32::try_from(*value).ok()?.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_SFIXED64 => {
            let Value::Int(value) = value else {
                return None;
            };
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_FLOAT => {
            let Type::Double = field_type else {
                return None;
            };
            let Value::Double(value) = value else {
                return None;
            };
            bytes.extend_from_slice(&(*value as f32).to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_DOUBLE => {
            let Type::Double = field_type else {
                return None;
            };
            let Value::Double(value) = value else {
                return None;
            };
            bytes.extend_from_slice(&value.to_le_bytes());
            Some(())
        }
        field_descriptor_proto::Type::TYPE_STRING
        | field_descriptor_proto::Type::TYPE_BYTES
        | field_descriptor_proto::Type::TYPE_MESSAGE
        | field_descriptor_proto::Type::TYPE_GROUP => None,
    }
}

fn encode_descriptor_backed_wrapper_message(
    inner: &Type,
    wrapper_type: Option<&str>,
    value: &Value,
) -> Option<Vec<u8>> {
    // Protobuf wrappers are message fields around a single scalar `value`.
    // The descriptor-backed Any encoder must preserve their canonical wire
    // shape so byte-sensitive Any payload assertions match binary fixtures.
    let mut bytes = Vec::new();
    match (wrapper_type?, inner, value) {
        ("google.protobuf.BoolValue", Type::Bool, Value::Bool(value)) => {
            if *value {
                write_varint(1 << 3, &mut bytes);
                write_varint(1, &mut bytes);
            }
        }
        ("google.protobuf.BytesValue", Type::Bytes, Value::Bytes(value)) => {
            if !value.is_empty() {
                write_length_delimited_descriptor_field(1, value, &mut bytes);
            }
        }
        ("google.protobuf.DoubleValue", Type::Double, Value::Double(value)) => {
            if *value != 0.0 {
                write_varint((1 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        ("google.protobuf.FloatValue", Type::Double, Value::Double(value)) => {
            let value = *value as f32;
            if value != 0.0 {
                write_varint((1 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        ("google.protobuf.Int32Value", Type::Int, Value::Int(value)) => {
            i32::try_from(*value).ok()?;
            if *value != 0 {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
        }
        ("google.protobuf.Int64Value", Type::Int, Value::Int(value)) => {
            if *value != 0 {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
        }
        ("google.protobuf.StringValue", Type::String, Value::String(value)) => {
            if !value.is_empty() {
                write_length_delimited_descriptor_field(1, value.as_bytes(), &mut bytes);
            }
        }
        ("google.protobuf.UInt32Value", Type::Uint, Value::Uint(value)) => {
            u32::try_from(*value).ok()?;
            if *value != 0 {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value, &mut bytes);
            }
        }
        ("google.protobuf.UInt64Value", Type::Uint, Value::Uint(value)) => {
            if *value != 0 {
                write_varint(1 << 3, &mut bytes);
                write_varint(*value, &mut bytes);
            }
        }
        _ => return None,
    }
    Some(bytes)
}

fn encode_descriptor_backed_well_known_message(name: &str, value: &Value) -> Option<Vec<u8>> {
    // Bracketed text-format Any payloads are packed through this fixture-local
    // encoder. Keep WKT support explicit so unsupported protobuf message
    // shapes fail closed instead of silently encoding as an empty message.
    match (name, value) {
        ("duration", Value::Duration { seconds, nanos }) => {
            Some(encode_seconds_nanos_message(*seconds, i64::from(*nanos)))
        }
        ("timestamp", Value::Timestamp { seconds, nanos }) => {
            Some(encode_seconds_nanos_message(*seconds, i64::from(*nanos)))
        }
        ("field_mask", Value::String(value)) => Some(encode_descriptor_field_mask_message(value)),
        ("empty", Value::Object { type_name, fields })
            if type_name == "google.protobuf.Empty" && fields.is_empty() =>
        {
            Some(Vec::new())
        }
        ("struct", Value::Map(entries)) => encode_descriptor_json_struct(entries.entries())?
            .write_to_bytes()
            .ok(),
        ("list_value", Value::List(values)) => {
            encode_descriptor_json_list(values)?.write_to_bytes().ok()
        }
        ("value", value) => encode_descriptor_json_value(value)?.write_to_bytes().ok(),
        _ => None,
    }
}

fn encode_descriptor_field_mask_message(value: &str) -> Vec<u8> {
    // FieldMask exposes a comma-separated JSON string to CEL, but its protobuf
    // wire form is one `paths` field per path segment.
    let mut bytes = Vec::new();
    if value.is_empty() {
        return bytes;
    }
    for path in value.split(',') {
        write_length_delimited_descriptor_field(1, path.as_bytes(), &mut bytes);
    }
    bytes
}

fn encode_descriptor_json_value(value: &Value) -> Option<PbJsonValue> {
    let mut json = PbJsonValue::new();
    match value {
        Value::Null => json.set_null_value(NullValue::NULL_VALUE),
        Value::Bool(value) => json.set_bool_value(*value),
        Value::Int(value) => json.set_number_value(*value as f64),
        Value::Uint(value) => json.set_number_value(*value as f64),
        Value::Double(value) => json.set_number_value(*value),
        Value::String(value) => json.set_string_value(value.to_string()),
        Value::List(values) => json.set_list_value(encode_descriptor_json_list(values)?),
        Value::Map(entries) => {
            json.set_struct_value(encode_descriptor_json_struct(entries.entries())?)
        }
        _ => return None,
    }
    Some(json)
}

fn encode_descriptor_json_struct(entries: &[(Value, Value)]) -> Option<PbStruct> {
    // Struct map ordering is not semantically significant, but the resulting
    // protobuf bytes must be deterministic for Any payload byte assertions.
    let mut json = PbStruct::new();
    let mut fields = Vec::new();
    for (key, value) in entries {
        let Value::String(key) = key else {
            return None;
        };
        fields.push((key, encode_descriptor_json_value(value)?));
    }
    fields.sort_by_key(|(left, _)| *left);
    for (key, value) in fields {
        json.fields.insert(key.to_string(), value);
    }
    Some(json)
}

fn encode_descriptor_json_list(values: &[Value]) -> Option<PbListValue> {
    let mut json = PbListValue::new();
    json.values = values
        .iter()
        .map(encode_descriptor_json_value)
        .collect::<Option<Vec<_>>>()?;
    Some(json)
}

fn write_length_delimited_descriptor_field(number: u64, value: &[u8], bytes: &mut Vec<u8>) {
    write_varint((number << 3) | 2, bytes);
    write_varint(value.len() as u64, bytes);
    bytes.extend_from_slice(value);
}

fn encode_zig_zag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn coerce_descriptor_scalar_value(field_type: &Type, value: Value) -> Option<Value> {
    match (field_type, value) {
        (Type::Dyn, value) => Some(value),
        (Type::Bool, Value::Bool(value)) => Some(Value::Bool(value)),
        (Type::Int, Value::Int(value)) => Some(Value::Int(value)),
        (Type::Int, Value::Uint(value)) => i64::try_from(value).ok().map(Value::Int),
        (Type::Uint, Value::Uint(value)) => Some(Value::Uint(value)),
        (Type::Uint, Value::Int(value)) => u64::try_from(value).ok().map(Value::Uint),
        (Type::Double, Value::Double(value)) => Some(Value::Double(value)),
        (Type::Double, Value::Int(value)) => Some(Value::Double(value as f64)),
        (Type::Double, Value::Uint(value)) => Some(Value::Double(value as f64)),
        (Type::String, Value::String(value)) => Some(Value::String(value)),
        (Type::Bytes, Value::Bytes(value)) => Some(Value::Bytes(value)),
        (Type::Null, Value::Null) => Some(Value::Null),
        (Type::Wrapper(inner), value) => coerce_descriptor_scalar_value(inner, value),
        (_, _) => None,
    }
}

fn descriptor_backed_enum_label_value(
    enum_type: &str,
    label: &str,
    enum_constants: &BTreeMap<String, ProtoEnumConstant>,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let constant = enum_constants.get(&format!("{enum_type}.{label}"))?;
    Some(descriptor_backed_enum_value(
        enum_type,
        constant.value(),
        enum_mode,
    ))
}

fn adapt_descriptor_backed_enum_field_value(
    descriptor_field: &DescriptorField,
    value: Value,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let enum_type = descriptor_field.enum_type.as_deref()?;
    match (enum_mode, value) {
        (EnumValueMode::LegacyInt, value) => {
            coerce_descriptor_scalar_value(descriptor_field_scalar_type(descriptor_field), value)
        }
        (EnumValueMode::Strong, Value::Enum { type_name, value }) if type_name == enum_type => {
            Some(Value::Enum { type_name, value })
        }
        (EnumValueMode::Strong, Value::Int(value)) => i32::try_from(value)
            .ok()
            .map(|value| descriptor_backed_enum_value(enum_type, value, enum_mode)),
        (EnumValueMode::Strong, _) => None,
    }
}

fn descriptor_field_scalar_type(descriptor_field: &DescriptorField) -> &Type {
    match &descriptor_field.ty {
        Type::List(element_type) => element_type,
        ty => ty,
    }
}

fn descriptor_backed_enum_value(enum_type: &str, value: i32, enum_mode: EnumValueMode) -> Value {
    match enum_mode {
        EnumValueMode::LegacyInt => Value::Int(i64::from(value)),
        EnumValueMode::Strong => Value::Enum {
            type_name: enum_type.to_owned(),
            value,
        },
    }
}

fn descriptor_free_enum_label_value(
    parent_type_name: &str,
    field: &str,
    label: &str,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let enum_type = descriptor_free_enum_field_type(parent_type_name, field)?;
    let value = descriptor_free_enum_number_by_label(enum_type, label)?;
    Some(descriptor_free_enum_value(enum_type, value, enum_mode))
}

fn adapt_descriptor_free_enum_field_value(
    parent_type_name: &str,
    field: &str,
    value: Value,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let Some(enum_type) = descriptor_free_enum_field_type(parent_type_name, field) else {
        return Some(value);
    };
    match (enum_mode, value) {
        (EnumValueMode::LegacyInt, value) => Some(value),
        (EnumValueMode::Strong, Value::Enum { type_name, value }) if type_name == enum_type => {
            Some(Value::Enum { type_name, value })
        }
        (EnumValueMode::Strong, Value::Int(value)) => i32::try_from(value)
            .ok()
            .map(|value| descriptor_free_enum_value(enum_type, value, enum_mode)),
        (EnumValueMode::Strong, _) => None,
    }
}

fn descriptor_free_enum_field_type(parent_type_name: &str, field: &str) -> Option<&'static str> {
    match (parent_type_name, field) {
        (
            "cel.expr.conformance.proto2.TestAllTypes",
            "standalone_enum"
            | "repeated_nested_enum"
            | "cel.expr.conformance.proto2.nested_enum_ext"
            | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext",
        ) => Some("cel.expr.conformance.proto2.TestAllTypes.NestedEnum"),
        (
            "cel.expr.conformance.proto3.TestAllTypes",
            "standalone_enum" | "repeated_nested_enum",
        ) => Some("cel.expr.conformance.proto3.TestAllTypes.NestedEnum"),
        _ => None,
    }
}

fn descriptor_free_enum_number_by_label(enum_type: &str, label: &str) -> Option<i32> {
    // Decode only the conformance fixture labels until descriptor reflection
    // can resolve arbitrary enum descriptors.
    match (enum_type, label) {
        (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "FOO",
        ) => Some(0),
        (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAR",
        ) => Some(1),
        (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAZ",
        ) => Some(2),
        _ => None,
    }
}

fn descriptor_free_enum_value(enum_type: &str, value: i32, enum_mode: EnumValueMode) -> Value {
    match enum_mode {
        EnumValueMode::LegacyInt => Value::Int(i64::from(value)),
        EnumValueMode::Strong => Value::Enum {
            type_name: enum_type.to_owned(),
            value,
        },
    }
}

fn descriptor_free_bytes_field(parent_type_name: &str, field: &str) -> bool {
    matches!(
        (parent_type_name, field),
        (
            "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes",
            "single_bytes"
        ) | ("google.protobuf.BytesValue", "value")
    )
}

fn adapt_descriptor_free_conformance_scalar_field_value(
    parent_type_name: &str,
    field: &str,
    value: Value,
) -> Option<Value> {
    if !is_conformance_test_all_types(parent_type_name) {
        return Some(value);
    }
    match (field, value) {
        // Expected TestAllTypes objects are parsed without descriptors, but
        // these field names identify unsigned protobuf scalar domains. Decode
        // their textproto numbers into the same CEL uint domain produced by
        // native message literal evaluation.
        ("single_uint32" | "single_fixed32", Value::Int(value)) => u32::try_from(value)
            .ok()
            .map(|value| Value::Uint(u64::from(value))),
        ("single_uint32" | "single_fixed32", Value::Uint(value)) => u32::try_from(value)
            .ok()
            .map(|value| Value::Uint(u64::from(value))),
        ("single_uint64" | "single_fixed64", Value::Int(value)) => {
            u64::try_from(value).ok().map(Value::Uint)
        }
        ("single_uint64" | "single_fixed64", Value::Uint(value)) => Some(Value::Uint(value)),
        // Textproto object extensions are parsed without descriptors, so a
        // `float` field literal initially looks like a double. Round it through
        // f32 to match the protobuf wire value that a real descriptor-backed
        // parser and the service bridge both expose.
        ("single_float", Value::Double(value)) => Some(Value::Double(f64::from(value as f32))),
        (_, value) => Some(value),
    }
}

#[derive(Debug, Clone, Copy)]
enum DescriptorFreeWrapperFieldKind {
    Bool,
    Bytes,
    Double,
    Float,
    Int32,
    Int64,
    String,
    Uint32,
    Uint64,
}

fn parse_descriptor_free_wrapper_block_value(field: &str, body: &str) -> Option<Value> {
    let kind = descriptor_free_wrapper_field_kind(field)?;
    let fields = parse_descriptor_free_object_fields(
        descriptor_free_wrapper_type_name(kind),
        body,
        EnumValueMode::LegacyInt,
    )?;
    match fields.as_slice() {
        [] => Some(descriptor_free_wrapper_default(kind)),
        [(name, value)] if name == "value" => {
            descriptor_free_wrapper_block_payload(kind, body, value)
        }
        _ => None,
    }
}

fn descriptor_free_wrapper_type_name(kind: DescriptorFreeWrapperFieldKind) -> &'static str {
    match kind {
        DescriptorFreeWrapperFieldKind::Bool => "google.protobuf.BoolValue",
        DescriptorFreeWrapperFieldKind::Bytes => "google.protobuf.BytesValue",
        DescriptorFreeWrapperFieldKind::Double => "google.protobuf.DoubleValue",
        DescriptorFreeWrapperFieldKind::Float => "google.protobuf.FloatValue",
        DescriptorFreeWrapperFieldKind::Int32 => "google.protobuf.Int32Value",
        DescriptorFreeWrapperFieldKind::Int64 => "google.protobuf.Int64Value",
        DescriptorFreeWrapperFieldKind::String => "google.protobuf.StringValue",
        DescriptorFreeWrapperFieldKind::Uint32 => "google.protobuf.UInt32Value",
        DescriptorFreeWrapperFieldKind::Uint64 => "google.protobuf.UInt64Value",
    }
}

fn parse_descriptor_free_message_block_value(
    field: &str,
    body: &str,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    parse_descriptor_free_wrapper_block_value(field, body)
        .or_else(|| parse_descriptor_free_well_known_time_field_block_value(field, body))
        .or_else(|| parse_descriptor_free_well_known_json_field_block_value(field, body))
        .or_else(|| parse_descriptor_free_any_field_block_value(field, body))
        .or_else(|| parse_descriptor_free_conformance_message_block_value(field, body, enum_mode))
        .or_else(|| parse_descriptor_free_map_entry_block_value(field, body, enum_mode))
}

fn parse_descriptor_free_conformance_message_block_value(
    field: &str,
    body: &str,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let type_name = match field {
        // cel-spec proto2 extension fixtures encode extension payloads as
        // bracketed textproto fields. These names are fixture-scoped until the
        // full descriptor-backed protobuf slice can resolve arbitrary
        // extensions.
        "cel.expr.conformance.proto2.nested_ext"
        | "cel.expr.conformance.proto2.test_all_types_ext"
        | "cel.expr.conformance.proto2.repeated_test_all_types"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types" => {
            "cel.expr.conformance.proto2.TestAllTypes"
        }
        "oneof_type" | "child" => "cel.expr.conformance.proto3.NestedTestAllTypes",
        "payload" => "cel.expr.conformance.proto3.TestAllTypes",
        "single_nested_message" | "standalone_message" => {
            "cel.expr.conformance.proto3.TestAllTypes.NestedMessage"
        }
        _ => return None,
    };
    Some(Value::Object {
        type_name: type_name.to_owned(),
        fields: parse_descriptor_free_object_fields(type_name, body, enum_mode)?.into(),
    })
}

fn parse_descriptor_free_map_entry_block_value(
    field: &str,
    body: &str,
    enum_mode: EnumValueMode,
) -> Option<Value> {
    let fields = parse_descriptor_free_object_fields("", body, enum_mode)?;
    let key = fields
        .iter()
        .find_map(|(name, value)| (name == "key").then_some(value.clone()))?;
    let value = fields
        .iter()
        .find_map(|(name, value)| (name == "value").then_some(value.clone()))?;
    match field {
        "map_int32_int64" => Some(Value::Map(MapValue::from_entries(vec![(key, value)]))),
        "map_string_string" => Some(Value::Map(MapValue::from_entries(vec![(key, value)]))),
        _ => None,
    }
}

fn parse_descriptor_free_any_field_block_value(field: &str, body: &str) -> Option<Value> {
    if field != "single_any" {
        return None;
    }
    // Expected TestAllTypes objects serialize Any fields as nested Any
    // textproto blocks. Let rust-protobuf decode string escapes in `value`.
    protobuf::text_format::parse_from_str::<PbAny>(body)
        .ok()
        .map(value_from_descriptor_free_any)
        .or_else(|| parse_descriptor_free_any_extension_block_value(body))
}

fn value_from_descriptor_free_any(value: PbAny) -> Value {
    Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            ("type_url".to_owned(), Value::String(value.type_url.into())),
            ("value".to_owned(), Value::Bytes(value.value.into())),
        ]
        .into(),
    }
}

fn parse_descriptor_free_any_extension_block_value(body: &str) -> Option<Value> {
    let body = body.trim_start();
    let body = body.strip_prefix("[type.googleapis.com/")?;
    let (type_name, rest) = body.split_once(']')?;
    if !is_conformance_test_all_types(type_name) {
        return None;
    }
    let mut parser = DescriptorFreeObjectParser::new("", rest, EnumValueMode::LegacyInt);
    parser.skip_separators();
    let body = parser.parse_braced_block()?;
    parser.skip_separators();
    if !parser.is_eof() {
        return None;
    }
    let fields = parse_descriptor_free_object_fields(type_name, &body, EnumValueMode::LegacyInt)?;
    Some(Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            (
                "type_url".to_owned(),
                Value::String(format!("type.googleapis.com/{type_name}").into()),
            ),
            (
                "value".to_owned(),
                Value::Bytes(encode_conformance_test_all_types_fields(&fields)?.into()),
            ),
        ]
        .into(),
    })
}

fn parse_descriptor_free_well_known_time_field_block_value(
    field: &str,
    body: &str,
) -> Option<Value> {
    if !matches!(field, "single_duration" | "single_timestamp") {
        return None;
    }
    let fields = parse_descriptor_free_object_fields("", body, EnumValueMode::LegacyInt)?;
    let seconds = fields
        .iter()
        .find_map(|(name, value)| match (name.as_str(), value) {
            ("seconds", Value::Int(value)) => Some(*value),
            _ => None,
        })
        .unwrap_or_default();
    let nanos = fields
        .iter()
        .find_map(|(name, value)| match (name.as_str(), value) {
            ("nanos", Value::Int(value)) => i32::try_from(*value).ok(),
            _ => None,
        })
        .unwrap_or_default();
    match field {
        "single_duration" => Some(Value::Duration { seconds, nanos }),
        "single_timestamp" => u32::try_from(nanos)
            .ok()
            .map(|nanos| Value::Timestamp { seconds, nanos }),
        _ => None,
    }
}

fn parse_descriptor_free_well_known_json_field_block_value(
    field: &str,
    body: &str,
) -> Option<Value> {
    // Descriptor-free TestAllTypes expected objects contain nested textproto
    // blocks for the JSON well-known types. Use rust-protobuf's WKT text
    // parser for those blocks rather than growing another ad hoc parser.
    match field {
        "single_value" => parse_well_known_text::<PbJsonValue>(body)
            .and_then(|value| value_from_well_known_json_value(&value)),
        "list_value" => parse_well_known_text::<PbListValue>(body)
            .and_then(|value| value_from_well_known_json_list(&value)),
        "single_struct" => parse_well_known_text::<PbStruct>(body)
            .and_then(|value| value_from_well_known_json_struct(&value)),
        _ => None,
    }
}

fn parse_well_known_text<M>(body: &str) -> Option<M>
where
    M: protobuf::MessageFull,
{
    protobuf::text_format::parse_from_str::<M>(body)
        .ok()
        .or_else(|| {
            // Some cel-spec expected objects use `message_field: { ... }`
            // inside descriptor-free Any payloads. rust-protobuf accepts the
            // canonical text format `message_field { ... }`, so normalize the
            // separator in this WKT-only fallback.
            let normalized = body.replace(": {", " {");
            protobuf::text_format::parse_from_str::<M>(&normalized).ok()
        })
}

fn adapt_descriptor_free_wrapper_field_value(field: &str, value: Value) -> Option<Value> {
    match descriptor_free_wrapper_field_kind(field) {
        Some(kind) => descriptor_free_wrapper_payload(kind, &value),
        None => Some(value),
    }
}

fn descriptor_free_wrapper_field_kind(field: &str) -> Option<DescriptorFreeWrapperFieldKind> {
    match field {
        "single_bool_wrapper" => Some(DescriptorFreeWrapperFieldKind::Bool),
        "single_bytes_wrapper" => Some(DescriptorFreeWrapperFieldKind::Bytes),
        "single_double_wrapper" => Some(DescriptorFreeWrapperFieldKind::Double),
        "single_float_wrapper" => Some(DescriptorFreeWrapperFieldKind::Float),
        "single_int32_wrapper" => Some(DescriptorFreeWrapperFieldKind::Int32),
        "single_int64_wrapper" => Some(DescriptorFreeWrapperFieldKind::Int64),
        "single_string_wrapper" => Some(DescriptorFreeWrapperFieldKind::String),
        "single_uint32_wrapper" => Some(DescriptorFreeWrapperFieldKind::Uint32),
        "single_uint64_wrapper" => Some(DescriptorFreeWrapperFieldKind::Uint64),
        _ => None,
    }
}

fn descriptor_free_wrapper_default(kind: DescriptorFreeWrapperFieldKind) -> Value {
    // Expected TestAllTypes objects in dynamic.textproto serialize wrapper
    // fields as nested messages. Empty wrapper blocks carry the protobuf
    // default for the boxed primitive payload.
    match kind {
        DescriptorFreeWrapperFieldKind::Bool => Value::Bool(false),
        DescriptorFreeWrapperFieldKind::Bytes => Value::Bytes(Vec::new().into()),
        DescriptorFreeWrapperFieldKind::Double | DescriptorFreeWrapperFieldKind::Float => {
            Value::Double(0.0)
        }
        DescriptorFreeWrapperFieldKind::Int32 | DescriptorFreeWrapperFieldKind::Int64 => {
            Value::Int(0)
        }
        DescriptorFreeWrapperFieldKind::String => Value::String(String::new().into()),
        DescriptorFreeWrapperFieldKind::Uint32 | DescriptorFreeWrapperFieldKind::Uint64 => {
            Value::Uint(0)
        }
    }
}

fn descriptor_free_wrapper_payload(
    kind: DescriptorFreeWrapperFieldKind,
    value: &Value,
) -> Option<Value> {
    match (kind, value) {
        (DescriptorFreeWrapperFieldKind::Bool, Value::Bool(value)) => Some(Value::Bool(*value)),
        (DescriptorFreeWrapperFieldKind::Bytes, Value::Bytes(value)) => {
            Some(Value::Bytes(value.clone()))
        }
        (DescriptorFreeWrapperFieldKind::Bytes, Value::String(value)) => {
            Some(Value::Bytes(value.as_bytes().into()))
        }
        (DescriptorFreeWrapperFieldKind::Double, Value::Double(value)) => {
            Some(Value::Double(*value))
        }
        (DescriptorFreeWrapperFieldKind::Float, Value::Double(value)) => {
            Some(Value::Double(f64::from(*value as f32)))
        }
        (DescriptorFreeWrapperFieldKind::Int32, Value::Int(value)) => i32::try_from(*value)
            .ok()
            .map(|value| Value::Int(value.into())),
        (DescriptorFreeWrapperFieldKind::Int64, Value::Int(value)) => Some(Value::Int(*value)),
        (DescriptorFreeWrapperFieldKind::String, Value::String(value)) => {
            Some(Value::String(value.clone()))
        }
        (DescriptorFreeWrapperFieldKind::Uint32, Value::Int(value)) => u32::try_from(*value)
            .ok()
            .map(|value| Value::Uint(value.into())),
        (DescriptorFreeWrapperFieldKind::Uint32, Value::Uint(value)) => u32::try_from(*value)
            .ok()
            .map(|value| Value::Uint(value.into())),
        (DescriptorFreeWrapperFieldKind::Uint64, Value::Int(value)) => {
            u64::try_from(*value).ok().map(Value::Uint)
        }
        (DescriptorFreeWrapperFieldKind::Uint64, Value::Uint(value)) => Some(Value::Uint(*value)),
        _ => None,
    }
}

fn descriptor_free_wrapper_block_payload(
    kind: DescriptorFreeWrapperFieldKind,
    body: &str,
    value: &Value,
) -> Option<Value> {
    if matches!(
        kind,
        DescriptorFreeWrapperFieldKind::Double | DescriptorFreeWrapperFieldKind::Float
    ) && block_value_is_negative_zero(body)
    {
        return Some(Value::Double(-0.0));
    }
    descriptor_free_wrapper_payload(kind, value)
}

fn encode_conformance_test_all_types_fields(fields: &[(String, Value)]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            // Descriptor-free Any expected objects only need the field subset
            // this harness can also decode after native evaluation.
            ("single_int32", Value::Int(value)) => {
                i32::try_from(*value).ok()?;
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_int64", Value::Int(value)) => {
                write_varint(2 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_string", Value::String(value)) => {
                write_varint((14 << 3) | 2, &mut bytes);
                write_varint(value.len() as u64, &mut bytes);
                bytes.extend_from_slice(value.as_bytes());
            }
            _ => return None,
        }
    }
    Some(bytes)
}

fn write_varint(mut value: u64, bytes: &mut Vec<u8>) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn block_value_is_negative_zero(body: &str) -> bool {
    let Some((_, after_name)) = body.split_once("value") else {
        return false;
    };
    let Some(after_colon) = after_name.trim_start().strip_prefix(':') else {
        return false;
    };
    let after_colon = after_colon.trim_start();
    let Some(rest) = after_colon.strip_prefix("-0") else {
        return false;
    };
    rest.chars()
        .next()
        .map_or(true, |ch| ch.is_whitespace() || ch == ',' || ch == '}')
}

fn value_from_conformance_test_all_types_wire(type_name: &str, bytes: &[u8]) -> Option<Value> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        match (field_number, wire_type) {
            (1, 0) => {
                let value = read_varint(bytes, &mut index)?;
                fields.push(("single_int32".to_owned(), Value::Int(value as i64)));
            }
            (2, 0) => {
                let value = read_varint(bytes, &mut index)?;
                fields.push(("single_int64".to_owned(), Value::Int(value as i64)));
            }
            (14, 2) => {
                let value = read_length_delimited_field(bytes, &mut index)?;
                let value = String::from_utf8(value.to_vec()).ok()?;
                fields.push(("single_string".to_owned(), Value::String(value.into())));
            }
            _ => skip_wire_field(bytes, &mut index, wire_type)?,
        }
    }
    Some(Value::Object {
        type_name: type_name.to_owned(),
        fields: fields.into(),
    })
}

fn decode_seconds_nanos_message(bytes: &[u8]) -> Option<(i64, i32)> {
    let mut index = 0usize;
    let mut seconds = 0i64;
    let mut nanos = 0i32;
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field = key >> 3;
        let wire_type = key & 0x07;
        if wire_type != 0 {
            return None;
        }
        let value = read_varint(bytes, &mut index)?;
        match field {
            1 => seconds = value as i64,
            2 => nanos = value as i32,
            _ => {}
        }
    }
    Some((seconds, nanos))
}

fn read_length_delimited_field<'a>(bytes: &'a [u8], index: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint(bytes, index)?).ok()?;
    let end = index.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    let value = &bytes[*index..end];
    *index = end;
    Some(value)
}

fn read_fixed_32(bytes: &[u8], index: &mut usize) -> Option<[u8; 4]> {
    let end = index.checked_add(4)?;
    let value = bytes.get(*index..end)?.try_into().ok()?;
    *index = end;
    Some(value)
}

fn read_fixed_64(bytes: &[u8], index: &mut usize) -> Option<[u8; 8]> {
    let end = index.checked_add(8)?;
    let value = bytes.get(*index..end)?.try_into().ok()?;
    *index = end;
    Some(value)
}

fn skip_wire_field(bytes: &[u8], index: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(bytes, index)?;
        }
        1 => {
            *index = index.checked_add(8)?;
            if *index > bytes.len() {
                return None;
            }
        }
        2 => {
            read_length_delimited_field(bytes, index)?;
        }
        5 => {
            *index = index.checked_add(4)?;
            if *index > bytes.len() {
                return None;
            }
        }
        _ => return None,
    }
    Some(())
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

fn parse_simple_test_file_metadata(
    root: &Path,
    path: &Path,
    text: &str,
) -> Result<SimpleTestFile, CorpusError> {
    let source = path.strip_prefix(root).unwrap_or(path).to_path_buf();
    let mut file_name = None;
    let mut sections = Vec::<SimpleTestSection>::new();
    let mut current_section: Option<SimpleTestSection> = None;
    let mut id_counts = BTreeMap::<String, usize>::new();
    let mut stack = Vec::<Frame>::new();

    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim().to_owned();
        if line.is_empty() {
            continue;
        }

        let special_open = open_special_frame(&line, &mut stack);

        if let Some(name) = parse_name_field(&line) {
            match stack.last_mut() {
                None => file_name = Some(name),
                Some(Frame::Section { name_seen }) if !*name_seen => {
                    if let Some(section) = current_section.take() {
                        sections.push(section);
                    }
                    current_section = Some(SimpleTestSection {
                        name,
                        tests: Vec::new(),
                    });
                    *name_seen = true;
                }
                Some(Frame::Test { name_seen }) if !*name_seen => {
                    let parent =
                        file_name
                            .clone()
                            .ok_or_else(|| CorpusError::MissingParentFileName {
                                path: path.to_path_buf(),
                                test_name: name.clone(),
                            })?;
                    let section = current_section.as_mut().ok_or_else(|| {
                        CorpusError::MissingSectionName {
                            path: path.to_path_buf(),
                            test_name: name.clone(),
                        }
                    })?;
                    let base_id = format!("{}/{}/{}", parent, section.name, name);
                    let next_count = id_counts
                        .entry(base_id.clone())
                        .and_modify(|count| *count += 1)
                        .or_insert(1);
                    let id = if *next_count == 1 {
                        base_id
                    } else {
                        format!("{base_id}#{next_count}")
                    };
                    section.tests.push(SimpleTestCase {
                        id,
                        name,
                        expr: None,
                        container: None,
                        expected: None,
                        bindings: BTreeMap::new(),
                        unknown_bindings: BTreeMap::new(),
                        unsupported_bindings: Vec::new(),
                        disable_check: false,
                        check_only: false,
                        has_type_env: false,
                        type_env: TypeEnv::default(),
                    });
                    *name_seen = true;
                }
                _ => {}
            }
        }

        update_stack_for_braces(&line, &mut stack, special_open);
    }

    if let Some(section) = current_section {
        sections.push(section);
    }

    let mut file = SimpleTestFile {
        name: file_name.ok_or_else(|| CorpusError::MissingFileName {
            path: path.to_path_buf(),
        })?,
        source,
        sections,
    };
    enrich_metadata_fallback_cases(&mut file, text);
    Ok(file)
}

fn enrich_metadata_fallback_cases(file: &mut SimpleTestFile, text: &str) {
    if file.name != "type_deductions" {
        return;
    }

    // The upstream type_deduction corpus uses typed_result metadata that the
    // lightweight fallback parser originally skipped. Enrich only this file so
    // malformed or extension-heavy fixtures elsewhere keep their conservative
    // metadata behavior.
    for section_body in extract_block_bodies(text, "section") {
        let Some(section_name) = parse_quoted_field(&section_body, "name") else {
            continue;
        };
        let enum_mode = enum_value_mode_for_section(&section_name);
        let Some(section) = file
            .sections
            .iter_mut()
            .find(|section| section.name == section_name)
        else {
            continue;
        };
        for test_body in extract_block_bodies(&section_body, "test") {
            let Some(test_name) = parse_quoted_field(&test_body, "name") else {
                continue;
            };
            let Some(test) = section.tests.iter_mut().find(|test| test.name == test_name) else {
                continue;
            };
            test.expr = parse_quoted_field(&test_body, "expr");
            test.container = parse_quoted_field(&test_body, "container");
            test.disable_check = parse_bool_field(&test_body, "disable_check").unwrap_or(false);
            test.check_only = parse_bool_field(&test_body, "check_only").unwrap_or(false);
            let type_env_bodies = extract_block_bodies(&test_body, "type_env");
            test.has_type_env = !type_env_bodies.is_empty();
            test.type_env = type_env_from_fallback_blocks(type_env_bodies);
            let (bindings, unknown_bindings, unsupported_bindings) = bindings_from_fallback_blocks(
                extract_block_bodies(&test_body, "bindings"),
                enum_mode,
            );
            test.bindings = bindings;
            test.unknown_bindings = unknown_bindings;
            test.unsupported_bindings = unsupported_bindings;
            test.expected = parse_typed_result_from_fallback_block(&test_body);
        }
    }
}

fn parse_typed_result_from_fallback_block(test_body: &str) -> Option<ExpectedResult> {
    let typed_result = find_block_body(test_body, "typed_result")?;
    let deduced_type_body = find_block_body(&typed_result, "deduced_type")?;
    let deduced_type = parse_type_key_text(&deduced_type_body)?;

    if let Some(value) =
        find_block_body(&typed_result, "result").and_then(|body| parse_value_text(&body))
    {
        return Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::from(value),
            deduced_type,
        }));
    }
    Some(ExpectedResult::TypeOnly { deduced_type })
}

fn parse_value_text(body: &str) -> Option<Value> {
    let normalized = normalize_textproto_for_rust_protobuf(body);
    protobuf::text_format::parse_from_str::<pb::value::Value>(&normalized)
        .ok()
        .and_then(|value| value_from_proto(&value, EnumValueMode::LegacyInt))
}

fn parse_type_key_text(body: &str) -> Option<String> {
    let normalized = normalize_textproto_for_rust_protobuf(body);
    protobuf::text_format::parse_from_str::<pb::checked::Type>(&normalized)
        .ok()
        .and_then(|value| type_key_from_proto(&value))
}

fn parse_quoted_field(body: &str, field: &str) -> Option<String> {
    body.lines().find_map(|line| {
        let line = strip_comment(line).trim().to_owned();
        let rest = line.strip_prefix(field)?.trim_start().strip_prefix(':')?;
        parse_quoted(rest.trim_start())
    })
}

fn parse_bool_field(body: &str, field: &str) -> Option<bool> {
    body.lines().find_map(|line| {
        let line = strip_comment(line).trim().to_owned();
        let value = line
            .strip_prefix(field)?
            .trim_start()
            .strip_prefix(':')?
            .trim_start();
        match value {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    })
}

fn extract_block_bodies(input: &str, keyword: &str) -> Vec<String> {
    let chars = input.chars().collect::<Vec<_>>();
    let mut bodies = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if !keyword_starts_block(&chars, index, keyword) {
            index += 1;
            continue;
        }
        let Some(open_brace) = block_open_brace(&chars, index + keyword.len()) else {
            index += keyword.len();
            continue;
        };
        let Some((body, next_index)) = braced_body_from_chars(&chars, open_brace) else {
            break;
        };
        bodies.push(body);
        index = next_index;
    }
    bodies
}

fn find_block_body(input: &str, keyword: &str) -> Option<String> {
    let chars = input.chars().collect::<Vec<_>>();
    let mut index = 0usize;
    while index < chars.len() {
        if keyword_starts_block(&chars, index, keyword) {
            let open_brace = block_open_brace(&chars, index + keyword.len())?;
            return braced_body_from_chars(&chars, open_brace).map(|(body, _)| body);
        }
        index += 1;
    }
    None
}

fn keyword_starts_block(chars: &[char], index: usize, keyword: &str) -> bool {
    let keyword_len = keyword.chars().count();
    if !chars[index..]
        .iter()
        .copied()
        .take(keyword_len)
        .eq(keyword.chars())
    {
        return false;
    }
    let before_is_boundary =
        index == 0 || chars[index - 1].is_whitespace() || matches!(chars[index - 1], '{' | '}');
    let after = chars.get(index + keyword_len).copied();
    before_is_boundary && after.is_some_and(|ch| ch.is_whitespace() || ch == ':' || ch == '{')
}

fn block_open_brace(chars: &[char], mut index: usize) -> Option<usize> {
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    if chars.get(index) == Some(&':') {
        index += 1;
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
    }
    (chars.get(index) == Some(&'{')).then_some(index)
}

fn braced_body_from_chars(chars: &[char], open_brace: usize) -> Option<(String, usize)> {
    let mut index = open_brace + 1;
    let start = index;
    let mut depth = 1usize;
    let mut quote = None;
    let mut escaped = false;

    // Textproto fixture blocks can contain nested message/type blocks and
    // braces in quoted CEL source strings, so this scanner tracks brace depth
    // only when it is outside quoted text.
    while index < chars.len() {
        let ch = chars[index];
        if escaped {
            escaped = false;
        } else if quote.is_some() && ch == '\\' {
            escaped = true;
        } else if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
        } else if quote.is_none() && ch == '{' {
            depth += 1;
        } else if quote.is_none() && ch == '}' {
            depth -= 1;
            if depth == 0 {
                return Some((chars[start..index].iter().collect(), index + 1));
            }
        }
        index += 1;
    }
    None
}

fn normalize_textproto_for_rust_protobuf(text: &str) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    let mut normalized = String::with_capacity(text.len());
    let mut index = 0;
    let mut quote = None;
    let mut escaped = false;

    while index < chars.len() {
        let ch = chars[index];
        if quote.is_some() && ch == '\\' {
            if chars.get(index + 1) == Some(&'\\') {
                normalized.push('\\');
                normalized.push('\\');
                index += 2;
                continue;
            }
            if let Some((decoded, next_index)) = parse_textproto_unicode_escape(&chars, index) {
                // rust-protobuf text_format does not decode \u or \U escapes,
                // but upstream expected values use them. Decode single-slash
                // textproto unicode escapes here while preserving double-slash
                // CEL expression escapes such as "\\u0100".
                normalized.push(decoded);
                index = next_index;
                continue;
            }
            normalized.push(ch);
            escaped = true;
            index += 1;
            continue;
        }
        if escaped {
            normalized.push(ch);
            escaped = false;
            index += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
            normalized.push(ch);
            index += 1;
            continue;
        }

        if quote.is_none() && ch == '[' {
            if let Some((replacement, next_index)) = parse_any_type_url_block(&chars, index) {
                normalized.push_str(&replacement);
                index = next_index;
                continue;
            }
        }

        if quote.is_none() {
            if ch == ':' && colon_starts_message_block(&chars, index) {
                normalized.push(' ');
                index += 1;
                while index < chars.len() && chars[index].is_whitespace() && chars[index] != '\n' {
                    index += 1;
                }
                continue;
            }
            if ch == ',' {
                index += 1;
                continue;
            }
        }

        normalized.push(ch);
        index += 1;
    }

    normalized
        .replace("null_value: 0", "null_value: NULL_VALUE")
        .replace("double_value: Infinity", "double_value: inf")
}

fn parse_textproto_unicode_escape(chars: &[char], start: usize) -> Option<(char, usize)> {
    let marker = *chars.get(start + 1)?;
    let digits = match marker {
        'u' => 4,
        'U' => 8,
        _ => return None,
    };

    let mut value = 0u32;
    for offset in 0..digits {
        let digit = chars.get(start + 2 + offset)?.to_digit(16)?;
        value = value.checked_mul(16)?.checked_add(digit)?;
    }
    char::from_u32(value).map(|decoded| (decoded, start + 2 + digits))
}

fn parse_any_type_url_block(chars: &[char], start: usize) -> Option<(String, usize)> {
    let prefix = "[type.googleapis.com/";
    if !chars[start..]
        .iter()
        .copied()
        .take(prefix.len())
        .eq(prefix.chars())
    {
        return None;
    }

    let mut close_bracket = start + prefix.len();
    while close_bracket < chars.len() && chars[close_bracket] != ']' {
        close_bracket += 1;
    }
    if close_bracket == chars.len() {
        return None;
    }

    let mut open_brace = close_bracket + 1;
    while open_brace < chars.len() && chars[open_brace].is_whitespace() {
        open_brace += 1;
    }
    if chars.get(open_brace) == Some(&':') {
        open_brace += 1;
        while open_brace < chars.len() && chars[open_brace].is_whitespace() {
            open_brace += 1;
        }
    }
    if chars.get(open_brace) != Some(&'{') {
        return None;
    }

    let mut index = open_brace + 1;
    let mut depth = 1usize;
    let mut quote = None;
    let mut escaped = false;
    while index < chars.len() && depth > 0 {
        let ch = chars[index];
        if escaped {
            escaped = false;
        } else if quote.is_some() && ch == '\\' {
            escaped = true;
        } else if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
        } else if quote.is_none() && ch == '{' {
            depth += 1;
        } else if quote.is_none() && ch == '}' {
            depth -= 1;
        }
        index += 1;
    }
    if depth != 0 {
        return None;
    }

    let type_url = chars[start + 1..close_bracket].iter().collect::<String>();
    let body = chars[open_brace + 1..index - 1].iter().collect::<String>();
    let replacement = well_known_any_replacement(&type_url, &body).unwrap_or_else(|| {
        // Descriptor-free message payloads are not parseable as protobuf Any
        // extensions by rust-protobuf. Preserve their text body as bytes so the
        // conformance loader can still build a native expected object value.
        format!(
            "type_url: \"{type_url}\" value: \"{}\"",
            escape_textproto_bytes(body.as_bytes())
        )
    });
    Some((replacement, index))
}

fn well_known_any_replacement(type_url: &str, body: &str) -> Option<String> {
    match type_url {
        "type.googleapis.com/google.protobuf.Duration"
        | "type.googleapis.com/google.protobuf.Timestamp" => {
            let seconds = parse_int_field(body, "seconds").unwrap_or(0);
            let nanos = parse_int_field(body, "nanos").unwrap_or(0);
            let bytes = encode_seconds_nanos_message(seconds, nanos);
            Some(format!(
                "type_url: \"{type_url}\" value: \"{}\"",
                escape_textproto_bytes(&bytes)
            ))
        }
        _ => None,
    }
}

fn parse_int_field(body: &str, name: &str) -> Option<i64> {
    if let Some(index) = body.find(name) {
        let after_name = &body[index + name.len()..];
        let after_colon = after_name.trim_start().strip_prefix(':')?.trim_start();
        let end = after_colon
            .find(|ch: char| !(ch == '-' || ch == '+' || ch.is_ascii_digit()))
            .unwrap_or(after_colon.len());
        if end > 0 {
            return after_colon[..end].parse::<i64>().ok();
        }
    }
    None
}

fn encode_seconds_nanos_message(seconds: i64, nanos: i64) -> Vec<u8> {
    let mut bytes = Vec::new();
    if seconds != 0 {
        encode_varint(1 << 3, &mut bytes);
        encode_varint(seconds as u64, &mut bytes);
    }
    if nanos != 0 {
        encode_varint(2 << 3, &mut bytes);
        encode_varint(nanos as u64, &mut bytes);
    }
    bytes
}

fn encode_varint(mut value: u64, bytes: &mut Vec<u8>) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn escape_textproto_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("\\{byte:03o}"))
        .collect::<String>()
}

fn open_special_frame(line: &str, stack: &mut Vec<Frame>) -> bool {
    if starts_with_block(line, "section") {
        stack.push(Frame::Section { name_seen: false });
        true
    } else if starts_with_block(line, "test") {
        stack.push(Frame::Test { name_seen: false });
        true
    } else {
        false
    }
}

fn starts_with_block(line: &str, keyword: &str) -> bool {
    let Some(rest) = line.strip_prefix(keyword) else {
        return false;
    };
    rest.trim_start()
        .strip_prefix(':')
        .unwrap_or_else(|| rest.trim_start())
        .trim_start()
        .starts_with('{')
}

fn parse_name_field(line: &str) -> Option<String> {
    let rest = line.strip_prefix("name:")?.trim_start();
    parse_quoted(rest)
}

fn parse_quoted(input: &str) -> Option<String> {
    let quote = input.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }

    let mut escaped = false;
    let mut output = String::new();
    for ch in input[quote.len_utf8()..].chars() {
        if escaped {
            output.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return Some(output);
        } else {
            output.push(ch);
        }
    }
    None
}

fn strip_comment(line: &str) -> String {
    let mut escaped = false;
    let mut quote = None;
    let mut output = String::new();

    for ch in line.chars() {
        if escaped {
            output.push(ch);
            escaped = false;
            continue;
        }
        if quote.is_some() && ch == '\\' {
            output.push(ch);
            escaped = true;
            continue;
        }
        if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
            output.push(ch);
            continue;
        }
        if ch == '#' && quote.is_none() {
            break;
        }
        output.push(ch);
    }

    output
}

fn update_stack_for_braces(line: &str, stack: &mut Vec<Frame>, mut skip_first_open: bool) {
    let mut escaped = false;
    let mut quote = None;

    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if quote.is_some() && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
            continue;
        }
        if quote.is_some() {
            continue;
        }

        match ch {
            '{' if skip_first_open => skip_first_open = false,
            '{' => stack.push(Frame::Other),
            '}' => {
                stack.pop();
            }
            _ => {}
        }
    }
}

fn colon_starts_message_block(chars: &[char], colon: usize) -> bool {
    let mut right = colon + 1;
    while right < chars.len() && chars[right].is_whitespace() && chars[right] != '\n' {
        right += 1;
    }
    if chars.get(right) != Some(&'{') {
        return false;
    }

    let mut left = colon;
    while left > 0 && chars[left - 1].is_whitespace() && chars[left - 1] != '\n' {
        left -= 1;
    }
    let ident_end = left;
    while left > 0 && (chars[left - 1].is_ascii_alphanumeric() || chars[left - 1] == '_') {
        left -= 1;
    }

    left < ident_end
        && (left == 0
            || chars[left - 1].is_whitespace()
            || chars[left - 1] == '{'
            || chars[left - 1] == '<')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_ignores_nested_name_fields() {
        let root = workspace_root();
        let corpus = load_corpus(&root).expect("corpus loads");
        let basic = corpus
            .test_files
            .iter()
            .find(|file| file.name == "basic")
            .expect("basic file exists");

        assert!(basic
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .any(|test| test.id == "basic/variables/self_eval_bound_lookup"));
        assert!(
            !basic
                .sections
                .iter()
                .flat_map(|section| &section.tests)
                .any(|test| test.name == "x"),
            "binding names nested under a test must not become test cases"
        );
    }

    #[test]
    fn parser_preserves_upstream_unicode_expected_values() {
        let root = workspace_root();
        let corpus = load_corpus(&root).expect("corpus loads");
        let parse = corpus
            .test_files
            .iter()
            .find(|file| file.name == "parse")
            .expect("parse file exists");
        let lower_u = parse
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "parse/string_literals/single_quoted_lower_u_escapes")
            .expect("unicode literal test exists");

        assert!(matches!(
            &lower_u.expected,
            Some(ExpectedResult::Value(ConformanceValue::String(value)))
                if value.contains('\u{0100}') && value.contains('\u{fffb}')
        ));
    }

    #[test]
    fn parser_preserves_check_control_metadata() {
        let root = workspace_root();
        let corpus = load_corpus(&root).expect("corpus loads");
        let plumbing = corpus
            .test_files
            .iter()
            .find(|file| file.name == "plumbing")
            .expect("plumbing file exists");
        let skip_check = plumbing
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "plumbing/check_inputs/skip_check")
            .expect("skip_check test exists");

        assert!(skip_check.disable_check);
        assert!(!skip_check.check_only);
    }

    #[test]
    fn parser_preserves_namespace_container_metadata() {
        let root = workspace_root();
        let corpus = load_corpus(&root).expect("corpus loads");
        let namespace = corpus
            .test_files
            .iter()
            .find(|file| file.name == "namespace")
            .expect("namespace file exists");
        let container_lookup = namespace
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "namespace/namespace/self_eval_container_lookup")
            .expect("container lookup test exists");

        // cel-spec namespace cases carry a `container` field that controls
        // identifier resolution; the native runner must not discard it while
        // loading textproto fixtures.
        assert_eq!(container_lookup.container.as_deref(), Some("x"));
    }

    #[test]
    fn parser_preserves_type_deduction_typed_result_metadata() {
        let root = workspace_root();
        let corpus = load_corpus(&root).expect("corpus loads");
        let type_deductions = corpus
            .test_files
            .iter()
            .find(|file| file.name == "type_deductions")
            .expect("type deduction file exists");

        let constant_bool = type_deductions
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "type_deductions/constant_literals/bool")
            .expect("constant bool case exists");
        assert_eq!(constant_bool.expr.as_deref(), Some("true"));
        assert!(matches!(
            &constant_bool.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Bool(true),
                deduced_type,
            })) if deduced_type == "bool"
        ));

        let map = type_deductions
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "type_deductions/complex_initializers/map")
            .expect("map initializer case exists");
        assert_eq!(map.expr.as_deref(), Some("{'abc': 123}"));
        assert!(matches!(
            &map.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Map(entries),
                deduced_type,
            })) if deduced_type == "map<string,int>"
                && matches!(
                    entries.as_slice(),
                    [(ConformanceValue::String(key), ConformanceValue::Int(123))]
                        if key == "abc"
                )
        ));

        let check_only = type_deductions
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "type_deductions/functions/function_result_type")
            .expect("check-only function case exists");
        assert_eq!(check_only.expr.as_deref(), Some("fn('abc', 123)"));
        assert!(check_only.check_only);
        assert!(check_only.has_type_env);
        assert!(matches!(
            &check_only.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "string"
        ));
        let function = check_only
            .type_env
            .functions
            .get("fn")
            .expect("function type_env declaration should parse");
        assert_eq!(
            function.overloads(),
            &[cel::FunctionOverload::new(
                vec![cel::Type::String, cel::Type::Int],
                cel::Type::String
            )
            .with_overload_id("fn_string_int")]
        );
        assert!(
            check_only.type_env.unsupported.is_empty(),
            "supported function declarations should be available to the native runner"
        );

        let wrapper_promotion = type_deductions
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| test.id == "type_deductions/wrappers/wrapper_promotion")
            .expect("wrapper promotion case exists");
        assert!(wrapper_promotion.has_type_env);
        assert_eq!(
            wrapper_promotion.type_env.variables.get("msg"),
            Some(&cel::Type::Message(
                "cel.expr.conformance.proto3.TestAllTypes".to_owned()
            ))
        );
        assert!(
            wrapper_promotion.type_env.unsupported.is_empty(),
            "simple ident type_env declarations should be available to the native runner"
        );

        let legacy_message = type_deductions
            .sections
            .iter()
            .flat_map(|section| &section.tests)
            .find(|test| {
                test.id
                    == "type_deductions/legacy_nullable_types/null_assignable_to_message_parameter_candidate"
            })
            .expect("legacy nullable message case exists");
        assert_eq!(
            legacy_message.type_env.variables.get("msg"),
            Some(&cel::Type::Message(
                "cel.expr.conformance.proto3.TestAllTypes".to_owned()
            ))
        );
        assert!(matches!(
            &legacy_message.bindings["msg"],
            Value::Object { type_name, fields }
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && fields.is_empty()
        ));
        assert!(
            legacy_message.unsupported_bindings.is_empty(),
            "fallback parser should preserve simple object bindings for legacy nullable cases"
        );
    }

    #[test]
    fn parser_decodes_test_suite_common_cases() {
        let root =
            std::env::temp_dir().join(format!("rust-cel-suite-corpus-test-{}", std::process::id()));
        let suite_dir = root.join("suite_inputs");
        std::fs::create_dir_all(&suite_dir).expect("suite input directory created");
        let path = suite_dir.join("common.textproto");
        std::fs::write(
            &path,
            r#"
name: "suite"
sections {
  name: "common"
  tests {
    name: "typed_value"
    expr: "x + 1"
    env {
      container: "cel.expr.conformance.proto3"
      declarations {
        name: "x"
        ident { type { primitive: INT64 } }
      }
    }
    input {
      key: "x"
      value { value { int64_value: 41 } }
    }
    output { result_value { int64_value: 42 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "check_only"
    expr: "x"
    env {
      declarations {
        name: "x"
        ident { type { primitive: STRING } }
      }
    }
    deduced_type { primitive: STRING }
  }
  tests {
    name: "eval_error"
    expr: "1 / 0"
    disable_check: true
    output {
      eval_error {
        errors { message: "division by zero" }
      }
    }
  }
  tests {
    name: "expr_input"
    expr: "y"
    input {
      key: "y"
      value { expr: "1 + 1" }
    }
    output { result_value { int64_value: 2 } }
  }
  tests {
    name: "known_extension_metadata"
    expr: "[1, 2].first().value()"
    env {
      extensions {
        name: "optional"
        version: "2"
      }
    }
    output { result_value { int64_value: 1 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "unknown_extension_fails_closed"
    expr: "true"
    env {
      extensions {
        name: "example.experimental"
        version: "v1"
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "expr_input_references_literal_binding"
    expr: "z"
    input {
      key: "x"
      value { value { int64_value: 2 } }
    }
    input {
      key: "z"
      value { expr: "x * 3" }
    }
    output { result_value { int64_value: 6 } }
  }
  tests {
    name: "result_expr_references_literal_binding"
    expr: "x + 3"
    env {
      declarations {
        name: "x"
        ident { type { primitive: INT64 } }
      }
    }
    input {
      key: "x"
      value { value { int64_value: 4 } }
    }
    output { result_expr: "x + 3" }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "context_expr_flattens_message_fields"
    expr: "single_int64 + single_int32"
    env { container: "cel.expr.conformance.proto3" }
    input_context { context_expr: "TestAllTypes{single_int64: 5, single_int32: 7}" }
    output { result_value { int64_value: 12 } }
  }
  tests {
    name: "context_expr_requires_message"
    expr: "true"
    input_context { context_expr: "42" }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "context_message_flattens_any_message_fields"
    expr: "single_int64 - single_int32"
    input_context {
      context_message {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_int64: 20
          single_int32: 3
        }
      }
    }
    output { result_value { int64_value: 17 } }
  }
  tests {
    name: "context_message_requires_message_object"
    expr: "true"
    input_context {
      context_message {
        [type.googleapis.com/google.protobuf.Int32Value] {
          value: 1
        }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "context_variable_declares_message_fields"
    expr: "single_int64 + single_int32"
    env {
      context_variable { type_name: "cel.expr.conformance.proto3.TestAllTypes" }
    }
    input_context {
      context_message {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_int64: 9
          single_int32: 4
        }
      }
    }
    output { result_value { int64_value: 13 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "context_variable_rejects_declarations"
    expr: "x"
    env {
      context_variable { type_name: "cel.expr.conformance.proto3.TestAllTypes" }
      declarations {
        name: "x"
        ident { type { primitive: INT64 } }
      }
    }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "context_variable_uses_message_type_extension"
    expr: "score + count"
    env {
      context_variable { type_name: "example.Context" }
      message_type_extension {
        file {
          name: "example/context.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "Context"
            field {
              name: "score"
              number: 1
              label: LABEL_OPTIONAL
              type: TYPE_INT64
            }
            field {
              name: "count"
              number: 2
              label: LABEL_OPTIONAL
              type: TYPE_INT32
            }
            field {
              name: "labels"
              number: 3
              label: LABEL_REPEATED
              type: TYPE_STRING
            }
            nested_type {
              name: "Nested"
              field {
                name: "enabled"
                number: 1
                label: LABEL_OPTIONAL
                type: TYPE_BOOL
              }
            }
            field {
              name: "nested"
              number: 4
              label: LABEL_OPTIONAL
              type: TYPE_MESSAGE
              type_name: ".example.Context.Nested"
            }
          }
        }
      }
    }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "context_variable_message_type_extension_map_field"
    expr: "labels['tier']"
    env {
      context_variable { type_name: "example.Context" }
      message_type_extension {
        file {
          name: "example/context.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "Context"
            nested_type {
              name: "LabelsEntry"
              field {
                name: "key"
                number: 1
                label: LABEL_OPTIONAL
                type: TYPE_STRING
              }
              field {
                name: "value"
                number: 2
                label: LABEL_OPTIONAL
                type: TYPE_STRING
              }
              options { map_entry: true }
            }
            field {
              name: "labels"
              number: 1
              label: LABEL_REPEATED
              type: TYPE_MESSAGE
              type_name: ".example.Context.LabelsEntry"
            }
          }
        }
      }
    }
    deduced_type { primitive: STRING }
  }
  tests {
    name: "context_variable_message_type_extension_nested_field"
    expr: "nested.enabled"
    env {
      context_variable { type_name: "example.Context" }
      message_type_extension {
        file {
          name: "example/context.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "Context"
            nested_type {
              name: "Nested"
              field {
                name: "enabled"
                number: 1
                label: LABEL_OPTIONAL
                type: TYPE_BOOL
              }
            }
            field {
              name: "nested"
              number: 1
              label: LABEL_OPTIONAL
              type: TYPE_MESSAGE
              type_name: ".example.Context.Nested"
            }
          }
        }
      }
    }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "message_type_extension_declares_message_field_types"
    expr: "ctx.score + ctx.count"
    env {
      declarations {
        name: "ctx"
        ident { type { message_type: "example.Context" } }
      }
      message_type_extension {
        file {
          name: "example/context.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "Context"
            field {
              name: "score"
              number: 1
              label: LABEL_OPTIONAL
              type: TYPE_INT64
            }
            field {
              name: "count"
              number: 2
              label: LABEL_OPTIONAL
              type: TYPE_INT32
            }
          }
        }
      }
    }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "import_abbreviates_message_type"
    expr: "TestAllTypes{single_int64: 7}.single_int64"
    env {
      imports { name: "cel.expr.conformance.proto3.TestAllTypes" }
    }
    output { result_value { int64_value: 7 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "conflicting_import_alias_fails_closed"
    expr: "true"
    env {
      imports { name: "example.one.TestAllTypes" }
      imports { name: "example.two.TestAllTypes" }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "default_stdlib_metadata"
    expr: "size([1, 2])"
    env { stdlib {} }
    output { result_value { int64_value: 2 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "disabled_stdlib_macros_keep_operators"
    expr: "1 + 2"
    env { stdlib { disable_macros: true } }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "included_stdlib_macro_metadata"
    expr: "[1, 2].exists(x, x == 2)"
    env { stdlib { include_macros: "exists" } }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "excluded_stdlib_macro_keeps_operators"
    expr: "1 + 2"
    env { stdlib { exclude_macros: "exists" } }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "excluded_stdlib_function_keeps_operators"
    expr: "1 + 2"
    env {
      stdlib {
        exclude_functions { name: "size" }
      }
    }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "included_stdlib_function_size"
    expr: "size([1, 2])"
    env {
      stdlib {
        include_functions { name: "size" }
      }
    }
    output { result_value { int64_value: 2 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "included_stdlib_operator_equals"
    expr: "'hello' == 'hello'"
    env {
      stdlib {
        include_functions { name: "_==_" }
      }
    }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "included_stdlib_overload_add_int"
    expr: "1 + 2"
    env {
      stdlib {
        include_functions {
          name: "_+_"
          function { overloads { overload_id: "add_int64" } }
        }
      }
    }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "excluded_stdlib_overload_add_string_keeps_int_add"
    expr: "1 + 2"
    env {
      stdlib {
        exclude_functions {
          name: "_+_"
          function { overloads { overload_id: "add_string" } }
        }
      }
    }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "disabled_stdlib_declares_no_std_env"
    expr: "x"
    env {
      stdlib { disabled: true }
      declarations {
        name: "x"
        ident { type { primitive: INT64 } }
      }
    }
    output { result_value { int64_value: 7 } }
  }
  tests {
    name: "deprecated_disable_standard_declares_no_std_env"
    expr: "x"
    env {
      disable_standard_cel_declarations: true
      declarations {
        name: "x"
        ident { type { primitive: INT64 } }
      }
    }
    output { result_value { int64_value: 8 } }
  }
  tests {
    name: "narrowed_stdlib_fails_closed"
    expr: "true"
    env { stdlib { include_macros: "exists" } }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "narrowed_stdlib_functions_fail_closed"
    expr: "true"
    env {
      stdlib {
        disable_macros: true
        exclude_macros: "map"
        include_functions { name: "size" }
        exclude_functions { name: "string" }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "expression_input_dependency_chain"
    expr: "a"
    input {
      key: "x"
      value { value { int64_value: 3 } }
    }
    input {
      key: "a"
      value { expr: "b + 3" }
    }
    input {
      key: "b"
      value { expr: "x + 4" }
    }
    output { result_value { int64_value: 10 } }
  }
  tests {
    name: "feature_macro_call_tracking_metadata"
    expr: "[1, 2].exists(x, x == 2)"
    env {
      features {
        name: "cel.feature.macro_call_tracking"
        enabled: true
      }
    }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "deprecated_enable_macro_call_tracking_metadata"
    expr: "[1].exists(x, x == 1)"
    env { enable_macro_call_tracking: true }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "feature_cross_type_numeric_comparisons_metadata"
    expr: "1.0 < 2"
    env {
      features {
        name: "cel.feature.cross_type_numeric_comparisons"
        enabled: true
      }
    }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "feature_cross_type_numeric_comparisons_disabled_dynamic_metadata"
    expr: "dyn(1.0) < 2"
    env {
      features {
        name: "cel.feature.cross_type_numeric_comparisons"
        enabled: false
      }
    }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "feature_cross_type_numeric_comparisons_disabled_static_error_metadata"
    expr: "1.0 < 2"
    env {
      features {
        name: "cel.feature.cross_type_numeric_comparisons"
        enabled: false
      }
    }
    output {
      eval_error {
        errors {
          message: "found no matching overload for '_<_' applied to '(double, int)'"
        }
      }
    }
  }
  tests {
    name: "validator_timestamp_literal_metadata"
    expr: "timestamp('2024-01-01T00:00:00Z') == timestamp('2024-01-01T00:00:00Z')"
    env { validators { name: "cel.validator.timestamp" } }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "validator_duration_literal_metadata"
    expr: "duration('1h') == duration('3600s')"
    env { validators { name: "cel.validator.duration" } }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "validator_matches_literal_metadata"
    expr: "'abc'.matches('a.*')"
    env { validators { name: "cel.validator.matches" } }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "validator_homogeneous_literals_metadata"
    expr: "[1, 2, 3].size() == 3"
    env { validators { name: "cel.validator.homogeneous_literals" } }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "validator_comprehension_nesting_limit_metadata"
    expr: "[1, 2].exists(x, x == 2)"
    env {
      validators {
        name: "cel.validator.comprehension_nesting_limit"
        config {
          key: "limit"
          value { number_value: 1 }
        }
      }
    }
    output { result_value { bool_value: true } }
    deduced_type { primitive: BOOL }
  }
  tests {
    name: "unknown_feature_fails_closed"
    expr: "true"
    env {
      features {
        name: "cel.feature.example_unknown"
        enabled: true
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "disabled_macro_call_tracking_feature_fails_closed"
    expr: "true"
    env {
      features {
        name: "cel.feature.macro_call_tracking"
        enabled: false
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "message_type_extension_textproto_enum_label"
    expr: "status == example.Status.RUNNING"
    env {
      context_variable { type_name: "example.EnumHolder" }
      message_type_extension {
        file {
          name: "example/enum_holder.proto"
          package: "example"
          syntax: "proto3"
          enum_type {
            name: "Status"
            value {
              name: "UNKNOWN"
              number: 0
            }
            value {
              name: "RUNNING"
              number: 2
            }
          }
          message_type {
            name: "EnumHolder"
            field {
              name: "status"
              number: 1
              label: LABEL_OPTIONAL
              type: TYPE_ENUM
              type_name: ".example.Status"
            }
          }
        }
      }
    }
    input_context {
      context_message {
        [type.googleapis.com/example.EnumHolder] {
          status: RUNNING
        }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "message_type_extension_textproto_repeated_scalar_fields"
    expr: "scores[0] + scores[1] == 5 && statuses[0] == example.Status.RUNNING && statuses[1] == example.Status.STOPPED"
    env {
      context_variable { type_name: "example.Batch" }
      message_type_extension {
        file {
          name: "example/batch.proto"
          package: "example"
          syntax: "proto3"
          enum_type {
            name: "Status"
            value {
              name: "UNKNOWN"
              number: 0
            }
            value {
              name: "RUNNING"
              number: 2
            }
            value {
              name: "STOPPED"
              number: 3
            }
          }
          message_type {
            name: "Batch"
            field {
              name: "scores"
              number: 1
              label: LABEL_REPEATED
              type: TYPE_INT64
            }
            field {
              name: "statuses"
              number: 2
              label: LABEL_REPEATED
              type: TYPE_ENUM
              type_name: ".example.Status"
            }
          }
        }
      }
    }
    input_context {
      context_message {
        [type.googleapis.com/example.Batch] {
          scores: 2
          scores: 3
          statuses: RUNNING
          statuses: STOPPED
        }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "message_type_extension_textproto_map_enum_labels"
    expr: "statuses['job'] == example.Status.RUNNING && statuses['other'] == example.Status.STOPPED"
    env {
      context_variable { type_name: "example.StatusMap" }
      message_type_extension {
        file {
          name: "example/status_map.proto"
          package: "example"
          syntax: "proto3"
          enum_type {
            name: "Status"
            value {
              name: "UNKNOWN"
              number: 0
            }
            value {
              name: "RUNNING"
              number: 2
            }
            value {
              name: "STOPPED"
              number: 3
            }
          }
          message_type {
            name: "StatusMap"
            nested_type {
              name: "StatusesEntry"
              field {
                name: "key"
                number: 1
                label: LABEL_OPTIONAL
                type: TYPE_STRING
              }
              field {
                name: "value"
                number: 2
                label: LABEL_OPTIONAL
                type: TYPE_ENUM
                type_name: ".example.Status"
              }
              options { map_entry: true }
            }
            field {
              name: "statuses"
              number: 1
              label: LABEL_REPEATED
              type: TYPE_MESSAGE
              type_name: ".example.StatusMap.StatusesEntry"
            }
          }
        }
      }
    }
    input_context {
      context_message {
        [type.googleapis.com/example.StatusMap] {
          statuses {
            key: "job"
            value: RUNNING
          }
          statuses {
            key: "other"
            value: STOPPED
          }
        }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "message_type_extension_binary_map_fixed_width_values"
    expr: "values[1u] == 7u && values[2u] == 9u"
    env {
      context_variable { type_name: "example.FixedMap" }
      message_type_extension {
        file {
          name: "example/fixed_map.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "FixedMap"
            nested_type {
              name: "ValuesEntry"
              field {
                name: "key"
                number: 1
                label: LABEL_OPTIONAL
                type: TYPE_UINT32
              }
              field {
                name: "value"
                number: 2
                label: LABEL_OPTIONAL
                type: TYPE_FIXED32
              }
              options { map_entry: true }
            }
            field {
              name: "values"
              number: 1
              label: LABEL_REPEATED
              type: TYPE_MESSAGE
              type_name: ".example.FixedMap.ValuesEntry"
            }
          }
        }
      }
    }
    input_context {
      context_message {
        type_url: "type.googleapis.com/example.FixedMap"
        value: "\012\007\010\001\025\007\000\000\000\012\007\010\002\025\011\000\000\000"
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "context_message_decodes_textproto_repeated_timestamp_field"
    expr: "timestamps.size() == 2 && timestamps[0] == timestamp('1970-01-01T00:16:40Z') && timestamps[1] == timestamp('1970-01-12T13:46:40Z')"
    env {
      context_variable { type_name: "example.Schedule" }
      message_type_extension {
        file {
          name: "example/schedule.proto"
          package: "example"
          syntax: "proto3"
          dependency: "google/protobuf/timestamp.proto"
          message_type {
            name: "Schedule"
            field {
              name: "timestamps"
              number: 1
              label: LABEL_REPEATED
              type: TYPE_MESSAGE
              type_name: ".google.protobuf.Timestamp"
            }
          }
        }
      }
    }
    input_context {
      context_message {
        [type.googleapis.com/example.Schedule] {
          timestamps { seconds: 1000 }
          timestamps { seconds: 1000000 }
        }
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "env_import_rejects_bare_type_name"
    expr: "true"
    env {
      imports { name: "TestAllTypes" }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "env_import_abbreviates_descriptor_message_type"
    expr: "Context{score: 9}.score"
    env {
      imports { name: "example.Context" }
      message_type_extension {
        file {
          name: "example/context_import.proto"
          package: "example"
          syntax: "proto3"
          message_type {
            name: "Context"
            field {
              name: "score"
              number: 1
              label: LABEL_OPTIONAL
              type: TYPE_INT64
            }
          }
        }
      }
    }
    output { result_value { int64_value: 9 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "env_extension_latest_version_metadata"
    expr: "math.greatest([1, 3, 2])"
    env {
      extensions {
        name: "math"
        version: "latest"
      }
    }
    output { result_value { int64_value: 3 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "env_extension_duplicate_same_version_is_idempotent"
    expr: "math.least(3, 1, 2)"
    env {
      extensions {
        name: "math"
        version: "0"
      }
      extensions {
        name: "math"
        version: "0"
      }
    }
    output { result_value { int64_value: 1 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "env_extension_conflicting_versions_reject"
    expr: "true"
    env {
      extensions {
        name: "math"
        version: "0"
      }
      extensions {
        name: "math"
        version: "1"
      }
    }
    output {
      eval_error {
        errors {
          message: "env.extensions:math@1 conflicts with already configured math@0"
        }
      }
    }
  }
  tests {
    name: "env_extension_invalid_version_rejects"
    expr: "true"
    env {
      extensions {
        name: "optional"
        version: "v1"
      }
    }
    output { result_value { bool_value: true } }
  }
  tests {
    name: "env_extension_optional_v1_opt_flat_map"
    expr: "optional.of(1).optFlatMap(x, optional.of(x + 1)).value()"
    env {
      extensions {
        name: "optional"
        version: "1"
      }
    }
    output { result_value { int64_value: 2 } }
    deduced_type { primitive: INT64 }
  }
  tests {
    name: "env_extension_optional_v1_rejects_first"
    expr: "[1].first().value()"
    env {
      extensions {
        name: "optional"
        version: "1"
      }
    }
    output {
      eval_error {
        errors {
          message: "env.extensions:optional@1 does not include \"first\""
        }
      }
    }
  }
  tests {
    name: "env_extension_full_name_math_v1"
    expr: "math.ceil(1.2)"
    env {
      extensions {
        name: "cel.lib.ext.math"
        version: "1"
      }
    }
    output { result_value { double_value: 2.0 } }
    deduced_type { primitive: DOUBLE }
  }
  tests {
    name: "env_extension_sets_contains"
    expr: "sets.contains([1, 2], [2])"
    env {
      extensions {
        name: "sets"
        version: "latest"
      }
    }
    output { result_value { bool_value: true } }
  }
}
"#,
        )
        .expect("suite textproto written");

        let file = load_test_suite_file(&root, &path).expect("suite textproto parses");

        assert_eq!(file.name, "suite");
        assert_eq!(file.source, PathBuf::from("suite_inputs/common.textproto"));
        assert_eq!(file.sections.len(), 1);
        assert_eq!(file.sections[0].name, "common");
        assert_eq!(file.sections[0].tests.len(), 61);

        let typed_value = &file.sections[0].tests[0];
        assert_eq!(typed_value.id, "suite/common/typed_value");
        assert_eq!(typed_value.expr.as_deref(), Some("x + 1"));
        assert_eq!(
            typed_value.container.as_deref(),
            Some("cel.expr.conformance.proto3")
        );
        assert_eq!(typed_value.bindings["x"], Value::Int(41));
        assert!(typed_value.has_type_env);
        assert_eq!(typed_value.type_env.variables.get("x"), Some(&Type::Int));
        assert!(matches!(
            &typed_value.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(42),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let check_only = &file.sections[0].tests[1];
        assert!(check_only.check_only);
        assert_eq!(check_only.type_env.variables.get("x"), Some(&Type::String));
        assert!(matches!(
            &check_only.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "string"
        ));

        let eval_error = &file.sections[0].tests[2];
        assert!(eval_error.disable_check);
        assert!(matches!(
            &eval_error.expected,
            Some(ExpectedResult::EvalError(messages))
                if messages.iter().any(|message| message == "division by zero")
        ));

        let expr_input = &file.sections[0].tests[3];
        assert_eq!(expr_input.bindings["y"], Value::Int(2));
        assert!(
            expr_input.unsupported_bindings.is_empty(),
            "suite expression-valued inputs with deterministic literal expressions should load"
        );

        let known_extension = &file.sections[0].tests[4];
        assert_eq!(
            known_extension.type_env.extensions,
            vec!["optional@2".to_owned()]
        );
        assert!(
            known_extension.type_env.unsupported.is_empty(),
            "recognized suite env.extensions entries should be recorded without failing the case"
        );
        assert!(matches!(
            &known_extension.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(1),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let unknown_extension = &file.sections[0].tests[5];
        assert_eq!(
            unknown_extension.type_env.unsupported,
            vec!["env.extensions:example.experimental@v1".to_owned()]
        );

        let dependent_expr_input = &file.sections[0].tests[6];
        assert_eq!(dependent_expr_input.bindings["x"], Value::Int(2));
        assert_eq!(dependent_expr_input.bindings["z"], Value::Int(6));
        assert!(
            dependent_expr_input.unsupported_bindings.is_empty(),
            "suite expression-valued inputs should evaluate against earlier literal bindings"
        );
        assert!(matches!(
            &expr_input.expected,
            Some(ExpectedResult::Value(ConformanceValue::Int(2)))
        ));

        let result_expr = &file.sections[0].tests[7];
        assert_eq!(result_expr.bindings["x"], Value::Int(4));
        assert!(matches!(
            &result_expr.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(7),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let context_expr = &file.sections[0].tests[8];
        assert_eq!(context_expr.bindings["single_int64"], Value::Int(5));
        assert_eq!(context_expr.bindings["single_int32"], Value::Int(7));
        assert!(
            context_expr.unsupported_bindings.is_empty(),
            "suite context_expr values that evaluate to messages should expose fields as top-level bindings"
        );

        let scalar_context_expr = &file.sections[0].tests[9];
        assert_eq!(
            scalar_context_expr.unsupported_bindings,
            vec!["input_context".to_owned()]
        );

        let context_message = &file.sections[0].tests[10];
        assert_eq!(context_message.bindings["single_int64"], Value::Int(20));
        assert_eq!(context_message.bindings["single_int32"], Value::Int(3));
        assert!(
            context_message.unsupported_bindings.is_empty(),
            "suite context_message Any values should expose message fields as top-level bindings"
        );

        let scalar_context_message = &file.sections[0].tests[11];
        assert_eq!(
            scalar_context_message.unsupported_bindings,
            vec!["input_context.context_message".to_owned()]
        );

        let context_variable = &file.sections[0].tests[12];
        assert_eq!(
            context_variable.type_env.variables.get("single_int64"),
            Some(&Type::Int)
        );
        assert_eq!(
            context_variable.type_env.variables.get("single_int32"),
            Some(&Type::Int)
        );
        assert!(context_variable.type_env.unsupported.is_empty());
        assert!(matches!(
            &context_variable.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(13),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let mixed_context_variable = &file.sections[0].tests[13];
        assert_eq!(
            mixed_context_variable.type_env.unsupported,
            vec!["env.context_variable.with_declarations".to_owned()]
        );

        let descriptor_context_variable = &file.sections[0].tests[14];
        assert!(descriptor_context_variable.check_only);
        assert_eq!(
            descriptor_context_variable.type_env.variables.get("score"),
            Some(&Type::Int)
        );
        assert_eq!(
            descriptor_context_variable.type_env.variables.get("count"),
            Some(&Type::Int)
        );
        assert_eq!(
            descriptor_context_variable.type_env.variables.get("labels"),
            Some(&Type::List(Box::new(Type::String)))
        );
        assert_eq!(
            descriptor_context_variable.type_env.variables.get("nested"),
            Some(&Type::Message("example.Context.Nested".to_owned()))
        );
        assert!(
            descriptor_context_variable.type_env.unsupported.is_empty(),
            "message_type_extension descriptors should provide context_variable field metadata"
        );
        assert!(matches!(
            &descriptor_context_variable.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "int"
        ));

        let descriptor_map_context_variable = &file.sections[0].tests[15];
        assert!(descriptor_map_context_variable.check_only);
        assert_eq!(
            descriptor_map_context_variable
                .type_env
                .variables
                .get("labels"),
            Some(&Type::Map(Box::new(Type::String), Box::new(Type::String)))
        );
        assert!(
            descriptor_map_context_variable
                .type_env
                .unsupported
                .is_empty(),
            "message_type_extension map_entry fields should become CEL map variables"
        );
        assert!(matches!(
            &descriptor_map_context_variable.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "string"
        ));

        let descriptor_nested_context_variable = &file.sections[0].tests[16];
        assert!(descriptor_nested_context_variable.check_only);
        assert_eq!(
            descriptor_nested_context_variable
                .type_env
                .message_fields
                .get("example.Context.Nested")
                .and_then(|fields| fields.get("enabled")),
            Some(&Type::Bool)
        );
        assert!(matches!(
            &descriptor_nested_context_variable.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "bool"
        ));

        let descriptor_declared_message = &file.sections[0].tests[17];
        assert!(descriptor_declared_message.check_only);
        assert_eq!(
            descriptor_declared_message.type_env.variables.get("ctx"),
            Some(&Type::Message("example.Context".to_owned()))
        );
        assert_eq!(
            descriptor_declared_message
                .type_env
                .message_fields
                .get("example.Context")
                .and_then(|fields| fields.get("score")),
            Some(&Type::Int)
        );
        assert!(
            descriptor_declared_message.type_env.unsupported.is_empty(),
            "message_type_extension should supply field metadata for declared message variables"
        );
        assert!(matches!(
            &descriptor_declared_message.expected,
            Some(ExpectedResult::TypeOnly { deduced_type }) if deduced_type == "int"
        ));

        let imported_message_type = &file.sections[0].tests[18];
        assert_eq!(
            imported_message_type.type_env.imports.get("TestAllTypes"),
            Some(&"cel.expr.conformance.proto3.TestAllTypes".to_owned())
        );
        assert!(
            imported_message_type.type_env.unsupported.is_empty(),
            "suite env.imports entries should become type aliases when the imported type has a simple name"
        );
        assert!(matches!(
            &imported_message_type.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(7),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let conflicting_import_alias = &file.sections[0].tests[19];
        assert_eq!(
            conflicting_import_alias.type_env.unsupported,
            vec!["env.imports:TestAllTypes".to_owned()]
        );

        let bare_import = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_import_rejects_bare_type_name")
            .expect("bare import case");
        assert_eq!(
            bare_import.type_env.unsupported,
            vec!["env.imports:TestAllTypes".to_owned()],
            "suite env.imports should reject non-qualified bare type names"
        );

        let descriptor_import = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_import_abbreviates_descriptor_message_type")
            .expect("descriptor-backed import case");
        assert_eq!(
            descriptor_import.type_env.imports.get("Context"),
            Some(&"example.Context".to_owned()),
            "suite env.imports should alias descriptor-backed qualified message types"
        );
        assert!(
            descriptor_import
                .type_env
                .message_fields
                .contains_key("example.Context"),
            "message_type_extension should provide fields for the imported descriptor type"
        );

        let latest_extension = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_latest_version_metadata")
            .expect("latest extension case");
        assert_eq!(
            latest_extension.type_env.extensions,
            vec!["math@latest".to_owned()]
        );
        assert!(
            latest_extension.type_env.unsupported.is_empty(),
            "latest is a valid version marker for supported suite env.extensions"
        );

        let duplicate_extension = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_duplicate_same_version_is_idempotent")
            .expect("duplicate same-version extension case");
        assert_eq!(
            duplicate_extension.type_env.extensions,
            vec!["math@0".to_owned()],
            "duplicate same-version suite env.extensions entries should collapse to one metadata key"
        );
        assert!(
            duplicate_extension.type_env.unsupported.is_empty(),
            "duplicate same-version suite env.extensions entries should be idempotent"
        );

        let conflicting_extension = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_conflicting_versions_reject")
            .expect("conflicting extension version case");
        assert_eq!(
            conflicting_extension.type_env.unsupported,
            vec![
                "env.extensions:math@1 conflicts with already configured math@0".to_owned()
            ],
            "suite env.extensions should fail closed when one extension is configured with conflicting versions"
        );

        let invalid_extension = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_invalid_version_rejects")
            .expect("invalid extension case");
        assert_eq!(
            invalid_extension.type_env.unsupported,
            vec!["env.extensions:optional@v1".to_owned()]
        );

        let optional_v1_allowed = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_optional_v1_opt_flat_map")
            .expect("optional v1 allowlisted helper case");
        assert_eq!(
            optional_v1_allowed.type_env.extensions,
            vec!["optional@1".to_owned()]
        );
        assert!(
            optional_v1_allowed.type_env.unsupported.is_empty(),
            "optional@1 should be a supported extension version for v1 helper cases"
        );

        let optional_v1_rejected = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_optional_v1_rejects_first")
            .expect("optional v1 reject helper case");
        assert_eq!(
            optional_v1_rejected.type_env.extensions,
            vec!["optional@1".to_owned()]
        );
        assert!(
            optional_v1_rejected.type_env.unsupported.is_empty(),
            "version-specific helper checks happen in the runner after parsing the expression"
        );

        let full_name_extension = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_full_name_math_v1")
            .expect("full-name extension case");
        assert_eq!(
            full_name_extension.type_env.extensions,
            vec!["math@1".to_owned()],
            "canonical cel-go extension library names should be normalized before runner preflight"
        );
        assert!(
            full_name_extension.type_env.unsupported.is_empty(),
            "supported cel-go extension library names should not fail closed"
        );

        let sets_alias = file.sections[0]
            .tests
            .iter()
            .find(|case| case.name == "env_extension_sets_contains")
            .expect("sets extension alias case");
        assert_eq!(
            sets_alias.type_env.extensions,
            vec!["sets@latest".to_owned()],
            "sets should be normalized as a supported cel-go extension alias"
        );
        assert!(
            sets_alias.type_env.unsupported.is_empty(),
            "promoted sets extension metadata should not fail closed"
        );

        let default_stdlib = &file.sections[0].tests[20];
        assert!(
            default_stdlib.type_env.stdlib.is_some(),
            "explicit default stdlib metadata should be preserved"
        );
        assert!(
            default_stdlib.type_env.unsupported.is_empty(),
            "stdlib {{}} should be a no-op standard environment declaration"
        );
        assert!(matches!(
            &default_stdlib.expected,
            Some(ExpectedResult::Typed(TypedExpectedResult {
                value: ConformanceValue::Int(2),
                deduced_type,
            })) if deduced_type == "int"
        ));

        let disabled_stdlib_macros = &file.sections[0].tests[21];
        assert!(
            disabled_stdlib_macros
                .type_env
                .stdlib
                .as_ref()
                .is_some_and(|stdlib| stdlib.disable_macros),
            "stdlib.disable_macros metadata should be preserved"
        );
        assert!(
            disabled_stdlib_macros.type_env.unsupported.is_empty(),
            "stdlib.disable_macros should be supported as parser metadata"
        );

        let included_stdlib_macro = &file.sections[0].tests[22];
        assert_eq!(
            included_stdlib_macro
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .include_macros,
            vec!["exists".to_owned()]
        );
        assert!(
            included_stdlib_macro.type_env.unsupported.is_empty(),
            "stdlib.include_macros should be supported as parser metadata"
        );

        let excluded_stdlib_macro = &file.sections[0].tests[23];
        assert_eq!(
            excluded_stdlib_macro
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .exclude_macros,
            vec!["exists".to_owned()]
        );
        assert!(
            excluded_stdlib_macro.type_env.unsupported.is_empty(),
            "stdlib.exclude_macros should be supported as parser metadata"
        );

        let excluded_stdlib_function = &file.sections[0].tests[24];
        assert_eq!(
            excluded_stdlib_function
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .exclude_functions,
            vec!["size".to_owned()]
        );
        assert!(
            excluded_stdlib_function.type_env.unsupported.is_empty(),
            "stdlib.exclude_functions should be supported as parser metadata"
        );

        let included_stdlib_function = &file.sections[0].tests[25];
        assert_eq!(
            included_stdlib_function
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .include_functions,
            vec!["size".to_owned()]
        );
        assert!(
            included_stdlib_function.type_env.unsupported.is_empty(),
            "name-level stdlib.include_functions should be supported as parser metadata"
        );

        let included_stdlib_operator = &file.sections[0].tests[26];
        assert_eq!(
            included_stdlib_operator
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .include_functions,
            vec!["_==_".to_owned()]
        );
        assert!(
            included_stdlib_operator.type_env.unsupported.is_empty(),
            "operator stdlib.include_functions should be supported as parser metadata"
        );

        let included_stdlib_overload = &file.sections[0].tests[27];
        assert_eq!(
            included_stdlib_overload
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .include_function_overloads
                .get("_+_"),
            Some(&vec!["add_int64".to_owned()])
        );
        assert!(
            included_stdlib_overload.type_env.unsupported.is_empty(),
            "overload-specific stdlib.include_functions should be supported as parser metadata"
        );

        let excluded_stdlib_overload = &file.sections[0].tests[28];
        assert_eq!(
            excluded_stdlib_overload
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .exclude_function_overloads
                .get("_+_"),
            Some(&vec!["add_string".to_owned()])
        );
        assert!(
            excluded_stdlib_overload.type_env.unsupported.is_empty(),
            "overload-specific stdlib.exclude_functions should be supported as parser metadata"
        );

        let disabled_stdlib = &file.sections[0].tests[29];
        assert!(
            disabled_stdlib.type_env.no_std_env,
            "stdlib.disabled should disable standard CEL declarations"
        );
        assert!(
            disabled_stdlib.type_env.unsupported.is_empty(),
            "stdlib.disabled should be supported as no_std_env metadata"
        );
        assert_eq!(
            disabled_stdlib.type_env.variables.get("x"),
            Some(&Type::Int)
        );

        let deprecated_disable_standard = &file.sections[0].tests[30];
        assert!(
            deprecated_disable_standard.type_env.no_std_env,
            "disable_standard_cel_declarations should map to no_std_env"
        );
        assert!(
            deprecated_disable_standard.type_env.unsupported.is_empty(),
            "disable_standard_cel_declarations should be supported as no_std_env metadata"
        );

        let narrowed_stdlib = &file.sections[0].tests[31];
        assert_eq!(
            narrowed_stdlib
                .type_env
                .stdlib
                .as_ref()
                .expect("stdlib metadata")
                .include_macros,
            vec!["exists".to_owned()]
        );
        assert!(
            narrowed_stdlib.type_env.unsupported.is_empty(),
            "stdlib.include_macros should no longer fail closed"
        );

        let narrowed_stdlib_functions = &file.sections[0].tests[32];
        assert!(
            narrowed_stdlib_functions.type_env.unsupported.is_empty(),
            "name-level stdlib.include_functions should no longer fail closed"
        );

        let expression_chain = &file.sections[0].tests[33];
        assert_eq!(expression_chain.bindings["a"], Value::Int(10));
        assert_eq!(expression_chain.bindings["b"], Value::Int(7));
        assert!(
            expression_chain.unsupported_bindings.is_empty(),
            "suite expression-valued inputs should resolve dependency chains deterministically"
        );

        let macro_tracking_feature = &file.sections[0].tests[34];
        assert_eq!(
            macro_tracking_feature.type_env.features,
            vec!["cel.feature.macro_call_tracking".to_owned()]
        );
        assert!(
            macro_tracking_feature.type_env.macro_call_tracking,
            "enabled cel.feature.macro_call_tracking should be supported metadata"
        );
        assert!(
            macro_tracking_feature.type_env.unsupported.is_empty(),
            "supported macro-call-tracking feature should not fail the case closed"
        );

        let deprecated_macro_tracking = &file.sections[0].tests[35];
        assert_eq!(
            deprecated_macro_tracking.type_env.features,
            vec!["cel.feature.macro_call_tracking".to_owned()]
        );
        assert!(
            deprecated_macro_tracking.type_env.macro_call_tracking,
            "deprecated enable_macro_call_tracking should map to supported feature metadata"
        );
        assert!(
            deprecated_macro_tracking.type_env.unsupported.is_empty(),
            "deprecated macro-call-tracking metadata should not fail the case closed"
        );

        let cross_type_feature = &file.sections[0].tests[36];
        assert_eq!(
            cross_type_feature.type_env.features,
            vec!["cel.feature.cross_type_numeric_comparisons".to_owned()]
        );
        assert!(
            cross_type_feature.type_env.unsupported.is_empty(),
            "enabled cross-type numeric comparison feature metadata should be supported"
        );

        let disabled_dynamic_cross_type = &file.sections[0].tests[37];
        assert!(
            disabled_dynamic_cross_type.type_env.unsupported.is_empty(),
            "disabled cross-type numeric feature metadata should still allow dynamic numeric comparisons"
        );
        assert!(
            disabled_dynamic_cross_type.type_env.features.is_empty(),
            "disabled cross-type numeric feature metadata should not be recorded as enabled"
        );

        let disabled_static_cross_type = &file.sections[0].tests[38];
        assert!(
            disabled_static_cross_type.type_env.unsupported.is_empty(),
            "disabled cross-type numeric feature metadata should allow checker-owned static diagnostics"
        );

        let validator_timestamp = &file.sections[0].tests[39];
        assert_eq!(
            validator_timestamp.type_env.validators[0].name,
            "cel.validator.timestamp"
        );
        assert!(
            validator_timestamp.type_env.unsupported.is_empty(),
            "known timestamp validator should be supported metadata"
        );

        let validator_duration = &file.sections[0].tests[40];
        assert_eq!(
            validator_duration.type_env.validators[0].name,
            "cel.validator.duration"
        );
        assert!(
            validator_duration.type_env.unsupported.is_empty(),
            "known duration validator should be supported metadata"
        );

        let validator_matches = &file.sections[0].tests[41];
        assert_eq!(
            validator_matches.type_env.validators[0].name,
            "cel.validator.matches"
        );
        assert!(
            validator_matches.type_env.unsupported.is_empty(),
            "known regex validator should be supported metadata"
        );

        let validator_homogeneous = &file.sections[0].tests[42];
        assert_eq!(
            validator_homogeneous.type_env.validators[0].name,
            "cel.validator.homogeneous_literals"
        );
        assert!(
            validator_homogeneous.type_env.unsupported.is_empty(),
            "known homogeneous-literals validator should be supported metadata"
        );

        let validator_nesting = &file.sections[0].tests[43];
        assert_eq!(
            validator_nesting.type_env.validators[0].name,
            "cel.validator.comprehension_nesting_limit"
        );
        assert_eq!(
            validator_nesting.type_env.validators[0].config.get("limit"),
            Some(&ValidatorConfigValue::Number(1))
        );
        assert!(
            validator_nesting.type_env.unsupported.is_empty(),
            "known comprehension nesting validator should preserve numeric config"
        );

        let unknown_feature = &file.sections[0].tests[44];
        assert_eq!(
            unknown_feature.type_env.unsupported,
            vec!["env.features:cel.feature.example_unknown".to_owned()]
        );

        let disabled_macro_tracking = &file.sections[0].tests[45];
        assert!(
            disabled_macro_tracking.type_env.unsupported.is_empty(),
            "disabled macro-call-tracking should be supported as explicit no-op metadata"
        );
        assert!(
            !disabled_macro_tracking.type_env.macro_call_tracking,
            "disabled macro-call-tracking should not enable macro-call metadata"
        );

        let descriptor_textproto_enum = &file.sections[0].tests[46];
        assert_eq!(descriptor_textproto_enum.bindings["status"], Value::Int(2));
        assert!(
            descriptor_textproto_enum.unsupported_bindings.is_empty(),
            "message_type_extension should decode textproto enum labels from Any context messages"
        );
        assert!(
            descriptor_textproto_enum
                .type_env
                .enum_constants
                .contains_key("example.Status.RUNNING"),
            "message_type_extension should retain enum constants for expression resolution"
        );

        let descriptor_textproto_repeated = &file.sections[0].tests[47];
        assert_eq!(
            descriptor_textproto_repeated.bindings["scores"],
            Value::List(vec![Value::Int(2), Value::Int(3)].into())
        );
        assert_eq!(
            descriptor_textproto_repeated.bindings["statuses"],
            Value::List(vec![Value::Int(2), Value::Int(3)].into())
        );
        assert!(
            descriptor_textproto_repeated
                .unsupported_bindings
                .is_empty(),
            "message_type_extension should decode adjacent textproto assignments as repeated fields"
        );

        let descriptor_textproto_map_enum = &file.sections[0].tests[48];
        assert_eq!(
            descriptor_textproto_map_enum.bindings["statuses"],
            Value::Map(MapValue::from_entries(vec![
                (Value::String("job".to_owned().into()), Value::Int(2)),
                (Value::String("other".to_owned().into()), Value::Int(3)),
            ]))
        );
        assert!(
            descriptor_textproto_map_enum
                .unsupported_bindings
                .is_empty(),
            "message_type_extension should decode enum labels inside textproto map entries"
        );

        let descriptor_binary_map_fixed = &file.sections[0].tests[49];
        assert_eq!(
            descriptor_binary_map_fixed.bindings["values"],
            Value::Map(MapValue::from_entries(vec![
                (Value::Uint(1), Value::Uint(7)),
                (Value::Uint(2), Value::Uint(9)),
            ]))
        );
        assert!(
            descriptor_binary_map_fixed
                .unsupported_bindings
                .is_empty(),
            "message_type_extension should decode fixed-width scalar values inside binary map entries"
        );

        // Regression: repeated google.protobuf.Timestamp fields via textproto context_message
        // previously returned unsupported_bindings because
        // descriptor_backed_repeated_element_from_braced_block did not handle Type::WellKnown.
        let textproto_repeated_timestamp = &file.sections[0].tests[50];
        assert_eq!(
            textproto_repeated_timestamp.bindings["timestamps"],
            Value::List(
                vec![
                    Value::Timestamp {
                        seconds: 1000,
                        nanos: 0,
                    },
                    Value::Timestamp {
                        seconds: 1_000_000,
                        nanos: 0,
                    },
                ]
                .into()
            )
        );
        assert!(
            textproto_repeated_timestamp.unsupported_bindings.is_empty(),
            "textproto context_message should decode repeated google.protobuf.Timestamp fields"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_preserves_unknown_bindings_and_expected_results() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-unknown-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("unknowns.textproto");
        std::fs::write(
            &path,
            r#"
name: "unknowns"
section {
  name: "propagation"
  test {
    name: "identifier"
    expr: "x"
    bindings: {
      key: "x"
      value: { unknown: { exprs: 2 exprs: 1 exprs: 2 } }
    }
    unknown: { exprs: 2 exprs: 1 exprs: 2 }
  }
}
"#,
        )
        .expect("unknown textproto written");

        let file = parse_simple_test_file(&root, &path).expect("unknown textproto parses");
        let test = &file.sections[0].tests[0];

        assert_eq!(test.unknown_bindings["x"], UnknownSet::new(vec![1, 2]));
        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Unknown(expr_ids)) if expr_ids == &[2, 1, 2]
        ));
        assert!(test.bindings.is_empty());
        assert!(test.unsupported_bindings.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_preserves_well_known_duration_object_bindings() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-duration-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("timestamps.textproto");
        std::fs::write(
            &path,
            r#"
name: "timestamps"
section {
  name: "duration_converters"
  test {
    name: "get_milliseconds"
    expr: "x.getMilliseconds()"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.Duration] {
              seconds: 123
              nanos: 321456789
            }
          }
        }
      }
    }
    value: { int64_value: 321 }
  }
}
"#,
        )
        .expect("duration textproto written");

        let file = parse_simple_test_file(&root, &path).expect("duration textproto parses");
        let test = &file.sections[0].tests[0];

        assert_eq!(
            test.bindings["x"],
            Value::Duration {
                seconds: 123,
                nanos: 321_456_789,
            }
        );
        assert!(test.unsupported_bindings.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_conformance_message_object_bindings() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-message-binding-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("block_ext.textproto");
        std::fs::write(
            &path,
            r#"
name: "block_ext"
section {
  name: "basic"
  test {
    name: "select_nested_message_map_index"
    expr: "cel.block([msg.oneof_type, cel.index(0).payload, cel.index(1).map_int32_int64, cel.index(2)[1]], cel.index(3))"
    bindings {
      key: "msg"
      value {
        value {
          object_value {
            [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
              single_int64: 3
              single_int32: 5
              oneof_type {
                payload {
                  single_int32: 8
                  single_int64: 10
                  map_int32_int64 {
                    key: 0
                    value: 1
                  }
                  map_int32_int64 {
                    key: 1
                    value: 5
                  }
                  map_string_string {
                    key: "key"
                    value: "A"
                  }
                }
              }
            }
          }
        }
      }
    }
    value { int64_value: 5 }
  }
}
"#,
        )
        .expect("message binding textproto written");

        let file = parse_simple_test_file(&root, &path).expect("message binding textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(test.unsupported_bindings.is_empty());
        assert!(matches!(
            &test.bindings["msg"],
            Value::Object { type_name, fields }
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        &fields[..],
                        [
                            (single_int64, Value::Int(3)),
                            (single_int32, Value::Int(5)),
                            (oneof_type, Value::Object {
                                type_name: nested_type,
                                fields: nested_fields,
                            }),
                        ] if single_int64 == "single_int64"
                            && single_int32 == "single_int32"
                            && oneof_type == "oneof_type"
                            && nested_type == "cel.expr.conformance.proto3.NestedTestAllTypes"
                            && matches!(
                                &nested_fields[..],
                                [(payload, Value::Object {
                                    type_name: payload_type,
                                    fields: payload_fields,
                                })] if payload == "payload"
                                    && payload_type == "cel.expr.conformance.proto3.TestAllTypes"
                                    && matches!(
                                        &payload_fields[..],
                                        [
                                            (payload_i32, Value::Int(8)),
                                            (payload_i64, Value::Int(10)),
                                            (map_ints, Value::Map(int_entries)),
                                            (map_strings, Value::Map(string_entries)),
                                        ] if payload_i32 == "single_int32"
                                            && payload_i64 == "single_int64"
                                            && map_ints == "map_int32_int64"
                                            && int_entries.entries() == [
                                                (Value::Int(0), Value::Int(1)),
                                                (Value::Int(1), Value::Int(5)),
                                            ]
                                            && map_strings == "map_string_string"
                                            && string_entries.entries() == [(
                                                Value::String("key".to_owned().into()),
                                                Value::String("A".to_owned().into()),
                                            )]
                                    )
                            )
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_proto2_extension_bindings() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-proto2-extension-binding-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("proto2_ext.textproto");
        std::fs::write(
            &path,
            r#"
name: "proto2_ext"
section {
  name: "get_ext"
  test {
    name: "extension_binding_shapes"
    expr: "proto.getExt(msg, cel.expr.conformance.proto2.repeated_test_all_types)"
    bindings {
      key: "msg"
      value {
        value {
          object_value {
            [type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes] {
              [cel.expr.conformance.proto2.int32_ext]: 42
              [cel.expr.conformance.proto2.nested_enum_ext]: BAR
              [cel.expr.conformance.proto2.nested_ext]: {}
              [cel.expr.conformance.proto2.repeated_test_all_types]: [ { single_int64: 1 }, { single_bool: true } ]
              [cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext]: 99
              [cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types]: [ { single_int64: 2 }, { single_bool: false } ]
            }
          }
        }
      }
    }
    value { bool_value: true }
  }
}
"#,
        )
        .expect("extension binding textproto written");

        let file =
            parse_simple_test_file(&root, &path).expect("extension binding textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(test.unsupported_bindings.is_empty());
        let fields = match &test.bindings["msg"] {
            Value::Object { type_name, fields }
                if type_name == "cel.expr.conformance.proto2.TestAllTypes" =>
            {
                fields
            }
            value => panic!("expected proto2 TestAllTypes object binding, got {value:?}"),
        };
        let field = |name: &str| {
            fields
                .iter()
                .find_map(|(field, value)| (field == name).then_some(value))
        };

        assert_eq!(
            field("cel.expr.conformance.proto2.int32_ext"),
            Some(&Value::Int(42))
        );
        assert_eq!(
            field("cel.expr.conformance.proto2.nested_enum_ext"),
            Some(&Value::Int(1))
        );
        assert_eq!(
            field("cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext"),
            Some(&Value::Int(99))
        );
        assert_eq!(
            field("cel.expr.conformance.proto2.nested_ext"),
            Some(&Value::Object {
                type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                fields: Vec::new().into(),
            })
        );
        assert_eq!(
            field("cel.expr.conformance.proto2.repeated_test_all_types"),
            Some(&Value::List(
                vec![
                    Value::Object {
                        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                        fields: vec![("single_int64".to_owned(), Value::Int(1))].into(),
                    },
                    Value::Object {
                        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                        fields: vec![("single_bool".to_owned(), Value::Bool(true))].into(),
                    },
                ]
                .into()
            ))
        );
        assert_eq!(
            field(
                "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types"
            ),
            Some(&Value::List(vec![
                Value::Object {
                    type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                    fields: vec![("single_int64".to_owned(), Value::Int(2))].into(),
                },
                Value::Object {
                    type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                    fields: vec![("single_bool".to_owned(), Value::Bool(false))].into(),
                },
            ].into()))
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_unboxes_well_known_wrapper_object_bindings() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-wrapper-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("dynamic.textproto");
        std::fs::write(
            &path,
            r#"
name: "dynamic"
section {
  name: "wrappers"
  test {
    name: "bindings"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.Int32Value] {
              value: 2000000
            }
          }
        }
      }
    }
    value: { int64_value: 2000000 }
  }
  test {
    name: "bytes_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.BytesValue] {
              value: "bar"
            }
          }
        }
      }
    }
    value: { bytes_value: "bar" }
  }
  test {
    name: "uint_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.UInt64Value] {
              value: 2000000
            }
          }
        }
      }
    }
    value: { uint64_value: 2000000 }
  }
  test {
    name: "empty_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.StringValue] {
            }
          }
        }
      }
    }
    value: { string_value: "" }
  }
}
"#,
        )
        .expect("wrapper textproto written");

        let file = parse_simple_test_file(&root, &path).expect("wrapper textproto parses");
        let tests = &file.sections[0].tests;

        assert_eq!(tests[0].bindings["x"], Value::Int(2_000_000));
        assert_eq!(tests[1].bindings["x"], Value::Bytes(b"bar".to_vec().into()));
        assert_eq!(tests[2].bindings["x"], Value::Uint(2_000_000));
        assert_eq!(tests[3].bindings["x"], Value::String(String::new().into()));
        assert!(tests
            .iter()
            .all(|test| test.unsupported_bindings.is_empty()));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_preserves_descriptor_free_object_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-object-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("parse.textproto");
        std::fs::write(
            &path,
            r#"
name: "parse"
section {
  name: "struct_field_names"
  test {
    name: "as"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{ as: true }"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          as: true
          string_value: "field-name"
          int64_value: -2
          uint64_value: 3u
          double_value: 4.5
          null_value: null
        }
      }
    }
  }
}
"#,
        )
        .expect("object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("object textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (field, ConformanceValue::Bool(true)),
                            (string_field, ConformanceValue::String(string_value)),
                            (int_field, ConformanceValue::Int(-2)),
                            (uint_field, ConformanceValue::Uint(3)),
                            (double_field, ConformanceValue::Double(double_value)),
                            (null_field, ConformanceValue::Null),
                        ]
                            if field == "as"
                                && string_field == "string_value"
                                && string_value == "field-name"
                                && int_field == "int64_value"
                                && uint_field == "uint64_value"
                                && double_field == "double_value"
                                && *double_value == 4.5
                                && null_field == "null_value"
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_conformance_scalar_field_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-scalar-object-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("proto3.textproto");
        std::fs::write(
            &path,
            r#"
name: "proto3"
section {
  name: "literal_singular"
  test {
    name: "unsigned_and_bytes"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_uint32: 1u, single_uint64: 9999u, single_fixed32: 43u, single_fixed64: 1880u, single_float: 3.1416, single_bytes: b'\\377'}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_uint32: 1
          single_uint64: 9999
          single_fixed32: 43
          single_fixed64: 1880
          single_float: 3.1416
          single_bytes: "\377"
        }
      }
    }
  }
}
"#,
        )
        .expect("object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("object textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (uint32_field, ConformanceValue::Uint(1)),
                            (uint64_field, ConformanceValue::Uint(9999)),
                            (fixed32_field, ConformanceValue::Uint(43)),
                            (fixed64_field, ConformanceValue::Uint(1880)),
                            (float_field, ConformanceValue::Double(float_value)),
                            (bytes_field, ConformanceValue::Bytes(bytes_value)),
                        ]
                            if uint32_field == "single_uint32"
                                && uint64_field == "single_uint64"
                                && fixed32_field == "single_fixed32"
                                && fixed64_field == "single_fixed64"
                                && float_field == "single_float"
                                && *float_value == f64::from(f32::from_bits(0x4049_0ff9))
                                && bytes_field == "single_bytes"
                                && bytes_value == &[0xff]
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_well_known_field_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-wkt-object-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("proto3.textproto");
        std::fs::write(
            &path,
            r#"
name: "proto3"
section {
  name: "literal_wellknown"
  test {
    name: "any"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_any: TestAllTypes{single_int32: 1}}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_any {
            [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
              single_int32: 1
            }
          }
        }
      }
    }
  }
  test {
    name: "duration"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_duration: duration('123s')}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_duration {
            seconds: 123
          }
        }
      }
    }
  }
  test {
    name: "timestamp"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_timestamp: timestamp('2009-02-13T23:31:30Z')}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_timestamp {
            seconds: 1234567890
          }
        }
      }
    }
  }
  test {
    name: "struct"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_struct: {'one': 1, 'two': 2}}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_struct {
            fields {
              key: "one"
              value { number_value: 1.0 }
            }
            fields {
              key: "two"
              value { number_value: 2.0 }
            }
          }
        }
      }
    }
  }
  test {
    name: "bytes_wrapper"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_bytes_wrapper: b'\\301\\103'}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_bytes_wrapper {
            value: "\301\103"
          }
        }
      }
    }
  }
}
"#,
        )
        .expect("object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("object textproto parses");
        let tests = &file.sections[0].tests;

        assert!(matches!(
            &tests[0].expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [(single_any, ConformanceValue::Object {
                            type_name: any_type,
                            fields: any_fields,
                        })]
                            if single_any == "single_any"
                                && any_type == "google.protobuf.Any"
                                && matches!(
                                    any_fields.as_slice(),
                                    [
                                        (type_url_field, ConformanceValue::String(type_url)),
                                        (value_field, ConformanceValue::Bytes(value)),
                                    ]
                                        if type_url_field == "type_url"
                                            && type_url
                                                == "type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes"
                                            && value_field == "value"
                                            && value == &[0x08, 0x01]
                                )
                    )
        ));
        assert!(matches!(
            &tests[1].expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { fields, .. }))
                if matches!(
                    fields.as_slice(),
                    [(single_duration, ConformanceValue::Duration { seconds: 123, nanos: 0 })]
                        if single_duration == "single_duration"
                )
        ));
        assert!(matches!(
            &tests[2].expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { fields, .. }))
                if matches!(
                    fields.as_slice(),
                    [(single_timestamp, ConformanceValue::Timestamp { seconds: 1234567890, nanos: 0 })]
                        if single_timestamp == "single_timestamp"
                )
        ));
        assert!(matches!(
            &tests[3].expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { fields, .. }))
                if matches!(
                    fields.as_slice(),
                    [(single_struct, ConformanceValue::Map(entries))]
                        if single_struct == "single_struct"
                            && matches!(
                                entries.as_slice(),
                                [
                                    (ConformanceValue::String(one), ConformanceValue::Double(one_value)),
                                    (ConformanceValue::String(two), ConformanceValue::Double(two_value)),
                                ]
                                    if one == "one"
                                        && *one_value == 1.0
                                        && two == "two"
                                        && *two_value == 2.0
                            )
                )
        ));
        assert!(matches!(
            &tests[4].expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { fields, .. }))
                if matches!(
                    fields.as_slice(),
                    [(bytes_field, ConformanceValue::Bytes(value))]
                        if bytes_field == "single_bytes_wrapper"
                            && value == &[0xc1, 0x43]
                )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_legacy_enum_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-enum-object-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("enums.textproto");
        std::fs::write(
            &path,
            r#"
name: "enums"
section {
  name: "legacy_proto2"
  test {
    name: "assign_enum_labels"
    container: "cel.expr.conformance.proto2"
    expr: "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAZ}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes] {
          standalone_enum: BAZ
          repeated_nested_enum: FOO
          repeated_nested_enum: BAR
        }
      }
    }
  }
}
"#,
        )
        .expect("enum object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("enum textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto2.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (standalone, ConformanceValue::Int(2)),
                            (repeated, ConformanceValue::List(values)),
                        ]
                            if standalone == "standalone_enum"
                                && repeated == "repeated_nested_enum"
                                && matches!(
                                    values.as_slice(),
                                    [ConformanceValue::Int(0), ConformanceValue::Int(1)]
                                )
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_strong_enum_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-strong-enum-object-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("enums.textproto");
        std::fs::write(
            &path,
            r#"
name: "enums"
section {
  name: "strong_proto3"
  test {
    name: "literal_global"
    container: "cel.expr.conformance.proto3"
    expr: "GlobalEnum.GAZ"
    value {
      enum_value {
        type: "cel.expr.conformance.proto3.GlobalEnum"
        value: 2
      }
    }
  }
  test {
    name: "assign_enum_labels"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAZ}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          standalone_enum: BAZ
          repeated_nested_enum: FOO
          repeated_nested_enum: BAR
        }
      }
    }
  }
}
"#,
        )
        .expect("strong enum object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("enum textproto parses");
        let literal = &file.sections[0].tests[0];
        let object = &file.sections[0].tests[1];

        assert!(matches!(
            &literal.expected,
            Some(ExpectedResult::Value(ConformanceValue::Enum { type_name, value }))
                if type_name == "cel.expr.conformance.proto3.GlobalEnum" && *value == 2
        ));
        assert!(matches!(
            &object.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (standalone, ConformanceValue::Enum {
                                type_name: standalone_type,
                                value: standalone_value,
                            }),
                            (repeated, ConformanceValue::List(values)),
                        ]
                            if standalone == "standalone_enum"
                                && standalone_type == "cel.expr.conformance.proto3.TestAllTypes.NestedEnum"
                                && *standalone_value == 2
                                && repeated == "repeated_nested_enum"
                                && matches!(
                                    values.as_slice(),
                                    [
                                        ConformanceValue::Enum { type_name: first_type, value: 0 },
                                        ConformanceValue::Enum { type_name: second_type, value: 1 },
                                    ] if first_type == "cel.expr.conformance.proto3.TestAllTypes.NestedEnum"
                                        && second_type == "cel.expr.conformance.proto3.TestAllTypes.NestedEnum"
                                )
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_unboxes_descriptor_free_wrapper_field_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-wrapper-field-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("dynamic.textproto");
        std::fs::write(
            &path,
            r#"
name: "dynamic"
section {
  name: "wrapper_fields"
  test {
    name: "assignment"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_int32_wrapper: 432}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_int32_wrapper { value: 432 }
          single_uint32_wrapper { value: 4294967295 }
          single_float_wrapper { value: 1e-40 }
          single_double_wrapper { value: -inf }
          single_bool_wrapper { }
          single_string_wrapper { }
          single_bytes_wrapper { }
        }
      }
    }
  }
  test {
    name: "negative_zero"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_float_wrapper: -9.9e-100}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_float_wrapper { value: -0 }
        }
      }
    }
  }
}
"#,
        )
        .expect("object textproto written");

        let file = parse_simple_test_file(&root, &path).expect("object textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (int_field, ConformanceValue::Int(432)),
                            (uint_field, ConformanceValue::Uint(4_294_967_295)),
                            (float_field, ConformanceValue::Double(float_value)),
                            (double_field, ConformanceValue::Double(double_value)),
                            (bool_field, ConformanceValue::Bool(false)),
                            (string_field, ConformanceValue::String(string_value)),
                            (bytes_field, ConformanceValue::Bytes(bytes_value)),
                        ]
                            if int_field == "single_int32_wrapper"
                                && uint_field == "single_uint32_wrapper"
                                && float_field == "single_float_wrapper"
                                && *float_value == f64::from(1e-40f32)
                                && double_field == "single_double_wrapper"
                                && *double_value == f64::NEG_INFINITY
                                && bool_field == "single_bool_wrapper"
                                && string_field == "single_string_wrapper"
                                && string_value.is_empty()
                                && bytes_field == "single_bytes_wrapper"
                                && bytes_value.is_empty()
                    )
        ));

        let negative_zero = &file.sections[0].tests[1];
        assert!(matches!(
            &negative_zero.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { fields, .. }))
                if matches!(
                    fields.as_slice(),
                    [(field, ConformanceValue::Double(value))]
                        if field == "single_float_wrapper"
                            && value.to_bits() == (-0.0f64).to_bits()
                )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_well_known_json_object_bindings() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-wkt-binding-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("dynamic.textproto");
        std::fs::write(
            &path,
            r#"
name: "dynamic"
section {
  name: "well_known_json_bindings"
  test {
    name: "value_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.Value] {
              list_value {
                values { number_value: 1.0 }
                values { bool_value: true }
                values { string_value: "hi" }
              }
            }
          }
        }
      }
    }
    value { list_value { values { double_value: 1.0 } } }
  }
  test {
    name: "struct_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.Struct] {
              fields {
                key: "first"
                value { string_value: "Abraham" }
              }
              fields {
                key: "last"
                value { string_value: "Lincoln" }
              }
            }
          }
        }
      }
    }
    value { map_value { } }
  }
  test {
    name: "list_binding"
    expr: "x"
    bindings {
      key: "x"
      value {
        value {
          object_value {
            [type.googleapis.com/google.protobuf.ListValue] {
              values { string_value: "bar" }
              values { list_value {
                  values { string_value: "a" }
                  values { string_value: "b" }
                } }
            }
          }
        }
      }
    }
    value { list_value { } }
  }
}
"#,
        )
        .expect("wkt textproto written");

        let file = parse_simple_test_file(&root, &path).expect("wkt textproto parses");
        let tests = &file.sections[0].tests;

        assert_eq!(
            tests[0].bindings["x"],
            Value::List(
                vec![
                    Value::Double(1.0),
                    Value::Bool(true),
                    Value::String("hi".to_owned().into()),
                ]
                .into()
            )
        );
        assert_eq!(
            tests[1].bindings["x"],
            Value::Map(MapValue::from_entries(vec![
                (
                    Value::String("first".to_owned().into()),
                    Value::String("Abraham".to_owned().into()),
                ),
                (
                    Value::String("last".to_owned().into()),
                    Value::String("Lincoln".to_owned().into()),
                ),
            ]))
        );
        assert_eq!(
            tests[2].bindings["x"],
            Value::List(
                vec![
                    Value::String("bar".to_owned().into()),
                    Value::List(
                        vec![
                            Value::String("a".to_owned().into()),
                            Value::String("b".to_owned().into()),
                        ]
                        .into()
                    ),
                ]
                .into()
            )
        );
        assert!(tests
            .iter()
            .all(|test| test.unsupported_bindings.is_empty()));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_descriptor_free_well_known_json_field_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-wkt-field-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("dynamic.textproto");
        std::fs::write(
            &path,
            r#"
name: "dynamic"
section {
  name: "well_known_json_fields"
  test {
    name: "assignment"
    container: "cel.expr.conformance.proto3"
    expr: "TestAllTypes{single_value: ['x', 2.0]}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto3.TestAllTypes] {
          single_value {
            list_value {
              values { string_value: "x" }
              values { number_value: 2.0 }
            }
          }
          single_struct {
            fields {
              key: "one"
              value { number_value: 1.0 }
            }
          }
          list_value {
            values { bool_value: true }
          }
        }
      }
    }
  }
}
"#,
        )
        .expect("wkt field textproto written");

        let file = parse_simple_test_file(&root, &path).expect("wkt field textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto3.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (single_value, ConformanceValue::List(single_value_items)),
                            (single_struct, ConformanceValue::Map(single_struct_entries)),
                            (list_value, ConformanceValue::List(list_value_items)),
                        ]
                            if single_value == "single_value"
                                && matches!(
                                    single_value_items.as_slice(),
                                    [
                                        ConformanceValue::String(item),
                                        ConformanceValue::Double(value),
                                    ] if item == "x" && *value == 2.0
                                )
                                && single_struct == "single_struct"
                                && matches!(
                                    single_struct_entries.as_slice(),
                                    [(
                                        ConformanceValue::String(key),
                                        ConformanceValue::Double(value),
                                    )] if key == "one" && *value == 1.0
                                )
                                && list_value == "list_value"
                                && matches!(
                                    list_value_items.as_slice(),
                                    [ConformanceValue::Bool(true)]
                                )
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parser_decodes_remaining_dynamic_well_known_field_expected_values() {
        let root = std::env::temp_dir().join(format!(
            "rust-cel-dynamic-tail-corpus-test-{}",
            std::process::id()
        ));
        let testdata = root.join(SIMPLE_TESTDATA_DIR);
        std::fs::create_dir_all(&testdata).expect("testdata directory created");
        let path = testdata.join("dynamic.textproto");
        std::fs::write(
            &path,
            r#"
name: "dynamic"
section {
  name: "remaining_dynamic_fields"
  test {
    name: "assignment"
    container: "cel.expr.conformance.proto2"
    expr: "TestAllTypes{list_value: [1.0, 'one']}"
    value {
      object_value {
        [type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes] {
          list_value {
            values: { number_value: 1.0 }
            values: { string_value: "one" }
          }
          single_value { list_value: { } }
          single_struct { }
          single_any {
            type_url: "type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes"
            value: "\x08\x96\x01"
          }
        }
      }
    }
  }
}
"#,
        )
        .expect("dynamic tail textproto written");

        let file = parse_simple_test_file(&root, &path).expect("dynamic tail textproto parses");
        let test = &file.sections[0].tests[0];

        assert!(matches!(
            &test.expected,
            Some(ExpectedResult::Value(ConformanceValue::Object { type_name, fields }))
                if type_name == "cel.expr.conformance.proto2.TestAllTypes"
                    && matches!(
                        fields.as_slice(),
                        [
                            (list_value, ConformanceValue::List(list_items)),
                            (single_value, ConformanceValue::List(single_value_items)),
                            (single_struct, ConformanceValue::Map(single_struct_entries)),
                            (single_any, ConformanceValue::Object {
                                type_name: any_type,
                                fields: any_fields,
                            }),
                        ]
                            if list_value == "list_value"
                                && matches!(
                                    list_items.as_slice(),
                                    [
                                        ConformanceValue::Double(number),
                                        ConformanceValue::String(string),
                                    ] if *number == 1.0 && string == "one"
                                )
                                && single_value == "single_value"
                                && single_value_items.is_empty()
                                && single_struct == "single_struct"
                                && single_struct_entries.is_empty()
                                && single_any == "single_any"
                                && any_type == "google.protobuf.Any"
                                && matches!(
                                    any_fields.as_slice(),
                                    [
                                        (type_url, ConformanceValue::String(url)),
                                        (value, ConformanceValue::Bytes(bytes)),
                                    ] if type_url == "type_url"
                                        && url == "type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes"
                                        && value == "value"
                                        && bytes == &vec![0x08, 0x96, 0x01]
                                )
                    )
        ));

        let _ = std::fs::remove_dir_all(root);
    }
}
