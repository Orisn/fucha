//! Fucha-owned file runtime backed by the vendored MDM Core.
//! No MDM discovery, import, browser registration, legacy app, or listener.
#![forbid(unsafe_code)]
#[path = "owned_runtime/archives.rs"]
mod archives;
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
    path::{Component, Path, PathBuf},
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
        Command::Snapshot => serde_json::from_str(&core.list_answer(false, None))
            .unwrap_or_else(|_| fail("internal")),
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
    let read_only = matches!(request, Command::Snapshot | Command::TransferSettings);
    if matches!(request, Command::SaveTransferSettings(_)) {
        // This command owns its own durable transaction; do not misreport a queue save as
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
