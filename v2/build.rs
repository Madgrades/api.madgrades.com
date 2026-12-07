//! Generates the API's Rust types from `proto/descriptor.binpb`, the
//! descriptor set `buf build` makes from the `.proto` files and their imports.
//! Building from the committed descriptor needs neither `protoc` nor `buf`, so
//! the crate builds the same way everywhere, and CI checks that the descriptor
//! matches the `.proto` files.

use std::{env, error::Error, fs, path::PathBuf};

use prost::Message;
use prost_types::FileDescriptorSet;

const DESCRIPTOR: &str = "proto/descriptor.binpb";

/// The packages to generate types for: the API's own, and the `google.type`
/// messages its fields use. The rest of the imports, such as `google.api`'s
/// annotations, only matter to the docs, which read them from the descriptor.
const PACKAGES: [&str; 2] = ["madgrades.", "google.type"];

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={DESCRIPTOR}");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let descriptor = fs::read(DESCRIPTOR)?;

    let mut files = FileDescriptorSet::decode(descriptor.as_slice())?;
    files.file.retain(|file| {
        let package = file.package();
        PACKAGES.iter().any(|prefix| package.starts_with(prefix))
    });
    prost_build::Config::new()
        .out_dir(&out_dir)
        .compile_fds(files)?;

    pbjson_build::Builder::new()
        .register_descriptors(&descriptor)?
        .out_dir(&out_dir)
        .build(&[".madgrades", ".google.type"])?;

    Ok(())
}
