use std::path::{Path, PathBuf};

const SCHEMA: &str = "messages.proto";

fn main() {
    println!("cargo::rerun-if-changed={SCHEMA}");
    let descriptors = out_dir().join("messages.bin");
    std::fs::write(&descriptors, compile_descriptors()).expect("writing the descriptor set");
    generate_bindings(&descriptors);
}

fn out_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"))
}

fn compile_descriptors() -> Vec<u8> {
    protox::Compiler::new(["."])
        .and_then(|mut compiler| {
            compiler.include_imports(true).open_file(SCHEMA)?;
            Ok(compiler.encode_file_descriptor_set())
        })
        .expect("compiling the protocol schema")
}

fn generate_bindings(descriptors: &Path) {
    buffa_build::Config::new()
        .descriptor_set(descriptors)
        .files(&[SCHEMA])
        .unbox_oneof()
        .preserve_unknown_fields(false)
        .compile()
        .expect("generating the protocol bindings");
}
