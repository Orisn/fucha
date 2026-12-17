//! Fucha-owned file runtime backed by the vendored MDM Core.
//! No MDM discovery, import, browser registration, legacy app, or listener.
#![forbid(unsafe_code)]
#[path = "owned_runtime/profile.rs"]
mod profile;
#[path = "../../../../standalone-engine/protocol/owned.rs"]
mod wire;
use profile::{MAX_ROWS, Profile};

use mdm_core::{
    model::{Category, Item, Status},
    queue::Queue,
    session::{ActEffect, Core, TickEffect},
    store::{Loaded, Saver},
};
use serde_json::{Value, json};
use std::{
    io,
    path::{Component, Path, PathBuf},
    process::ExitCode,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use url::Url;
use wire::{Command, Reply};

#[derive(Clone, Copy)]
enum Scope {
    #[cfg(not(feature = "owned-fixture"))]
    Owned,
    #[cfg(all(feature = "owned-distribution", not(feature = "owned-fixture")))]
    UpdateProbe,
    #[cfg(feature = "owned-fixture")]
    Fixture(u16),
}
impl Scope {
    fn parse() -> Result<Self, &'static str> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.as_slice() {
            #[cfg(not(feature = "owned-fixture"))]
            [cmd] if cmd == "--fucha-owned-stdio-dev" => Ok(Self::Owned),
            #[cfg(all(feature = "owned-distribution", not(feature = "owned-fixture")))]
            [cmd] if cmd == "--fucha-owned-stdio-update-probe" => Ok(Self::UpdateProbe),
            #[cfg(feature = "owned-fixture")]
            [cmd, port] if cmd == "--fucha-owned-stdio-fixture" => port
                .parse::<u16>()
                .ok()
                .filter(|p| *p >= 1024)
                .map(Self::Fixture)
                .ok_or("invalid fixture port"),
            _ => Err("explicit matching owned-mode required"),
        }
    }
    fn key(self) -> &'static str {
        match self {
            #[cfg(not(feature = "owned-fixture"))]
            Self::Owned => "dev",
            #[cfg(all(feature = "owned-distribution", not(feature = "owned-fixture")))]
            Self::UpdateProbe => "update-probe",
            #[cfg(feature = "owned-fixture")]
            Self::Fixture(_) => "fixture",
        }
    }
    fn permits(self, _url: &Url) -> bool {
        match self {
            #[cfg(not(feature = "owned-fixture"))]
            Self::Owned => true,
            #[cfg(all(feature = "owned-distribution", not(feature = "owned-fixture")))]
            Self::UpdateProbe => false,
            #[cfg(feature = "owned-fixture")]
            Self::Fixture(port) => Url::parse(&format!(
                "http://127.0.0.1:{port}/fucha-managed-fixture.bin"
            ))
            .is_ok_and(|target| target == *_url),
        }
    }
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

fn task_path(downloads: &Path, name: &str) -> Option<PathBuf> {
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
        (Some(Component::Normal(_)), None) => Some(downloads.join(name)),
        _ => None,
    }
}

fn start(core: &mut Core, scope: Scope, id: u64) -> bool {
    let Some(item) = core.items.iter().find(|i| i.id == id) else {
        return false;
    };
    if item.dest.parent() != Some(core.downloads.as_path())
        || core.downloads.canonicalize().ok().as_ref() != Some(&core.downloads)
        || !scope.permits(&item.url)
    {
        return false;
    }
    if item.live.is_some() || !matches!(profile::inspect(item), Ok((None, _))) {
        return false;
    }
    match scope {
        #[cfg(not(feature = "owned-fixture"))]
        Scope::Owned => {
            let parts = core.request_parts(&item.url, None, &Default::default(), true);
            core.start_file(id, parts, None)
        }
        #[cfg(all(feature = "owned-distribution", not(feature = "owned-fixture")))]
        Scope::UpdateProbe => false,
        #[cfg(feature = "owned-fixture")]
        Scope::Fixture(port) => core.start_file_for_fixture(
            id,
            std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port),
        ),
    }
}

