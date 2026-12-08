//! Generates the API's Rust types and gRPC services, and the configuration's
//! types, from `proto/descriptor.binpb`, the descriptor set `buf build` makes
//! from the `.proto` files and their imports. Building from the committed
//! descriptor needs neither `protoc` nor `buf`, so the crate builds the same
//! way everywhere, and CI checks that the descriptor matches the `.proto`
//! files.
//!
//! It also writes `api.binpb`, the descriptor set without the configuration's
//! package, which reflection serves and the docs read: the configuration
//! isn't part of the API.

use std::{collections::HashSet, env, error::Error, fs, path::PathBuf};

use prost::{
    Message,
    encoding::{self, WireType},
};
use prost_types::{FileDescriptorProto, FileDescriptorSet};

const DESCRIPTOR: &str = "proto/descriptor.binpb";

/// The packages to generate types for: the API's own and the configuration's,
/// and the `google.type` messages the API's fields use. The rest of the
/// imports, such as `google.api`'s annotations, only matter to the docs, which
/// read them from the descriptor, and `google.protobuf`'s are `prost_types`.
const PACKAGES: [&str; 3] = ["madgrades.", "google.type", "google.protobuf"];

/// The configuration's package, which isn't part of the API.
const CONFIG_PACKAGE: &str = "madgrades.config.";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={DESCRIPTOR}");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let descriptor = fs::read(DESCRIPTOR)?;

    fs::write(out_dir.join("api.binpb"), api(&descriptor)?)?;

    let mut files = FileDescriptorSet::decode(descriptor.as_slice())?;
    files.file.retain(|file| {
        let package = file.package();
        PACKAGES.iter().any(|prefix| package.starts_with(prefix))
    });
    // The services, with their clients, which the tests call the server with.
    tonic_prost_build::configure()
        .out_dir(&out_dir)
        .compile_fds(files)?;

    Ok(())
}

/// The API's files from the descriptor set `descriptor`: those in `madgrades`
/// packages other than the configuration's, and the files they import, in
/// their order in `descriptor`. Each file is copied as it was encoded, since
/// decoding it with `prost_types` would drop the options' extensions, such as
/// `google.api.resource`, that the docs read.
fn api(descriptor: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut files = Vec::new();
    let mut rest = descriptor;
    // A FileDescriptorSet's only field is `repeated FileDescriptorProto file = 1`.
    while !rest.is_empty() {
        let (tag, wire_type) = encoding::decode_key(&mut rest)?;
        if tag != 1 || wire_type != WireType::LengthDelimited {
            return Err("a FileDescriptorSet has only files".into());
        }
        let len = usize::try_from(encoding::decode_varint(&mut rest)?)?;
        if len > rest.len() {
            return Err("a file in the descriptor set is cut off".into());
        }
        let (raw, after) = rest.split_at(len);
        files.push((FileDescriptorProto::decode(raw)?, raw));
        rest = after;
    }

    let mut needed: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = files
        .iter()
        .map(|(file, _)| file)
        .filter(|file| {
            let package = file.package();
            package.starts_with("madgrades.") && !package.starts_with(CONFIG_PACKAGE)
        })
        .map(FileDescriptorProto::name)
        .collect();
    while let Some(name) = pending.pop() {
        if needed.insert(name)
            && let Some((file, _)) = files.iter().find(|(file, _)| file.name() == name)
        {
            pending.extend(file.dependency.iter().map(String::as_str));
        }
    }

    let mut api = Vec::new();
    for (file, raw) in &files {
        if needed.contains(file.name()) {
            encoding::encode_key(1, WireType::LengthDelimited, &mut api);
            encoding::encode_varint(raw.len() as u64, &mut api);
            api.extend_from_slice(raw);
        }
    }
    Ok(api)
}
