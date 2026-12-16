// A real subprocess test, restricted to this no-network harness on Linux. It never locates MDM.
#![cfg(all(target_os = "linux", feature = "managed-smoke"))]

use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

type Entry = (PathBuf, bool, u64);
type Tree = Vec<Entry>;

fn private_dir(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}

fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, folder: &Path, result: &mut Tree) {
        for child in fs::read_dir(folder).unwrap() {
            let child = child.unwrap();
            let meta = child.metadata().unwrap();
            result.push((
                child.path().strip_prefix(root).unwrap().to_owned(),
                meta.is_dir(),
                if meta.is_dir() { 0 } else { meta.len() },
            ));
            if meta.is_dir() {
                walk(root, &child.path(), result);
            }
        }
    }
    let mut result = Vec::new();
    walk(root, root, &mut result);
    result.sort_unstable();
    result
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let base = tempfile::tempdir().unwrap();
    let fucha = base.path().join("Fucha");
    private_dir(&fucha);
    let managed = fucha.join("managed-smoke");
    private_dir(&managed);
    let session = managed.join("session-ad9d105958a548bdaecad9cc3ab8e028");
    private_dir(&session);
    private_dir(&session.join("data"));
    private_dir(&session.join("downloads"));
    // Real discovery could rename this as a one-time legacy migration; prove it stays untouched.
    private_dir(&base.path().join("idmnext"));
    fs::write(
        base.path().join("idmnext/downloads.json"),
        b"inert sentinel",
    )
    .unwrap();
    (base, session)
}

fn invoke(base: &Path, profile: &Path, input: &[u8]) -> Output {
    let mut owned = Command::new(env!("CARGO_BIN_EXE_fucha-managed-engine"))
        .arg("--managed-smoke")
        .arg(profile)
        .env_clear()
        .env("XDG_DATA_HOME", base)
        .env("HOME", base)
        .current_dir(base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Releasing the writer after the bounded request also exercises EOF on errors.
    owned.stdin.take().unwrap().write_all(input).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let status = loop {
        if let Some(status) = owned.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            owned.kill().unwrap();
            owned.wait().unwrap();
            panic!("the isolated fixture child did not exit within its deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let read = |stream: &mut dyn Read| {
        let mut bytes = Vec::new();
        stream.take(4096).read_to_end(&mut bytes).unwrap();
        bytes
    };
    Output {
        status,
        stdout: read(&mut owned.stdout.take().unwrap()),
        stderr: read(&mut owned.stderr.take().unwrap()),
    }
}

#[test]
fn managed_binary_uses_stdio_exactly_and_leaves_every_file_unchanged() {
    let (base, profile) = fixture();
    let around = tree(base.path());
    let reply = invoke(
        base.path(),
        &profile,
        b"{\"version\":1,\"op\":\"hello\"}\n{\"version\":1,\"op\":\"snapshot\"}\n{\"version\":1,\"op\":\"exit\"}\n",
    );
    assert!(reply.status.success(), "{:?}", reply);
    assert!(reply.stderr.is_empty());
    let output = String::from_utf8(reply.stdout).unwrap();
    assert!(output.ends_with('\n'));
    let results: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        results,
        [
            json!({
                "kind": "hello", "version":1,
                "engine_source":"orisn/fucha@7a036f62f31dce0bfa7ef8bad5262b9e883744ac",
                "mode":"managed_smoke_only", "credentials":"disabled", "network":"none"
            }),
            json!({"kind":"snapshot","downloads":[],"verified_synthetic_bytes":16384}),
            json!({"kind":"bye"}),
        ]
    );
    assert_eq!(tree(base.path()), around);
    assert_eq!(
        fs::read(base.path().join("idmnext/downloads.json")).unwrap(),
        b"inert sentinel"
    );
}

#[test]
fn managed_binary_rejects_populated_profile_without_discovery_or_repair() {
    let (base, profile) = fixture();
    let existing = profile.join("data/downloads.json");
    fs::write(&existing, b"not a valid list").unwrap();
    let around = tree(base.path());
    let output = invoke(base.path(), &profile, b"");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"Fucha managed smoke stopped: Profile\n");
    assert_eq!(tree(base.path()), around);
    assert_eq!(fs::read(existing).unwrap(), b"not a valid list");
}
