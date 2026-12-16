use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const PLANNER: &str = "../crates/engine/src/planner.rs";
const PLANNER_TESTS: &str = "../crates/engine/src/planner/tests.rs";

fn main() {
    println!("cargo:rerun-if-changed={PLANNER}");
    println!("cargo:rerun-if-changed={PLANNER_TESTS}");
    if std::env::var_os("CARGO_FEATURE_MANAGED_SMOKE").is_none() {
        return;
    }
    pinned(
        PLANNER,
        "cbf624dac48ff400f48f38e1928485058c9ea288962e5a5b40d0b3e05ebcf0b0",
    );
    pinned(
        PLANNER_TESTS,
        "d2d0e8dc754bf5f259ab56e18fbe81ed58d74a75187c0ace071e7247fd9e3185",
    );
}

fn pinned(path: impl AsRef<Path>, expected: &str) {
    let path = path.as_ref();
    let bytes = fs::read(path).expect("use the full pinned Fucha source checkout");
    // Git's text checkout on Windows may use CRLF. Normalize it to the accepted Git blob.
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut iter = bytes.into_iter().peekable();
    while let Some(byte) = iter.next() {
        if byte != b'\r' || iter.peek() != Some(&b'\n') {
            normalized.push(byte);
        }
    }
    assert_eq!(
        format!("{:x}", Sha256::digest(&normalized)),
        expected,
        "review the pinned MDM source before updating this runnable harness: {}",
        path.display()
    );
}
