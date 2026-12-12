//! Builds the descriptor set of the `.proto` files and their imports with
//! `buf build`, then generates the API's Rust types and gRPC services, and the
//! configuration's types, from it. The set is built rather than committed: a
//! committed binary can't be merged, so every two branches that changed a
//! `.proto` conflicted. buf is pinned to one version, since the set's bytes,
//! which reflection serves, differ between versions.
//!
//! It also writes `api.binpb`, the descriptor set without the configuration's
//! package, which reflection serves and the docs read: the configuration
//! isn't part of the API.

use std::{collections::HashSet, env, error::Error, fs, path::PathBuf, process::Command};

use prost::{
    Message,
    encoding::{self, WireType},
};
use prost_types::{FileDescriptorProto, FileDescriptorSet};

/// The buf release the descriptor set is built with, as `buf --version` prints
/// it; CI's `BUF_VERSION` and the Dockerfile's match it.
const BUF_VERSION: &str = "1.76.0";

/// The program to run as buf: `BUF` when set, such as a path to a pinned
/// copy, otherwise `buf` on the `PATH`.
const BUF_ENV: &str = "BUF";

/// The packages to generate types for: the API's own and the configuration's,
/// and the `google.type` messages the API's fields use. The rest of the
/// imports, such as `google.api`'s annotations, only matter to the docs, which
/// read them from the descriptor, and `google.protobuf`'s are `prost_types`.
const PACKAGES: [&str; 3] = ["madgrades.", "google.type", "google.protobuf"];

/// The configuration's package, which isn't part of the API.
const CONFIG_PACKAGE: &str = "madgrades.config.";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=proto/buf.yaml");
    println!("cargo::rerun-if-changed=proto/buf.lock");
    println!("cargo::rerun-if-changed=proto/madgrades");
    println!("cargo::rerun-if-env-changed={BUF_ENV}");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let descriptor_path = out_dir.join("descriptor.binpb");
    build_descriptor(&descriptor_path)?;
    let descriptor = fs::read(&descriptor_path)?;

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

/// Runs `buf build` on `proto/`, writing the descriptor set to `out`, after
/// checking buf is the pinned version.
fn build_descriptor(out: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let buf = env::var_os(BUF_ENV).unwrap_or_else(|| "buf".into());
    let install = format!(
        "install buf {BUF_VERSION} (https://buf.build/docs/cli/installation/), or set {BUF_ENV} to its path"
    );
    let version = Command::new(&buf)
        .arg("--version")
        .output()
        .map_err(|error| format!("couldn't run buf ({error}): {install}"))?;
    let version = String::from_utf8(version.stdout)?;
    if version.trim() != BUF_VERSION {
        return Err(format!("buf is {}, not {BUF_VERSION}: {install}", version.trim()).into());
    }
    let status = Command::new(&buf)
        .args(["build", "proto", "-o"])
        .arg(out)
        .status()?;
    if !status.success() {
        return Err(format!("buf build failed: {status}").into());
    }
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
