//! Generates the API's Rust types from `proto/descriptor.binpb`, the
//! descriptor set `buf build` makes from the `.proto` files. Building from the
//! committed descriptor needs neither `protoc` nor `buf`, so the crate builds
//! the same way everywhere, and CI checks that the descriptor matches the
//! `.proto` files.

use std::{env, error::Error, fs, path::PathBuf};

const DESCRIPTOR: &str = "proto/descriptor.binpb";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={DESCRIPTOR}");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    prost_build::Config::new()
        .file_descriptor_set_path(DESCRIPTOR)
        .skip_protoc_run()
        .out_dir(&out_dir)
        .compile_protos(&[] as &[&str], &[] as &[&str])?;

    pbjson_build::Builder::new()
        .register_descriptors(&fs::read(DESCRIPTOR)?)?
        .out_dir(&out_dir)
        .build(&[".madgrades"])?;

    Ok(())
}
