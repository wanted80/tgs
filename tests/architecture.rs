#![allow(clippy::expect_used, clippy::panic)]
//! Lightweight structural tests for release-critical architecture boundaries.

use std::fs;
use std::path::PathBuf;

fn source(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "cannot read architecture input `{}`: {error}",
            path.display()
        )
    })
}

#[test]
fn binary_entrypoint_contains_io_but_no_storage_or_transport_implementation() {
    let main = source("src/main.rs");
    for required in ["fn main()", "read_message", "read_token", "ExitCode"] {
        assert!(main.contains(required), "main.rs must retain `{required}`");
    }
    for forbidden in [
        "ureq::",
        "TelegramClient",
        "Config::load",
        "Config::save",
        "Profile {",
        "serde::Deserialize",
        "serde::Serialize",
    ] {
        assert!(
            !main.contains(forbidden),
            "main.rs must delegate `{forbidden}` behavior to the library"
        );
    }
}

#[test]
fn production_sources_contain_no_runtime_test_endpoint_override() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut directories = vec![root.join("src")];
    // The published CLI package doesn't contain the desktop workspace member.
    if root.join("desktop/Cargo.toml").exists() {
        directories.push(root.join("desktop/src"));
    }
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir).expect("source tree") {
            let entry = entry.expect("directory entry");
            let path = entry.path();
            if entry.file_type().expect("file type").is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                assert!(
                    !fs::read_to_string(&path)
                        .expect("source")
                        .contains("TGS_TEST_"),
                    "{} contains a runtime test hook",
                    path.display()
                );
            }
        }
    }
}
