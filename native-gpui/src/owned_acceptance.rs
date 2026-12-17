//! Acceptance-only frontend entry. Never present in the installed app.
use super::model::{Action, Add, Command, Download, Status};
use super::owned::Owned;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const NAME: &str = "fucha-managed-fixture.bin";
const LENGTH: usize = 1024 * 1024;

fn ensure(ok: bool, message: &'static str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}

fn wait_for(
    client: &Owned,
    predicate: impl Fn(&Download) -> bool,
) -> Result<Download, Box<dyn std::error::Error>> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(75) {
        if let Ok(snapshot) = client.snapshot() {
            if let Some(row) = snapshot.downloads.into_iter().find(|r| r.file == NAME) {
                ensure(row.status != Status::Error, "fixture transfer failed")?;
                if predicate(&row) {
                    return Ok(row);
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("fixture state transition timed out".into())
}

fn profile() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .map(|base| base.join("Fucha").join("owned-core-fixture-v1"))
        .ok_or_else(|| io::Error::other("no fixture data directory"))
}

fn prove(port: u16) -> Result<(), Box<dyn std::error::Error>> {
    let local = profile()?;
    match fs::symlink_metadata(&local) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err("fixture requires a fresh owned profile".into()),
    }
    let one = Owned::fixture(port);
    one.snapshot().map_err(|issue| issue.title())?;
    let url = format!("http://127.0.0.1:{port}/{NAME}");
    one.send(&Command::Add(Add {
        url,
        name: NAME.into(),
        dir: String::new(),
        category: None,
        later: true,
    }))?;
    let row = wait_for(&one, |r| r.status == Status::Queued)?;
    one.send(&Command::Act(Action::Start, vec![row.id]))?;
    wait_for(&one, |r| {
        r.status == Status::Downloading && r.downloaded >= 32 * 1024
    })?;
    one.send(&Command::Act(Action::Pause, vec![row.id]))?;
    let paused = wait_for(&one, |r| r.status == Status::Stopped)?;
    ensure(
        paused.downloaded > 0 && paused.downloaded < LENGTH as u64,
        "no partial download",
    )?;
    ensure(one.shutdown(), "first companion did not exit cleanly")?;
    drop(one);

    let new = Owned::fixture(port);
    let restored = wait_for(&new, |r| r.status == Status::Stopped)?;
    ensure(
        restored.id == row.id,
        "restored row has a different identity",
    )?;
    ensure(
        restored.downloaded == paused.downloaded,
        "restored offset differs",
    )?;
    // No implicit transfer on app restart. Explicit action is needed to send Range.
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(350) {
        let current = wait_for(&new, |r| r.status == Status::Stopped)?;
        ensure(
            current.downloaded == paused.downloaded,
            "paused job moved without consent",
        )?;
        thread::sleep(Duration::from_millis(50));
    }
    new.send(&Command::Act(Action::Start, vec![row.id]))?;
    let completed = wait_for(&new, |r| r.status == Status::Complete)?;
    ensure(
        completed.id == row.id && completed.downloaded == LENGTH as u64,
        "completed sizes differ",
    )?;
    ensure(new.shutdown(), "second companion did not exit cleanly")?;
    drop(new);

    let expected_dir = local.join("downloads").canonicalize()?;
    let actual = Path::new(&completed.path).canonicalize()?;
    ensure(
        actual.parent() == Some(expected_dir.as_path())
            && actual.file_name().is_some_and(|f| f == NAME),
        "unexpected destination",
    )?;
    let expected: Vec<u8> = (0..LENGTH)
        .map(|i| (i.wrapping_mul(17) % 251) as u8)
        .collect();
    ensure(
        Sha256::digest(fs::read(&actual)?) == Sha256::digest(&expected),
        "fixture file did not match",
    )?;
    for suffix in [".mdm.json", ".mdm.part"] {
        ensure(
            !expected_dir.join(format!("{NAME}{suffix}")).exists(),
            "completed row left a partial file",
        )?;
    }
    ensure(
        !local.join("data").join("ipc.json").exists(),
        "owned host unexpectedly advertised a listener",
    )?;
    fs::write(
        local.join("acceptance-ok.txt"),
        b"owned HTTP pause restart resume hash verified\n",
    )?;
    Ok(())
}

pub fn run(port: &str) -> ! {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let port = port.parse::<u16>()?;
        ensure(port >= 1024, "invalid acceptance port")?;
        prove(port)
    })();
    match result {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("Owned fixture failed: {e}");
            std::process::exit(1);
        }
    }
}
