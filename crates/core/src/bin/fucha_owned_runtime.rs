//! Developer-only Fucha session backed by the real vendored MDM Core.
//! No MDM discovery, pre-existing download list, browser registration, legacy app, or listener.
#![forbid(unsafe_code)]
#[path = "../../../../standalone-engine/protocol/owned.rs"]
mod wire;

use mdm_core::{
    model::{Category, Item, Status},
    queue::Queue,
    session::{ActEffect, Core, TickEffect},
    store::{Loaded, Saver},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::ExitCode,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use url::Url;
use wire::{Command, Reply};

const PROFILE: &str = "owned-runtime-dev";

fn own_dir(parent: &Path, name: &str, require_new: bool) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {}
        Err(e) if !require_new && e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(&path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata(parent)?.uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if !meta.is_dir() || meta.file_type().is_symlink() || path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}
fn profile() -> io::Result<(PathBuf, PathBuf)> {
    let base = dirs::data_local_dir().ok_or(io::ErrorKind::NotFound)?;
    if !base.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let base = base.canonicalize()?;
    let app = own_dir(&base, "Fucha", false)?;
    let root = own_dir(&app, PROFILE, false)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    // Never reopen a prior run's files or resume them by path at boot.
    let run = own_dir(
        &root,
        &format!("session-{}-{stamp}", std::process::id()),
        true,
    )?;
    Ok((
        own_dir(&run, "data", true)?,
        own_dir(&run, "downloads", true)?,
    ))
}

fn make_core(rt: tokio::runtime::Handle, downloads: PathBuf) -> Core {
    let loaded = Loaded::fresh();
    let mut settings = loaded.settings;
    settings.remote_on = false;
    settings.launch_on_startup = false;
    // This host deliberately enables no autonomous adapter, torrent, RSS or debrid timers.
    settings.publish_categories();
    Core {
        rt,
        items: loaded.items,
        next_id: loaded.next_id,
        queues: vec![
            Queue::new("Main download queue", false),
            Queue::new("Synchronization queue", true),
        ],
        settings,
        downloads,
        dirty: false,
        secrets_confirmed: 0,
        last_save: Instant::now(),
        saver: Saver::new(),
        clock: 0,
        wake: Default::default(),
        global: Arc::new(mdm_engine::limiter::Limiter::new(None)),
        host_limits: Default::default(),
        quota: Default::default(),
        failures: Default::default(),
        stopped_by_hand: Default::default(),
        debrid: Default::default(),
        debrid_from: 0,
        route: mdm_engine::Route::Any,
        adapter_paused: Vec::new(),
    }
}

fn fail(code: &'static str) -> Value {
    json!({"error":"owned runtime refused the request","code":code})
}
fn unit(value: Value) -> Reply {
    Reply {
        version: wire::VERSION,
        body: value,
    }
}

fn safe_url(raw: &str) -> Option<Url> {
    if raw.len() > 4096 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    // No inherited/browser credentials; no magnet or unported automation flows.
    (matches!(url.scheme(), "http" | "https" | "ftp" | "ftps" | "ftpes")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn task_path(core: &Core, name: &str) -> Option<PathBuf> {
    let name = mdm_engine::naming::sanitize(name);
    let key = name.to_ascii_lowercase();
    // A task's destination may not be another task's part or resume-state file.
    if name.is_empty()
        || name.len() > 180
        || [".mdm.part", ".mdm.json", ".idmnext.part", ".idmnext.json"]
            .iter()
            .any(|suffix| key.ends_with(suffix))
    {
        return None;
    }
    let mut components = Path::new(&name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Some(core.downloads.join(name)),
        _ => None,
    }
}

fn start(core: &mut Core, id: u64) -> bool {
    let Some(item) = core.items.iter().find(|i| i.id == id) else {
        return false;
    };
    if item.dest.parent() != Some(core.downloads.as_path())
        || core.downloads.canonicalize().ok().as_ref() != Some(&core.downloads)
    {
        return false;
    }
    // Deliberately not trusting sidecars left by another process or from an older run.
    // Within-session resume is possible only for an already-started in-memory item.
    if item.last_try.is_none()
        && (item.dest.exists()
            || mdm_engine::state::state_path(&item.dest).exists()
            || mdm_engine::naming::part_path(&item.dest).exists())
    {
        return false;
    }
    for file in [
        &item.dest,
        &mdm_engine::state::state_path(&item.dest),
        &mdm_engine::naming::part_path(&item.dest),
    ] {
        match fs::symlink_metadata(file) {
            Ok(meta) if !meta.file_type().is_file() || meta.file_type().is_symlink() => {
                return false;
            }
            #[cfg(windows)]
            Ok(meta)
                if {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                } =>
            {
                return false;
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return false,
            _ => {}
        }
    }
    if item.last_try.is_some() {
        let state = mdm_engine::state::state_path(&item.dest);
        if state.exists() {
            let Ok(saved) = mdm_engine::state::ResumeState::load(&state) else {
                return false;
            };
            if saved.dest != item.dest
                || saved.url != item.url
                || safe_url(saved.final_url.as_str()).is_none()
            {
                return false;
            }
        }
    }
    let parts = core.request_parts(&item.url, None, &Default::default(), true);
    core.start_file(id, parts, None)
}

fn command(core: &mut Core, cmd: Command) -> Value {
    match cmd {
        Command::Snapshot => serde_json::from_str(&core.list_answer(false, None))
            .unwrap_or_else(|_| fail("internal")),
        Command::Add(req) => {
            let Some(url) = safe_url(&req.url) else {
                return fail("unsupported-url");
            };
            if core.items.len() >= 500 {
                return fail("list-limit");
            }
            let guessed = mdm_engine::naming::file_name(None, &url);
            let name = req
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .unwrap_or(&guessed);
            let Some(dest) = task_path(core, name) else {
                return fail("unsafe-name");
            };
            if core.items.iter().any(|i| {
                i.dest == dest
                    || (cfg!(windows)
                        && i.dest.to_string_lossy().to_lowercase()
                            == dest.to_string_lossy().to_lowercase())
            }) {
                return fail("duplicate-path");
            }
            let cat = req
                .category
                .as_ref()
                .and_then(|key| {
                    Category::all()
                        .into_iter()
                        .find(|cat| cat.key().as_ref() == key.as_str())
                })
                .unwrap_or_else(|| Category::of(name));
            let id = core.next_id;
            core.next_id += 1;
            let mut item = Item::new(id, url, dest, cat);
            item.direct = true;
            item.status = Status::Queued;
            core.items.push(item);
            if req.later {
                core.queues[0].items.push(id);
            } else if !start(core, id) {
                core.items.retain(|item| item.id != id);
                return fail("could-not-start");
            }
            Value::String("ok".into())
        }
        Command::Act(req) => {
            // File erasure stays unavailable in this development session.
            if req.ids.len() > 500 || req.verb == "delete" {
                return fail("unsupported-action");
            }
            let Ok((mut answer, effects)) = core.act(&req.verb, &req.ids) else {
                return fail("unsupported-action");
            };
            for effect in effects {
                match effect {
                    ActEffect::Start(id) if !start(core, id) => {
                        answer.done.retain(|n| *n != id);
                        answer.skipped.push(mdm_ipc::api::Skipped {
                            id,
                            why: "not started".into(),
                        });
                    }
                    ActEffect::Remove { id, files: false } => {
                        for q in &mut core.queues {
                            q.items.retain(|n| *n != id);
                        }
                        core.items.retain(|i| i.id != id);
                    }
                    _ => {}
                }
            }
            serde_json::to_value(answer).unwrap_or_else(|_| fail("internal"))
        }
        Command::Queue(req) => {
            let Some(at) = core.queues.iter().position(|q| q.name == req.name) else {
                return fail("unknown-queue");
            };
            if req.start {
                core.start_queue(at);
            } else {
                core.stop_queue(at);
            }
            json!({"done":[],"skipped":[]})
        }
        _ => fail("invalid-sequence"),
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().skip(1).ne(["--fucha-owned-stdio-dev"]) {
        return Err("explicit owned-mode required".into());
    }
    mdm_core::secrets::install_disabled()?;
    let (data, downloads) = profile()?;
    mdm_ipc::set_data_dir(data.clone());
    if mdm_ipc::data_dir().as_ref() != Some(&data) {
        return Err("owned profile refused".into());
    }
    let _instance = mdm_ipc::instance_lock().ok_or("owned service is already running")?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut core = make_core(rt.handle().clone(), downloads);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(Some(req)) = wire::read::<wire::Request>(&mut input, wire::REQUEST_LIMIT) {
            if tx.send(req).is_err() {
                break;
            }
        }
    });
    let mut out = io::stdout().lock();
    let mut hello = false;
    let result = loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(req) if req.version != wire::VERSION => break Err("wire version differs".into()),
            Ok(req) if !hello => {
                if !matches!(req.command, Command::Hello) {
                    break Err("hello required".into());
                }
                hello = true;
                if let Err(e) = wire::write(
                    &mut out,
                    &unit(json!({"owned":true,"profile":"dev"})),
                    wire::REPLY_LIMIT,
                ) {
                    break Err(e.into());
                }
            }
            Ok(req) if matches!(req.command, Command::Exit) => break Ok(()),
            Ok(req) => {
                if let Err(e) = wire::write(
                    &mut out,
                    &unit(command(&mut core, req.command)),
                    wire::REPLY_LIMIT,
                ) {
                    break Err(e.into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        core.poll_items();
        for effect in core.tick_queues() {
            if let TickEffect::Start(id) = effect {
                start(&mut core, id);
            }
        }
    };
    core.stop_all();
    // Let actual workers settle before exiting, rather than abandoning resumed state.
    let finish = Instant::now() + Duration::from_secs(3);
    while core.items.iter().any(|i| i.live.is_some()) && Instant::now() < finish {
        core.poll_items();
        std::thread::sleep(Duration::from_millis(50));
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    result
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Fucha owned service stopped");
            ExitCode::FAILURE
        }
    }
}
