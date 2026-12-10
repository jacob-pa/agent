use std::path::{Path, PathBuf};

const PROTO_DIR: &str = "proto";
const PROTO_FILE: &str = "protocol.proto";

fn main() {
    println!("cargo::rerun-if-changed={PROTO_DIR}/{PROTO_FILE}");
    let descriptors = out_dir().join("protocol.bin");
    std::fs::write(&descriptors, compile_descriptors()).expect("writing the descriptor set");
    generate_bindings(&descriptors);
}

fn out_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"))
}

fn compile_descriptors() -> Vec<u8> {
    protox::Compiler::new([PROTO_DIR])
        .and_then(|mut compiler| {
            compiler.include_imports(true).open_file(PROTO_FILE)?;
            Ok(compiler.encode_file_descriptor_set())
        })
        .expect("compiling the protocol schema")
}

fn generate_bindings(descriptors: &Path) {
    buffa_build::Config::new()
        .descriptor_set(descriptors)
        .files(&[PROTO_FILE])
        .unbox_oneof()
        .preserve_unknown_fields(false)
        .compile()
        .expect("generating the protocol bindings");
}
