//! Assembly of the conformance `TestAllTypes` descriptor set and provider.
//!
//! The conformance harness drives the `cel` evaluator and checker through a
//! [`FileDescriptorSetProvider`] built from the generated proto2/proto3
//! `TestAllTypes` descriptors (and their transitive `google.protobuf` well-known
//! dependencies).  Suite cases that attach their own runtime descriptors merge
//! those files into the same set so the provider answers every descriptor query
//! through one reflection-backed path.

use std::collections::BTreeSet;

use cel::proto::FileDescriptorSetProvider;
use protobuf::descriptor::{FileDescriptorProto, FileDescriptorSet};
use protobuf::reflect::FileDescriptor;

use crate::pb;

/// Collects `file` and all of its transitive dependencies into `protos`,
/// de-duplicating by file name so each `FileDescriptorProto` appears once and
/// dependencies precede dependents (the order `FileDescriptor::new_dynamic_fds`
/// expects).
fn collect_transitive(
    file: &FileDescriptor,
    seen: &mut BTreeSet<String>,
    protos: &mut Vec<FileDescriptorProto>,
) {
    let name = file.proto().name().to_owned();
    if !seen.insert(name) {
        return;
    }
    for dep in file.deps() {
        collect_transitive(dep, seen, protos);
    }
    protos.push(file.proto().clone());
}

/// Returns the `FileDescriptorProto`s for the proto2 and proto3 `TestAllTypes`
/// files (including the proto2 extensions) plus their transitive
/// well-known-type dependencies, ordered so that every file precedes its
/// dependents.
pub fn test_all_types_file_protos() -> Vec<FileDescriptorProto> {
    let mut seen = BTreeSet::new();
    let mut protos = Vec::new();
    // The extensions file transitively pulls in proto2 test_all_types, so
    // collecting it first registers both. proto3 test_all_types follows.
    collect_transitive(
        pb::proto2_types::test_all_types_extensions::file_descriptor(),
        &mut seen,
        &mut protos,
    );
    collect_transitive(
        pb::proto3_types::test_all_types::file_descriptor(),
        &mut seen,
        &mut protos,
    );
    protos
}

/// Builds a [`FileDescriptorSet`] from `extra` runtime descriptor files merged
/// on top of the base `TestAllTypes` files.
///
/// Files in `extra` whose name already appears in the base set are skipped, so
/// suite descriptors can safely re-declare well-known dependencies.
pub fn descriptor_set_with(extra: &[FileDescriptorProto]) -> FileDescriptorSet {
    let mut protos = test_all_types_file_protos();
    let mut seen: BTreeSet<String> = protos.iter().map(|p| p.name().to_owned()).collect();
    for proto in extra {
        if seen.insert(proto.name().to_owned()) {
            protos.push(proto.clone());
        }
    }
    let mut set = FileDescriptorSet::new();
    set.file = protos;
    set
}

/// Builds the base `TestAllTypes` descriptor provider with no extra runtime
/// descriptors.
///
/// # Panics
///
/// Panics if the base descriptor set fails to link, which would indicate a build
/// configuration error (a missing generated dependency) rather than a runtime
/// condition.
pub fn test_all_types_provider() -> FileDescriptorSetProvider {
    provider_with(&[])
}

/// Builds a `TestAllTypes` descriptor provider with `extra` runtime descriptor
/// files merged in.
///
/// # Panics
///
/// Panics if the assembled descriptor set fails to link.
pub fn provider_with(extra: &[FileDescriptorProto]) -> FileDescriptorSetProvider {
    let set = descriptor_set_with(extra);
    FileDescriptorSetProvider::new(&set)
        .expect("conformance TestAllTypes descriptor set should link")
}