fn command(core: &mut Core, profile: &Profile, scope: Scope, cmd: Command) -> Value {
    match cmd {
        Command::Snapshot => serde_json::from_str(&core.list_answer(false, None))
            .unwrap_or_else(|_| fail("internal")),
        Command::Add(req) => {
            let Some(url) = safe_url(&req.url).filter(|u| scope.permits(u)) else {
                return fail("unsupported-url");
            };
            if core.items.len() >= MAX_ROWS {
                return fail("list-limit");
            }
            let guessed = mdm_engine::naming::file_name(None, &url);
            let name = req
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .unwrap_or(&guessed);
            let Some(dest) = task_path(&core.downloads, name) else {
                return fail("unsafe-name");
            };
            if core.items.iter().any(|i| {
                i.dest.to_string_lossy().to_lowercase() == dest.to_string_lossy().to_lowercase()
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
            let Some(next) = id.checked_add(1) else {
                return fail("list-limit");
            };
            let mut item = Item::new(id, url, dest, cat);
            if !matches!(profile::inspect(&item), Ok((None, None))) {
                return fail("destination-exists");
            }
            item.direct = true;
            item.status = Status::Queued;
            core.next_id = next;
            core.items.push(item);
            if req.later {
                core.queues[0].items.push(id);
            }
            // Make the row durable before starting an actual worker. No background network
            // request is allowed to create state belonging to an unrecorded task.
            if profile.save(core).is_err() {
                core.items.pop();
                core.next_id = id;
                core.queues[0].items.retain(|n| *n != id);
                return fail("state-not-saved");
            }
            if !req.later && !start(core, scope, id) {
                if let Some(item) = core.item(id) {
                    item.status = Status::Error;
                    item.error = Some("Could not start file".into());
                }
                core.dirty = true;
                return fail("could-not-start");
            }
            Value::String("ok".into())
        }
        Command::Act(req) => {
            // File erasure stays unavailable in this development session.
            if req.ids.len() > MAX_ROWS || req.verb == "delete" {
                return fail("unsupported-action");
            }
            let Ok((mut answer, effects)) = core.act(&req.verb, &req.ids) else {
                return fail("unsupported-action");
            };
            for effect in effects {
                match effect {
                    ActEffect::Start(id) if !start(core, scope, id) => {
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
                        core.stopped_by_hand.remove(&id);
                        core.dirty = true;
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

fn run_command(core: &mut Core, profile: &Profile, scope: Scope, request: Command) -> Value {
    let read_only = matches!(request, Command::Snapshot);
    let response = command(core, profile, scope, request);
    if !read_only && core.dirty {
        if profile.save(core).is_err() {
            return fail("state-not-saved");
        }
        core.dirty = false;
        core.last_save = Instant::now();
    }
    response
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let scope = Scope::parse()?;
    // No profile directories, state, or workers until we receive a matching first frame.
    let opener = wire::read::<wire::Request>(&mut io::stdin().lock(), wire::REQUEST_LIMIT)?
        .ok_or("owned pipe closed before hello")?;
    if opener.version != wire::VERSION || !matches!(opener.command, Command::Hello) {
        return Err("matching owned hello required".into());
    }
    mdm_core::secrets::install_disabled()?;
    let probe = scope.key() == "update-probe";
    let profile = if probe {
        Profile::open_for_probe()?
    } else {
        Profile::open(scope.key())?
    };
    mdm_ipc::set_data_dir(profile.data.clone());
    if mdm_ipc::data_dir().as_ref() != Some(&profile.data) {
        return Err("owned profile refused".into());
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut core = make_core(rt.handle().clone(), profile.downloads.clone());
    profile.restore(&mut core)?;
    let mut out = io::stdout().lock();
    #[cfg(feature = "owned-distribution")]
    let hello = {
        let source =
            option_env!("FUCHA_STANDALONE_SOURCE").ok_or("missing paired build identity")?;
        if source.len() != 40
            || !source
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return Err("invalid paired build identity".into());
        }
        json!({"owned":true,"profile":scope.key(),"build":source})
    };
    #[cfg(not(feature = "owned-distribution"))]
    let hello = json!({"owned":true,"profile":scope.key()});
    wire::write(&mut out, &unit(hello), wire::REPLY_LIMIT)?;
    if probe {
        // Important: return without ticking queues, starting sockets or saving the profile.
        return Ok(());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(Some(req)) = wire::read::<wire::Request>(&mut input, wire::REQUEST_LIMIT) {
            if tx.send(req).is_err() {
                break;
            }
        }
    });
    let result: Result<(), Box<dyn std::error::Error>> = loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(req) if req.version != wire::VERSION => break Err("wire version differs".into()),
            Ok(req) if matches!(req.command, Command::Exit) => break Ok(()),
            Ok(req) => {
                if let Err(e) = wire::write(
                    &mut out,
                    &unit(run_command(&mut core, &profile, scope, req.command)),
                    wire::REPLY_LIMIT,
                ) {
                    break Err(e.into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        core.poll_items();
        if core.dirty && core.last_save.elapsed() >= Duration::from_secs(1) {
            if profile.save(&core).is_err() {
                break Err("owned task store could not be saved".into());
            }
            core.dirty = false;
            core.last_save = Instant::now();
        }
        for effect in core.tick_queues() {
            if let TickEffect::Start(id) = effect {
                start(&mut core, scope, id);
            }
        }
    };
    for queue in &mut core.queues {
        queue.running = false;
    }
    core.stop_all();
    // Let actual workers settle before exiting, rather than abandoning resumed state.
    let finish = Instant::now() + Duration::from_secs(3);
    while core.items.iter().any(|i| i.live.is_some()) && Instant::now() < finish {
        core.poll_items();
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved = profile.save(&core);
    let settled = !core.items.iter().any(|item| item.live.is_some());
    rt.shutdown_timeout(Duration::from_secs(2));
    result?;
    saved?;
    if !settled {
        return Err("owned worker shutdown timed out".into());
    }
    Ok(())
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
