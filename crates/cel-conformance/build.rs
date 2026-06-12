use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Proto inputs whose generated module name matches their file stem.  These all
/// reference each other (and themselves) via flat `super::<stem>` paths, so they
/// are generated together into the shared `cel_proto` output directory.
const PROTOS: &[&str] = &[
    "cel/expr/syntax.proto",
    "cel/expr/checked.proto",
    "cel/expr/eval.proto",
    "cel/expr/value.proto",
    "cel/expr/conformance/conformance_service.proto",
    "cel/expr/conformance/env_config.proto",
    "cel/expr/conformance/test/simple.proto",
    "cel/expr/conformance/test/suite.proto",
];

/// A bundle of conformance protos that reference each other as flat siblings,
/// generated into its own nested submodule so the shared `test_all_types` file
/// stem (used by both proto2 and proto3) does not collide and so the generated
/// `super::<stem>` cross-file references resolve within the bundle.
struct ProtoBundle {
    /// Nested module name exposed under `pb` (e.g. `proto2_types`).
    module: &'static str,
    /// Proto inputs generated together into the bundle's submodule.
    protos: &'static [&'static str],
}

const PROTO_BUNDLES: &[ProtoBundle] = &[
    ProtoBundle {
        module: "proto2_types",
        protos: &[
            "cel/expr/conformance/proto2/test_all_types.proto",
            "cel/expr/conformance/proto2/test_all_types_extensions.proto",
        ],
    },
    ProtoBundle {
        module: "proto3_types",
        protos: &["cel/expr/conformance/proto3/test_all_types.proto"],
    },
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under crates/");
    let proto_root = workspace_root.join("third_party/cel-spec/proto");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap()).join("cel_proto");
    fs::create_dir_all(&out_dir).expect("create protobuf output directory");

    let protoc_path = protoc_bin_vendored::protoc_bin_path().unwrap();
    let include_path = protoc_bin_vendored::include_path().unwrap();

    for proto in PROTOS {
        println!(
            "cargo:rerun-if-changed={}",
            proto_root.join(proto).display()
        );
    }
    for bundle in PROTO_BUNDLES {
        for proto in bundle.protos {
            println!(
                "cargo:rerun-if-changed={}",
                proto_root.join(proto).display()
            );
        }
    }

    protobuf_codegen::Codegen::new()
        .protoc()
        .protoc_path(&protoc_path)
        .includes([proto_root.as_path(), include_path.as_path()])
        .inputs(PROTOS.iter().map(|proto| proto_root.join(proto)))
        .out_dir(&out_dir)
        .run_from_script();

    let mut modules = String::new();
    for proto in PROTOS {
        let stem = proto_stem(proto);
        modules.push_str(&format!("#[path = \"{stem}.rs\"]\npub mod {stem};\n"));
    }

    // Each conformance bundle is generated into its own subdirectory so its
    // files form a self-contained nested module: the generated `super::<stem>`
    // cross-file references resolve within the bundle, and the shared
    // `test_all_types` stem across proto2/proto3 never collides.
    for bundle in PROTO_BUNDLES {
        let bundle_dir = out_dir.join(bundle.module);
        fs::create_dir_all(&bundle_dir).expect("create proto bundle directory");
        protobuf_codegen::Codegen::new()
            .protoc()
            .protoc_path(&protoc_path)
            .includes([proto_root.as_path(), include_path.as_path()])
            .inputs(bundle.protos.iter().map(|proto| proto_root.join(proto)))
            .out_dir(&bundle_dir)
            .run_from_script();

        let mut bundle_mod = String::new();
        for proto in bundle.protos {
            let stem = proto_stem(proto);
            bundle_mod.push_str(&format!("#[path = \"{stem}.rs\"]\npub mod {stem};\n"));
        }
        fs::write(bundle_dir.join("mod.rs"), bundle_mod).expect("write proto bundle module list");
        modules.push_str(&format!(
            "#[path = \"{module}/mod.rs\"]\npub mod {module};\n",
            module = bundle.module
        ));
    }

    fs::write(out_dir.join("mod.rs"), modules).expect("write generated protobuf module list");
}

fn proto_stem(proto: &str) -> String {
    Path::new(proto)
        .file_stem()
        .and_then(|name| name.to_str())
        .expect("proto has a UTF-8 stem")
        .replace('-', "_")
}
