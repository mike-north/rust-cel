use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under crates/");
    let proto_root = workspace_root.join("third_party/cel-spec/proto");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap()).join("cel_proto");
    fs::create_dir_all(&out_dir).expect("create protobuf output directory");

    for proto in PROTOS {
        println!(
            "cargo:rerun-if-changed={}",
            proto_root.join(proto).display()
        );
    }

    protobuf_codegen::Codegen::new()
        .protoc()
        .protoc_path(&protoc_bin_vendored::protoc_bin_path().unwrap())
        .includes([
            proto_root.as_path(),
            protoc_bin_vendored::include_path().unwrap().as_path(),
        ])
        .inputs(PROTOS.iter().map(|proto| proto_root.join(proto)))
        .out_dir(&out_dir)
        .run_from_script();

    let mut modules = String::new();
    for proto in PROTOS {
        let stem = Path::new(proto)
            .file_stem()
            .and_then(|name| name.to_str())
            .expect("proto has a UTF-8 stem")
            .replace('-', "_");
        modules.push_str(&format!("#[path = \"{stem}.rs\"]\npub mod {stem};\n"));
    }
    fs::write(out_dir.join("mod.rs"), modules).expect("write generated protobuf module list");
}
