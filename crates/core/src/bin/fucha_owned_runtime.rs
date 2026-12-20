//! Fucha-owned file runtime backed by the vendored MDM Core.
//! No MDM discovery, import, browser registration, legacy app, or listener.
#![forbid(unsafe_code)]
#[path = "owned_runtime/archives.rs"]
mod archives;
#[path = "owned_runtime/files.rs"]
mod files;
#[path = "owned_runtime/media_jobs.rs"]
mod media_jobs;
#[path = "owned_runtime/media_tools.rs"]
mod media_tools;
#[path = "owned_runtime/profile.rs"]
mod profile;
#[path = "owned_runtime/queue_order.rs"]
mod queue_order;
#[path = "owned_runtime/queue_schedule.rs"]
mod queue_schedule;
#[path = "owned_runtime/rss_jobs.rs"]
mod rss_jobs;
#[path = "owned_runtime/torrents.rs"]
mod torrents;
#[path = "../../../../standalone-engine/protocol/owned.rs"]
mod wire;
use profile::{MAX_ROWS, Profile};

use mdm_core::{
    model::{Category, Item, Status},
    queue::{self, Queue},
    session::{ActEffect, Core, TickEffect},
    store::{Loaded, Saver},
};
use serde_json::{Value, json};
use std::{
    io,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use url::Url;
use wire::{Command, ProxyMode, Reply, TransferSettings};

#[derive(Clone, Copy)]
enum Scope {
    Owned,
    #[cfg(feature = "owned-distribution")]
    UpdateProbe,
}
impl Scope {
    fn parse() -> Result<Self, &'static str> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.as_slice() {
            [cmd] if cmd == "--fucha-owned-stdio-dev" => Ok(Self::Owned),
            #[cfg(feature = "owned-distribution")]
            [cmd] if cmd == "--fucha-owned-stdio-update-probe" => Ok(Self::UpdateProbe),
            _ => Err("explicit matching owned-mode required"),
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Owned => "dev",
            #[cfg(feature = "owned-distribution")]
            Self::UpdateProbe => "update-probe",
        }
    }
    fn permits(self, _url: &Url) -> bool {
        match self {
            Self::Owned => true,
            #[cfg(feature = "owned-distribution")]
            Self::UpdateProbe => false,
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

// Do not accept URL credentials, paths, PAC, browser configuration or its proxy login.
fn validated_transfers(mut opts: TransferSettings) -> Option<TransferSettings> {
    if !opts.numbers_valid() {
        return None;
    }
    if let ProxyMode::Manual(text) = &mut opts.proxy {
        if text.len() > 512 || text.chars().any(char::is_whitespace) {
            return None;
        }
        let proxy = Url::parse(text).ok()?;
        if !matches!(proxy.scheme(), "http" | "https" | "socks5" | "socks5h")
            || !proxy.has_host()
            || proxy.port_or_known_default().is_none_or(|p| p == 0)
            || !proxy.username().is_empty()
            || proxy.password().is_some()
            || !matches!(proxy.path(), "" | "/")
            || proxy.query().is_some()
            || proxy.fragment().is_some()
        {
            return None;
        }
        *text = proxy.as_str().trim_end_matches('/').to_owned();
    }
    Some(opts)
}

fn apply_transfers(core: &mut Core, opts: &TransferSettings) {
    core.settings.max_connections = opts.connections;
    core.settings.ftp_passive = opts.ftp_passive;
    core.global.set(opts.total_kib.map(|n| u64::from(n) * 1024));
    for queue in &mut core.queues {
        queue.files_at_once = opts.queue_parallel;
    }
    core.settings.proxy_from_browser = false;
    core.settings.proxy_host.clear();
    core.settings.proxy_port.clear();
    core.settings.proxy_user.clear();
    core.settings.proxy_pass.clear();
    core.settings.proxy_http = true;
    core.settings.proxy_https = true;
    core.settings.proxy_mode = match &opts.proxy {
        ProxyMode::Direct => 0,
        ProxyMode::System => 1,
        ProxyMode::Manual(url) => {
            core.settings.proxy_host = url.clone();
            3
        }
    };
    mdm_core::settings::share_proxy(core.settings.proxy());
}

fn ftp_proxy_conflict(core: &Core, url: &Url) -> bool {
    mdm_engine::ftp::is_ftp(url) && !matches!(core.settings.proxy(), mdm_engine::Proxy::None)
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

fn fail_file(error: files::FileError) -> Value {
    fail(error.code())
}

fn fail_dir(error: &io::Error) -> Value {
    let code = match error.kind() {
        io::ErrorKind::NotFound => "destination-unavailable",
        io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied => "unsafe-path",
        _ => "destination-unavailable",
    };
    fail(code)
}

fn start(core: &mut Core, scope: Scope, id: u64) -> bool {
    let Some(item) = core.items.iter().find(|i| i.id == id) else {
        return false;
    };
    if !scope.permits(&item.url)
        || files::validate_task_destination(&item.dest, &item.file_name).is_err()
    {
        return false;
    }
    if item.live.is_some() || !matches!(profile::inspect(item), Ok((None, _))) {
        return false;
    }
    match scope {
        Scope::Owned => {
            if ftp_proxy_conflict(core, &item.url) {
                if let Some(row) = core.item(id) {
                    row.status = Status::Error;
                    row.error = Some("FTP currently requires explicit direct mode".into());
                }
                let now = Instant::now();
                let failure = core.failures.entry(id).or_insert((now, 0));
                *failure = (now, failure.1.saturating_add(1));
                for q in &mut core.queues {
                    queue::requeue_failed(q, id);
                }
                core.dirty = true;
                return false;
            }
            let parts = core.request_parts(&item.url, None, &Default::default(), true);
            core.start_file(id, parts, None)
        }
        #[cfg(feature = "owned-distribution")]
        Scope::UpdateProbe => false,
    }
}

fn command(core: &mut Core, profile: &Profile, scope: Scope, cmd: Command) -> Value {
    match cmd {
        Command::TransferSettings if scope.key() == "dev" => profile
            .load_transfers()
            .ok()
            .and_then(validated_transfers)
            .and_then(|cfg| serde_json::to_value(cfg).ok())
            .unwrap_or_else(|| fail("transfer-settings-unavailable")),
        Command::SaveTransferSettings(candidate) if scope.key() == "dev" => {
            let Some(cfg) = validated_transfers(candidate) else {
                return fail("invalid-transfer-settings");
            };
            // Never switch the live Core if the separately versioned sidecar cannot be saved.
            if profile.save_transfers(&cfg).is_err() {
                return fail("transfer-settings-not-saved");
            }
            apply_transfers(core, &cfg);
            serde_json::to_value(cfg).unwrap_or_else(|_| fail("internal"))
        }
        Command::DownloadSettings if scope.key() == "dev" => profile
            .load_download_settings()
            .ok()
            .and_then(|cfg| serde_json::to_value(cfg).ok())
            .unwrap_or_else(|| fail("download-settings-unavailable")),
        Command::SaveDownloadSettings(candidate) if scope.key() == "dev" => {
            if !candidate.default_dir.trim().is_empty()
                && let Err(error) = files::canonical_user_dir(&candidate.default_dir, &profile.data)
            {
                return fail_dir(&error);
            }
            match profile.save_download_settings(&candidate.default_dir) {
                Ok(settings) => serde_json::to_value(settings).unwrap_or_else(|_| fail("internal")),
                Err(_) => fail("download-settings-not-saved"),
            }
        }
        Command::Snapshot => {
            let Ok(settings) = profile.load_download_settings() else {
                return fail("download-settings-unavailable");
            };
            let mut answer: Value = serde_json::from_str(&core.list_answer(false, None))
                .unwrap_or_else(|_| fail("internal"));
            if let Some(object) = answer.as_object_mut() {
                object.insert("default_dir".into(), json!(settings.default_dir));
            }
            answer
        }
        Command::Add(req) => {
            let Some(url) = safe_url(&req.url).filter(|u| scope.permits(u)) else {
                return fail("unsupported-url");
            };
            if scope.key() == "dev" && ftp_proxy_conflict(core, &url) {
                return fail("ftp-requires-direct");
            }
            if core.items.len() >= MAX_ROWS {
                return fail("list-limit");
            }
            let guessed = mdm_engine::naming::file_name(None, &url);
            let name = req
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .unwrap_or(&guessed);
            let dir = match profile.resolve_download_dir(&req.dir) {
                Ok(dir) => dir,
                Err(error) => return fail_dir(&error),
            };
            let Some(dest) = files::task_path(&dir, name) else {
                return fail("unsafe-name");
            };
            let key = files::path_key(&dest);
            if core.items.iter().any(|i| files::path_key(&i.dest) == key) {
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
            let Some(next) = id.checked_add(1).filter(|n| *n < wire::TORRENT_FIRST) else {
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
            if req.ids.len() > MAX_ROWS {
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
                    ActEffect::Remove { id, files: delete } => {
                        let Some((url, dest, file_name, complete, attempted)) =
                            core.item(id).map(|i| {
                                (
                                    i.url.clone(),
                                    i.dest.clone(),
                                    i.file_name.clone(),
                                    i.status == Status::Complete,
                                    i.last_try.is_some()
                                        || i.downloaded > 0
                                        || i.status == Status::Complete,
                                )
                            })
                        else {
                            continue;
                        };
                        if delete {
                            if complete && (core.dirty || profile.identity_needs_persist(id)) {
                                if profile.save(core).is_err() {
                                    answer.done.retain(|n| *n != id);
                                    answer.skipped.push(mdm_ipc::api::Skipped {
                                        id,
                                        why: "state-not-saved".into(),
                                    });
                                    continue;
                                }
                                core.dirty = false;
                                core.last_save = Instant::now();
                            }
                            let identity = profile.identity(id);
                            if let Err(error) = files::delete_files(
                                &dest,
                                &file_name,
                                &url,
                                complete,
                                attempted,
                                identity.as_ref(),
                            ) {
                                answer.done.retain(|n| *n != id);
                                answer.skipped.push(mdm_ipc::api::Skipped {
                                    id,
                                    why: error.code().into(),
                                });
                                continue;
                            }
                        } else {
                            files::cleanup_sidecars(&dest, &file_name, &url, attempted);
                        }
                        profile.forget(id);
                        for q in &mut core.queues {
                            q.items.retain(|n| *n != id);
                        }
                        core.items.retain(|i| i.id != id);
                        core.stopped_by_hand.remove(&id);
                        core.failures.remove(&id);
                        core.dirty = true;
                    }
                    _ => {}
                }
            }
            serde_json::to_value(answer).unwrap_or_else(|_| fail("internal"))
        }
        Command::ResolveDownload(req) => {
            if req.id >= wire::TORRENT_FIRST {
                return fail("unsupported-location");
            }
            let Some(complete) = core
                .items
                .iter()
                .find(|item| item.id == req.id)
                .map(|item| item.status == Status::Complete)
            else {
                return fail("task-not-found");
            };
            if complete && (core.dirty || profile.identity_needs_persist(req.id)) {
                if profile.save(core).is_err() {
                    return fail("state-not-saved");
                }
                core.dirty = false;
                core.last_save = Instant::now();
            }
            let Some(item) = core.item(req.id) else {
                return fail("task-not-found");
            };
            let mode = match req.target {
                wire::LocationTarget::Open => files::LocationMode::Open,
                wire::LocationTarget::Reveal => files::LocationMode::Reveal,
            };
            let identity = profile.identity(req.id);
            match files::resolve_location(
                &item.dest,
                &item.file_name,
                complete,
                identity.as_ref(),
                mode,
            ) {
                Ok(location) => json!({
                    "path": files::display_path(&location.path),
                    "directory": location.directory,
                }),
                Err(error) => fail_file(error),
            }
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

fn run_command(
    core: &mut Core,
    profile: &Profile,
    scope: Scope,
    torrent: &mut Option<torrents::Torrents>,
    media_jobs: &mut Option<media_jobs::MediaJobs>,
    request: Command,
) -> Value {
    match request {
        Command::TorrentInspect(path) => {
            return torrent
                .as_ref()
                .map_or_else(|| fail("torrent-ledger-unavailable"), |v| v.inspect(&path));
        }
        Command::TorrentAdd(req) => {
            return torrent
                .as_mut()
                .map_or_else(|| fail("torrent-ledger-unavailable"), |v| v.add(req));
        }
        Command::TorrentMagnetStart(req) => {
            return torrent.as_mut().map_or_else(
                || fail("torrent-ledger-unavailable"),
                |v| v.magnet_start(req, core),
            );
        }
        Command::TorrentRemoteStart(req) => {
            return torrent.as_mut().map_or_else(
                || fail("torrent-ledger-unavailable"),
                |v| v.remote_start(req, core),
            );
        }
        Command::TorrentMagnetStatus(nonce) => {
            return torrent.as_mut().map_or_else(
                || fail("torrent-ledger-unavailable"),
                |v| v.magnet_status(nonce),
            );
        }
        Command::TorrentMagnetCancel(nonce) => {
            return torrent.as_mut().map_or_else(
                || fail("torrent-ledger-unavailable"),
                |v| v.cancel_magnet(nonce),
            );
        }
        Command::TorrentMagnetSave(req) => {
            return torrent.as_mut().map_or_else(
                || fail("torrent-ledger-unavailable"),
                |v| v.save_magnet(req),
            );
        }
        Command::MediaAdd(req) => {
            return media_jobs
                .as_mut()
                .map_or_else(|| fail("media-ledger-unavailable"), |v| v.add(req));
        }
        Command::Snapshot => {
            let mut list = command(core, profile, scope, Command::Snapshot);
            if let Some(v) = torrent {
                v.snapshot(&mut list);
            }
            if let Some(v) = media_jobs {
                v.snapshot(&mut list);
            }
            return list;
        }
        Command::Act(req) if req.ids.iter().any(|id| *id >= wire::TORRENT_FIRST) => {
            if req.ids.len() > MAX_ROWS
                || !matches!(req.verb.as_str(), "start" | "pause" | "remove")
            {
                return fail("unsupported-action");
            }
            let (advanced, ordinary): (Vec<_>, Vec<_>) = req
                .ids
                .into_iter()
                .partition(|id| *id >= wire::TORRENT_FIRST);
            let mut reply = if ordinary.is_empty() {
                json!({"done":[],"skipped":[]})
            } else {
                command(
                    core,
                    profile,
                    scope,
                    Command::Act(wire::Act {
                        verb: req.verb.clone(),
                        ids: ordinary,
                    }),
                )
            };
            if reply.get("error").is_some() {
                return reply;
            }
            if core.dirty {
                if profile.save(core).is_err() {
                    return fail("state-not-saved");
                }
                core.dirty = false;
                core.last_save = Instant::now();
            }
            for id in advanced {
                let result = if (wire::TORRENT_FIRST..wire::TORRENT_END).contains(&id) {
                    torrent
                        .as_mut()
                        .ok_or("种子队列不可用")
                        .and_then(|t| t.act(id, &req.verb, core))
                } else if (wire::MEDIA_FIRST..wire::MEDIA_END).contains(&id) {
                    media_jobs
                        .as_mut()
                        .ok_or("媒体队列不可用")
                        .and_then(|m| m.act(id, &req.verb, core))
                } else {
                    Err("找不到任务")
                };
                match result {
                    Ok(()) => {
                        if let Some(done) = reply["done"].as_array_mut() {
                            done.push(json!(id));
                        }
                    }
                    Err(why) => {
                        if let Some(skip) = reply["skipped"].as_array_mut() {
                            skip.push(json!({"id":id,"why":why}));
                        }
                    }
                }
            }
            return reply;
        }
        _ => {}
    }
    let read_only = matches!(
        request,
        Command::Snapshot
            | Command::TransferSettings
            | Command::DownloadSettings
            | Command::ResolveDownload(_)
    );
    if matches!(
        request,
        Command::SaveTransferSettings(_) | Command::SaveDownloadSettings(_)
    ) {
        // These commands own their own durable transaction; do not misreport a queue save as
        // failure of a settings write that already committed.
        return command(core, profile, scope, request);
    }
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
    let opts = validated_transfers(profile.load_transfers()?)
        .ok_or("invalid Fucha transfer settings; refusing implicit direct fallback")?;
    apply_transfers(&mut core, &opts);
    let mut torrent = if scope.key() == "dev" {
        // Keep the independently persisted file queue usable if advanced task data
        // cannot be read. Do not restore or mutate damaged torrent data in that case.
        torrents::Torrents::open(&profile).ok()
    } else {
        None
    };
    let mut torrent_saved = Instant::now();
    let mut media_jobs = if scope.key() == "dev" {
        media_jobs::MediaJobs::open(&profile).ok()
    } else {
        None
    };
    let mut media = (scope.key() == "dev").then(|| media_tools::MediaTools::new(&profile));
    let mut rss = if scope.key() == "dev" {
        rss_jobs::Rss::open(&profile).ok()
    } else {
        None
    };
    let mut plans = if scope.key() == "dev" {
        queue_schedule::Plans::open(&profile, &mut core).ok()
    } else {
        None
    };
    let mut last_rss_tick = Instant::now();
    let mut archives = (scope.key() == "dev").then(|| archives::Archives::new(&profile));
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
                let body = match req.command {
                    Command::QueueEdit(change) if scope.key() == "dev" => {
                        queue_order::apply(&profile, &mut core, change)
                    }
                    Command::QueuePlanRead(name) => plans
                        .as_ref()
                        .map_or_else(|| fail("queue-plan-unavailable"), |p| p.read(&name, &core)),
                    Command::QueuePlanSave(entry) => plans.as_mut().map_or_else(
                        || fail("queue-plan-unavailable"),
                        |p| p.save(entry, &mut core),
                    ),
                    Command::RssAutomation(change) => rss
                        .as_mut()
                        .map_or_else(|| fail("rss-store"), |r| r.set_automation(change)),
                    Command::RssSnapshot => rss
                        .as_ref()
                        .map_or_else(|| fail("rss-store"), rss_jobs::Rss::snapshot),
                    Command::RssSubscribe(link) => rss
                        .as_mut()
                        .map_or_else(|| fail("rss-store"), |r| r.subscribe(&link)),
                    Command::RssRefresh(id) => rss
                        .as_mut()
                        .map_or_else(|| fail("rss-store"), |r| r.refresh(id, &core)),
                    Command::RssRemove(id) => rss
                        .as_mut()
                        .map_or_else(|| fail("rss-store"), |r| r.remove(id)),
                    Command::RssSaveRule(rule) => rss
                        .as_mut()
                        .map_or_else(|| fail("rss-store"), |r| r.rule(rule)),
                    Command::RssCancel => {
                        if let Some(r) = &mut rss {
                            r.cancel();
                        }
                        json!({"saved":true})
                    }
                    Command::ArchiveStart(id) => archives
                        .as_mut()
                        .map_or_else(|| fail("archive-unavailable"), |a| a.start(id, &core)),
                    Command::ArchiveStatus => archives
                        .as_ref()
                        .map_or_else(|| fail("archive-unavailable"), archives::Archives::status),
                    Command::ArchiveCancel(id) => archives
                        .as_mut()
                        .map_or_else(|| fail("archive-unavailable"), |a| a.cancel(id)),
                    Command::MediaToolsStatus => media
                        .as_ref()
                        .map_or_else(|| fail("invalid-sequence"), media_tools::MediaTools::status),
                    Command::MediaToolPrepare(tool) => media
                        .as_mut()
                        .map_or_else(|| fail("invalid-sequence"), |m| m.install(tool, &core)),
                    Command::MediaToolCancel => {
                        if let Some(m) = &mut media {
                            m.stop();
                        }
                        json!({"state":"cancelled"})
                    }
                    other => run_command(
                        &mut core,
                        &profile,
                        scope,
                        &mut torrent,
                        &mut media_jobs,
                        other,
                    ),
                };
                if let Err(e) = wire::write(&mut out, &unit(body), wire::REPLY_LIMIT) {
                    break Err(e.into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        core.poll_items();
        if let Some(r) = &mut rss
            && r.tick()
                .and_then(|_| {
                    r.capture_result(|bytes| torrent.as_mut().is_some_and(|t| t.queue_rss(bytes)))
                })
                .is_err()
        {
            // An RSS state write must not stop an ordinary file transfer or rewrite bad data.
            rss = None;
        }
        if last_rss_tick.elapsed() >= Duration::from_secs(15) {
            last_rss_tick = Instant::now();
            if let Some(r) = &mut rss {
                r.timed_refresh(&core);
                if torrent.is_some() && r.timed_capture(&core).is_err() {
                    rss = None;
                }
            }
        }
        if let Some(a) = &mut archives {
            a.tick();
        }
        if let Some(m) = &mut media_jobs {
            if m.poll().is_err() {
                break Err("owned media store could not be saved".into());
            }
        }
        if let Some(m) = &mut media {
            m.tick();
        }
        if let Some(service) = &mut torrent {
            service.tick();
            if torrent_saved.elapsed() >= Duration::from_secs(1) {
                if service.flush_if_dirty().is_err() {
                    break Err("owned torrent store could not be saved".into());
                }
                torrent_saved = Instant::now();
            }
        }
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
    if let Some(a) = &mut archives {
        a.stop();
    }
    if let Some(r) = &mut rss {
        r.cancel();
    }
    if let Some(m) = &mut media_jobs {
        m.stop();
    }
    if let Some(m) = &mut media {
        m.stop();
    }
    if let Some(service) = &mut torrent {
        service.stop_all();
    }
    // Let actual workers settle before exiting, rather than abandoning resumed state.
    let finish = Instant::now() + Duration::from_secs(3);
    while (core.items.iter().any(|i| i.live.is_some())
        || torrent.as_ref().is_some_and(torrents::Torrents::running)
        || media.as_ref().is_some_and(media_tools::MediaTools::busy)
        || archives.as_ref().is_some_and(archives::Archives::busy))
        && Instant::now() < finish
    {
        core.poll_items();
        if let Some(m) = &mut media {
            m.tick();
        }
        if let Some(service) = &mut torrent {
            service.tick();
        }
        if let Some(a) = &mut archives {
            a.tick();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved = profile.save(&core);
    let torrent_saved = torrent
        .as_mut()
        .map_or(Ok(()), torrents::Torrents::flush_if_dirty);
    let settled = !core.items.iter().any(|item| item.live.is_some())
        && !torrent.as_ref().is_some_and(torrents::Torrents::running)
        && !media.as_ref().is_some_and(media_tools::MediaTools::busy)
        && !archives.as_ref().is_some_and(archives::Archives::busy);
    rt.shutdown_timeout(Duration::from_secs(2));
    result?;
    saved?;
    torrent_saved?;
    if !settled {
        return Err("owned worker shutdown timed out".into());
    }
    Ok(())
}
fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--fucha-owned-media-worker")])
    {
        return media_jobs::worker().map_or(ExitCode::FAILURE, |_| ExitCode::SUCCESS);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Fucha owned service stopped");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[test]
    fn accepts_only_valid_typed_proxy_and_limits() {
        for url in [
            "http://host:8080",
            "https://host",
            "socks5://host:1080",
            "socks5h://[::1]:1080",
        ] {
            assert!(
                validated_transfers(TransferSettings {
                    proxy: ProxyMode::Manual(url.into()),
                    ..Default::default()
                })
                .is_some()
            );
        }
        for url in [
            "host:80",
            "http://user:pw@host:80",
            "http://host/pac",
            "http://host?pc=1",
            "http://host#f",
            "http://host:0",
            "ftp://host:80",
            "socks5://host",
            "http:// host:80",
        ] {
            assert!(
                validated_transfers(TransferSettings {
                    proxy: ProxyMode::Manual(url.into()),
                    ..Default::default()
                })
                .is_none()
            );
        }
        assert!(
            validated_transfers(TransferSettings {
                connections: 33,
                ..Default::default()
            })
            .is_none()
        );
        assert!(
            validated_transfers(TransferSettings {
                total_kib: Some(0),
                ..Default::default()
            })
            .is_none()
        );
    }
}

#[cfg(test)]
mod owned_file_tests {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    const BODY: usize = 128 * 1024;

    fn body(seed: u8) -> Vec<u8> {
        (0..BODY)
            .map(|index| seed.wrapping_add((index % 251) as u8))
            .collect()
    }

    struct HttpFixture {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl HttpFixture {
        fn start() -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let flag = stop.clone();
            let thread = thread::spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = serve(stream);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                stop,
                thread: Some(thread),
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.addr)
        }
    }

    impl Drop for HttpFixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn serve(mut stream: TcpStream) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut request = Vec::new();
        let mut buf = [0_u8; 1024];
        loop {
            let read = stream.read(&mut buf)?;
            if read == 0 {
                return Ok(());
            }
            request.extend_from_slice(&buf[..read]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") || request.len() > 16 * 1024 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&request);
        let mut lines = text.split("\r\n");
        let Some(line) = lines.next() else {
            return Ok(());
        };
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("/");
        if method != "GET" && method != "HEAD" {
            stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        }
        let range = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("range")
                .then(|| value.trim().to_owned())
        });
        let payload = if path == "/default-task.bin" {
            body(17)
        } else if path == "/oneoff-task.bin" || path == "/queued-task.bin" {
            body(43)
        } else {
            stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return Ok(());
        };
        let total = payload.len();
        let (status, start, end) = if let Some(range) = range {
            let Some(spec) = range.strip_prefix("bytes=") else {
                stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            };
            let Some((start, end)) = spec.split_once('-') else {
                stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            };
            let start = start.parse::<usize>().unwrap_or(0);
            let end = end
                .parse::<usize>()
                .unwrap_or(total.saturating_sub(1))
                .min(total.saturating_sub(1));
            if start >= total || start > end {
                stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            }
            ("206 Partial Content", start, end)
        } else {
            ("200 OK", 0, total.saturating_sub(1))
        };
        let length = end - start + 1;
        let mut headers = format!(
            "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\nETag: \"owned-fixture-v1\"\r\nConnection: close\r\n"
        );
        if status.starts_with("206") {
            headers.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
        }
        headers.push_str("\r\n");
        stream.write_all(headers.as_bytes())?;
        if method == "GET" {
            stream.write_all(&payload[start..=end])?;
        }
        Ok(())
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    }

    fn add(
        core: &mut Core,
        profile: &Profile,
        url: &str,
        name: &str,
        dir: &str,
        later: bool,
    ) -> Value {
        let mut torrent = None;
        let mut media = None;
        run_command(
            core,
            profile,
            Scope::Owned,
            &mut torrent,
            &mut media,
            Command::Add(wire::Add {
                url: url.into(),
                name: Some(name.into()),
                dir: dir.into(),
                category: None,
                later,
            }),
        )
    }

    fn act(core: &mut Core, profile: &Profile, verb: &str, ids: Vec<u64>) -> Value {
        let mut torrent = None;
        let mut media = None;
        run_command(
            core,
            profile,
            Scope::Owned,
            &mut torrent,
            &mut media,
            Command::Act(wire::Act {
                verb: verb.into(),
                ids,
            }),
        )
    }

    fn resolve(core: &mut Core, profile: &Profile, id: u64, target: wire::LocationTarget) -> Value {
        let mut torrent = None;
        let mut media = None;
        run_command(
            core,
            profile,
            Scope::Owned,
            &mut torrent,
            &mut media,
            Command::ResolveDownload(wire::ResolveDownload { id, target }),
        )
    }

    fn wait_complete(core: &mut Core, ids: &[u64]) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            core.poll_items();
            let done = ids.iter().all(|id| {
                core.item(*id)
                    .is_some_and(|item| item.status == Status::Complete)
            });
            if done {
                return;
            }
            if let Some(item) = core
                .items
                .iter()
                .find(|item| ids.contains(&item.id) && item.status == Status::Error)
            {
                panic!("fixture task {} failed: {:?}", item.id, item.error);
            }
            assert!(
                Instant::now() < deadline,
                "fixture download timed out: {:?}",
                core.items
                    .iter()
                    .map(|item| (item.id, item.status, item.downloaded, item.error.clone()))
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn item_dest(core: &Core, id: u64) -> PathBuf {
        core.items
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .dest
            .clone()
    }

    #[test]
    fn isolated_http_custom_dirs_restart_locate_and_safe_delete() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let custom_default = base.join("custom default");
        let oneoff = base.join("one off");
        fs::create_dir_all(&custom_default).unwrap();
        fs::create_dir_all(&oneoff).unwrap();
        let fixture = HttpFixture::start();
        let rt = runtime();

        let profile = Profile::test_owned(&base).unwrap();
        let mut core = make_core(rt.handle().clone(), profile.downloads.clone());
        apply_transfers(&mut core, &TransferSettings::default());
        profile.restore(&mut core).unwrap();

        let mut torrent = None;
        let mut media = None;
        let saved = run_command(
            &mut core,
            &profile,
            Scope::Owned,
            &mut torrent,
            &mut media,
            Command::SaveDownloadSettings(wire::DownloadSettings {
                default_dir: custom_default.to_string_lossy().into_owned(),
            }),
        );
        assert_eq!(
            saved,
            json!({"default_dir": files::display_path(&custom_default)})
        );

        assert_eq!(
            add(
                &mut core,
                &profile,
                &fixture.url("/default-task.bin"),
                "default-task.bin",
                "",
                false,
            ),
            json!("ok")
        );
        assert_eq!(
            add(
                &mut core,
                &profile,
                &fixture.url("/oneoff-task.bin"),
                "oneoff-task.bin",
                &oneoff.to_string_lossy(),
                false,
            ),
            json!("ok")
        );
        assert_eq!(
            add(
                &mut core,
                &profile,
                &fixture.url("/queued-task.bin"),
                "queued-task.bin",
                &oneoff.to_string_lossy(),
                true,
            ),
            json!("ok")
        );
        assert_eq!(
            files::path_key(&item_dest(&core, 1)),
            files::path_key(&custom_default.join("default-task.bin"))
        );
        assert_eq!(
            files::path_key(&item_dest(&core, 2)),
            files::path_key(&oneoff.join("oneoff-task.bin"))
        );
        assert_eq!(
            files::path_key(&item_dest(&core, 3)),
            files::path_key(&oneoff.join("queued-task.bin"))
        );

        wait_complete(&mut core, &[1, 2]);
        profile.save(&core).unwrap();
        core.dirty = false;
        let default_id = profile.identity(1).expect("default file identity");
        let oneoff_id = profile.identity(2).expect("one-off file identity");
        assert_eq!(
            fs::read(&custom_default.join("default-task.bin")).unwrap(),
            body(17)
        );
        assert_eq!(fs::read(&oneoff.join("oneoff-task.bin")).unwrap(), body(43));

        drop(profile);
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = make_core(rt.handle().clone(), reopened.downloads.clone());
        apply_transfers(&mut restored, &TransferSettings::default());
        reopened.restore(&mut restored).unwrap();
        assert_eq!(
            files::path_key(&reopened.resolve_download_dir("").unwrap()),
            files::path_key(&custom_default)
        );
        assert_eq!(reopened.identity(1), Some(default_id.clone()));
        assert_eq!(reopened.identity(2), Some(oneoff_id));
        assert_eq!(
            files::path_key(&item_dest(&restored, 1)),
            files::path_key(&custom_default.join("default-task.bin"))
        );
        assert_eq!(
            files::path_key(&item_dest(&restored, 2)),
            files::path_key(&oneoff.join("oneoff-task.bin"))
        );
        assert_eq!(
            files::path_key(&item_dest(&restored, 3)),
            files::path_key(&oneoff.join("queued-task.bin"))
        );
        assert_eq!(restored.item(3).unwrap().status, Status::Queued);
        assert!(restored.item(3).unwrap().last_try.is_none());

        let open = resolve(&mut restored, &reopened, 1, wire::LocationTarget::Open);
        assert_eq!(
            files::path_key(Path::new(open["path"].as_str().unwrap())),
            files::path_key(&custom_default.join("default-task.bin"))
        );
        assert_eq!(open["directory"], false);
        let reveal = resolve(&mut restored, &reopened, 2, wire::LocationTarget::Reveal);
        assert_eq!(
            files::path_key(Path::new(reveal["path"].as_str().unwrap())),
            files::path_key(&oneoff.join("oneoff-task.bin"))
        );
        assert_eq!(reveal["directory"], false);

        // A queued task never started this session owns no sidecars, even in a custom
        // folder. Same-named ordinary files must survive removing its record.
        let queued_part = mdm_engine::naming::part_path(&oneoff.join("queued-task.bin"));
        let queued_state = mdm_engine::state::state_path(&oneoff.join("queued-task.bin"));
        fs::write(&queued_part, b"ordinary part").unwrap();
        fs::write(&queued_state, b"ordinary state").unwrap();
        let removed = act(&mut restored, &reopened, "remove", vec![3]);
        assert_eq!(removed, json!({"done":[3],"skipped":[]}));
        assert_eq!(queued_part.exists(), true);
        assert_eq!(queued_state.exists(), true);
        assert!(restored.item(3).is_none());

        // Completed, verified default-directory file is deleted.
        let deleted = act(&mut restored, &reopened, "delete", vec![1]);
        assert_eq!(deleted, json!({"done":[1],"skipped":[]}));
        assert!(!custom_default.join("default-task.bin").exists());
        assert!(restored.item(1).is_none());

        // Replacing the one-off task's file prevents deletion and preserves both the record and
        // the replacement. Restoring the original inode lets the verified delete proceed.
        let oneoff_file = oneoff.join("oneoff-task.bin");
        let kept = oneoff.join("original-kept.bin");
        fs::rename(&oneoff_file, &kept).unwrap();
        fs::write(&oneoff_file, vec![b'X'; BODY]).unwrap();
        let refused = act(&mut restored, &reopened, "delete", vec![2]);
        assert_eq!(
            refused,
            json!({"done":[],"skipped":[{"id":2,"why":"file-changed"}]})
        );
        assert_eq!(fs::read(&oneoff_file).unwrap(), vec![b'X'; BODY]);
        assert!(restored.item(2).is_some());
        fs::remove_file(&oneoff_file).unwrap();
        fs::rename(&kept, &oneoff_file).unwrap();
        let deleted = act(&mut restored, &reopened, "delete", vec![2]);
        assert_eq!(deleted, json!({"done":[2],"skipped":[]}));
        assert!(!oneoff_file.exists());

        drop(reopened);
        let final_profile = Profile::test_owned(&base).unwrap();
        let mut final_core = make_core(rt.handle().clone(), final_profile.downloads.clone());
        final_profile.restore(&mut final_core).unwrap();
        assert!(final_core.items.is_empty());
        assert_eq!(
            files::path_key(&final_profile.resolve_download_dir("").unwrap()),
            files::path_key(&custom_default)
        );
    }
}
