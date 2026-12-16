use super::*;
use serde_json::Value;
use std::{fs, io::Cursor, path::Path};

const SESSION: &str = "session-5cedcaeb12da49dfb7f9cb86ede19bdd";
const VALID: &[u8] = b"{\"version\":1,\"op\":\"hello\"}\n{\"version\":1,\"op\":\"snapshot\"}\n{\"version\":1,\"op\":\"exit\"}\n";

fn create(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).unwrap();
    dir
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let fucha = create(root.path(), "Fucha");
    let smoke = create(&fucha, "managed-smoke");
    let session = create(&smoke, SESSION);
    create(&session, "data");
    create(&session, "downloads");
    (root, session)
}

fn run_fixture(input: &[u8]) -> (Result<(), Fault>, Vec<Value>) {
    let (root, session) = fixture();
    let gate = profile::Profile::validate(root.path(), &session).unwrap();
    let mut output = Vec::new();
    let result = serve(gate, Cursor::new(input), &mut output);
    assert!(session.join("data").read_dir().unwrap().next().is_none());
    assert!(
        session
            .join("downloads")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
    let replies = output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    (result, replies)
}

#[test]
fn strict_start_only_accepts_managed_mode_with_exactly_one_absolute_argument() {
    let (root, session) = fixture();
    let absolute = session.into_os_string();
    assert_eq!(
        args(["--managed-smoke".into(), absolute.clone()].into_iter())
            .unwrap()
            .parent(),
        Some(root.path().join("Fucha/managed-smoke").as_path())
    );
    assert_eq!(
        args(["--headless".into(), absolute.clone()].into_iter()),
        Err(Fault::Invocation)
    );
    assert_eq!(
        args(["--managed-smoke".into(), absolute, "--remote".into()].into_iter()),
        Err(Fault::Invocation)
    );
    assert_eq!(
        args(["--managed-smoke".into(), "../ordinary-mdm".into()].into_iter()),
        Err(Fault::Invocation)
    );
}

#[test]
fn profile_cannot_be_outside_root_and_is_never_read_if_not_empty() {
    let (root, good) = fixture();
    let (other_root, other_session) = fixture();
    assert!(matches!(
        profile::Profile::validate(root.path(), &good),
        Ok(_)
    ));
    assert!(matches!(
        profile::Profile::validate(root.path(), &other_session),
        Err(Fault::Profile)
    ));
    let marker = good.join("data/existing.txt");
    fs::write(&marker, "do not read or modify this").unwrap();
    assert!(matches!(
        profile::Profile::validate(root.path(), &good),
        Err(Fault::Profile)
    ));
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "do not read or modify this"
    );
    let marker = other_session.join("downloads/existing.txt");
    fs::write(&marker, "not a fresh directory").unwrap();
    assert!(matches!(
        profile::Profile::validate(other_root.path(), &other_session),
        Err(Fault::Profile)
    ));
}

#[test]
fn profile_refuses_extra_content_at_session_root() {
    let (root, session) = fixture();
    fs::write(session.join("unexpected"), b"untouched").unwrap();
    assert!(matches!(
        profile::Profile::validate(root.path(), &session),
        Err(Fault::Profile)
    ));
}

#[cfg(unix)]
#[test]
fn profile_refuses_redirects_and_public_temp_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (root, session) = fixture();
    let own_data = session.join("data");
    fs::remove_dir(&own_data).unwrap();
    fs::set_permissions(&session, fs::Permissions::from_mode(0o755)).unwrap();
    create(&session, "data");
    assert!(matches!(
        profile::Profile::validate(root.path(), &session),
        Err(Fault::Profile)
    ));
    fs::set_permissions(&session, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir(&own_data).unwrap();
    let elsewhere = create(root.path(), "outside-managed-smoke");
    symlink(&elsewhere, &own_data).unwrap();
    assert!(matches!(
        profile::Profile::validate(root.path(), &session),
        Err(Fault::Profile)
    ));
    assert!(elsewhere.read_dir().unwrap().next().is_none());
}

#[test]
fn real_mdm_planner_runs_over_synthetic_state_via_full_stdio_handler() {
    let (result, response) = run_fixture(VALID);
    assert_eq!(result, Ok(()));
    assert_eq!(response.len(), 3);
    assert_eq!(response[0]["engine_source"], ENGINE_PIN);
    assert_eq!(response[0]["credentials"], "disabled");
    assert_eq!(response[0]["network"], "none");
    assert_eq!(response[1]["downloads"], serde_json::json!([]));
    assert_eq!(response[1]["verified_synthetic_bytes"], 16_384);
    assert_eq!(response[2]["kind"], "bye");
}

#[test]
fn protocol_rejects_oversize_eof_wrong_version_state_order_and_extra_fields() {
    let mut overflow = vec![b' '; MAX_FRAME + 2];
    overflow.push(b'\n');
    for bad in [
        b"{\"version\":1,\"op\":\"hello\"}".as_slice(),
        b"{\"version\":2,\"op\":\"hello\"}\n",
        b"{\"version\":1,\"op\":\"snapshot\"}\n",
        b"{\"version\":1,\"op\":\"hello\",\"remote\":true}\n",
        b"{\"version\":1,\"op\":\"start\"}\n",
        overflow.as_slice(),
    ] {
        let (result, response) = run_fixture(bad);
        assert_eq!(result, Err(Fault::Protocol));
        assert!(response.is_empty());
    }
    let (result, response) =
        run_fixture(b"{\"version\":1,\"op\":\"hello\"}\n{\"version\":1,\"op\":\"exit\"}\n");
    assert_eq!(result, Err(Fault::Protocol));
    assert_eq!(response.len(), 1);
}
