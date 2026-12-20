//! The owned torrent task ledger is separate from the plain-file v1 manifest. Older
//! standalone pairs ignore it and cannot alias its ID range. No session opens at boot.
use super::{Profile, wire};
use mdm_engine::verify::sha256_hex;
use mdm_torrent::{OwnedTorrents, Phase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    sync::mpsc::{self, TryRecvError},
    time::Duration,
};
use tokio::{runtime::Handle, sync::oneshot};

const LIMIT: usize = 64;
const MAX_FILES: usize = 256;
const MAX_STATE: u64 = 512 * 1024;
const LEDGER: &str = "torrent-tasks-v1.json";

fn reject() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn safe_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn magnet_source(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "magnet" || !parsed.path().is_empty() {
        return None;
    }
    let mut hash = None;
    let mut trackers = Vec::new();
    let mut name = None;
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "xt" if value.starts_with("urn:btih:") => {
                let v = value.strip_prefix("urn:btih:")?;
                let normalized = if v.len() == 40 {
                    let v = v.to_ascii_lowercase();
                    if !safe_hex(&v, 40) {
                        return None;
                    }
                    v
                } else if v.len() == 32 {
                    let mut value: u16 = 0;
                    let mut available = 0u8;
                    let mut hex = String::with_capacity(40);
                    use std::fmt::Write as _;
                    for c in v.bytes().map(|b| b.to_ascii_uppercase()) {
                        let chunk = match c {
                            b'A'..=b'Z' => c - b'A',
                            b'2'..=b'7' => c - b'2' + 26,
                            _ => return None,
                        };
                        value = (value << 5) | u16::from(chunk);
                        available += 5;
                        if available >= 8 {
                            available -= 8;
                            write!(&mut hex, "{:02x}", ((value >> available) & 0xff) as u8).ok()?;
                            value &= (1 << available) - 1;
                        }
                    }
                    hex
                } else {
                    return None;
                };
                if hash.replace(normalized).is_some() {
                    return None;
                }
            }
            "dn" if name.is_none() => {
                name = Some(
                    value
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(160)
                        .collect::<String>(),
                );
            }
            "tr" if trackers.len() < 24 && value.len() <= 1000 => {
                let Ok(uri) = url::Url::parse(&value) else {
                    continue;
                };
                if matches!(uri.scheme(), "http" | "https" | "udp")
                    && uri.has_host()
                    && uri.username().is_empty()
                    && uri.password().is_none()
                    && uri.fragment().is_none()
                {
                    trackers.push(uri);
                }
            }
            // Never pass range expansion, sources, peer hints or automatic file selection
            // from the opaque magnet. The user chooses files after reviewing metadata.
            _ => {}
        }
    }
    let hash = hash?;
    let mut link = url::Url::parse("magnet:?").ok()?;
    link.query_pairs_mut()
        .append_pair("xt", &format!("urn:btih:{hash}"));
    if let Some(n) = name {
        link.query_pairs_mut().append_pair("dn", &n);
    }
    for t in trackers {
        link.query_pairs_mut().append_pair("tr", t.as_str());
    }
    (link.as_str().len() <= 8192).then(|| (link.into(), hash))
}

fn proxy_for(core: &super::Core) -> Result<Option<String>, &'static str> {
    match core.settings.proxy() {
        mdm_engine::Proxy::None => Ok(None),
        mdm_engine::Proxy::Manual {
            url, login: None, ..
        } if url.starts_with("socks5://") || url.starts_with("socks5h://") => Ok(Some(url)),
        _ => Err("BT 只支持显式直连或 SOCKS5，不会绕过普通代理"),
    }
}

fn can_select(preview: &wire::TorrentPreview, selected: &[u32]) -> bool {
    let picked: HashSet<_> = selected.iter().copied().collect();
    !picked.is_empty()
        && picked.len() == selected.len()
        && picked
            .iter()
            .all(|i| preview.files.iter().any(|entry| entry.index == *i))
}
fn review_bytes(data: &[u8]) -> io::Result<wire::TorrentPreview> {
    let files = mdm_torrent::files_from_bytes(data).map_err(|_| reject())?;
    if files.len() > MAX_FILES {
        return Err(reject());
    }
    let link = url::Url::parse(&mdm_torrent::magnet_link(data).ok_or_else(reject)?)
        .map_err(|_| reject())?;
    let hash = link
        .query_pairs()
        .find(|(k, _)| k == "xt")
        .and_then(|(_, v)| v.strip_prefix("urn:btih:").map(str::to_owned))
        .filter(|s| safe_hex(s, 40))
        .ok_or_else(reject)?;
    let name: String = link
        .query_pairs()
        .find(|(k, _)| k == "dn")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| hash.clone())
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let mut out = wire::TorrentPreview {
        sha256: sha256_hex(data),
        hash,
        name,
        files: Vec::new(),
    };
    for (index, file) in files.into_iter().enumerate().filter(|(_, p)| !p.padding) {
        let display = file.path.to_str().ok_or_else(reject)?;
        if display.len() > 1000 || display.chars().any(char::is_control) {
            return Err(reject());
        }
        out.files.push(wire::TorrentFile {
            index: index as u32,
            name: display.to_owned(),
            bytes: file.size,
        });
    }
    if out.files.is_empty() {
        return Err(reject());
    }
    if out.name.is_empty() {
        out.name = out.hash.clone();
    }
    Ok(out)
}
fn read_torrent_choice(raw: &str) -> io::Result<Vec<u8>> {
    if raw.len() > 1400 {
        return Err(reject());
    }
    let path = Path::new(raw);
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("torrent"))
    {
        return Err(reject());
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    {
        return Err(reject()); // no UNC/device paths
    }
    // This is the file explicitly picked in the UI. Don't follow individual links or
    // authorize a hidden path. Reject any path whose canonical spelling differs.
    let canonical = path.canonicalize()?;
    #[cfg(windows)]
    let same = canonical
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .is_some_and(|s| path.to_str().is_some_and(|p| p.eq_ignore_ascii_case(s)));
    #[cfg(not(windows))]
    let same = path == canonical;
    if !same || super::profile::regular_or_missing(path)?.is_none() {
        return Err(reject());
    }
    mdm_torrent::read_file(path)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredStatus {
    Waiting,
    Paused,
    Complete,
    Problem,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: u64,
    hash: String,
    sha256: String,
    name: String,
    selected: Vec<u32>,
    size: u64,
    downloaded: u64,
    status: StoredStatus,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    next_id: u64,
    rows: Vec<Row>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            version: 1,
            next_id: wire::TORRENT_FIRST,
            rows: vec![],
        }
    }
}

enum Event {
    Progress { done: u64, total: u64, speed: u64 },
    Paused,
    Complete,
    Problem,
}
struct Active {
    stop: Option<oneshot::Sender<()>>,
    receive: mpsc::Receiver<Event>,
    speed: u64,
}
enum LookupEvent {
    Resolved {
        bytes: Vec<u8>,
        preview: wire::TorrentPreview,
    },
    Failed,
    Cancelled,
}
struct LookupWork {
    stop: Option<oneshot::Sender<()>>,
    receive: mpsc::Receiver<LookupEvent>,
}
enum Lookup {
    Idle,
    Pending(LookupWork),
    Ready {
        bytes: Vec<u8>,
        preview: wire::TorrentPreview,
        at: std::time::Instant,
    },
    Error,
}
pub(super) struct Torrents {
    state: State,
    shelf: PathBuf,
    output: PathBuf,
    active: BTreeMap<u64, Active>,
    lookup: Lookup,
    lookup_id: u64,
    last_lookup_id: u64,
    dirty: bool,
}

fn validate_state(s: &State) -> bool {
    let mut ids = HashSet::new();
    let mut hashes = HashSet::new();
    s.version == 1
        && s.rows.len() <= LIMIT
        && s.next_id >= wire::TORRENT_FIRST
        && s.next_id < wire::TORRENT_END
        && s.rows.iter().all(|r| {
            (wire::TORRENT_FIRST..s.next_id).contains(&r.id)
                && ids.insert(r.id)
                && safe_hex(&r.hash, 40)
                && hashes.insert(r.hash.as_str())
                && safe_hex(&r.sha256, 64)
                && !r.name.is_empty()
                && r.name.chars().count() <= 160
                && r.name.chars().all(|c| !c.is_control())
                && !r.selected.is_empty()
                && r.selected.len() <= MAX_FILES
                && r.selected.iter().all(|i| (*i as usize) < MAX_FILES)
                && r.selected.iter().copied().collect::<HashSet<_>>().len() == r.selected.len()
                && r.downloaded <= r.size
        })
}
fn replace_safe(path: &Path, data: &[u8]) -> io::Result<()> {
    super::profile::regular_or_missing(path)?;
    mdm_ipc::private_write(path, data)
}
impl Torrents {
    pub(super) fn open(profile: &Profile) -> io::Result<Self> {
        let shelf = super::profile::own_dir(&profile.data, "torrent-jobs-v1")?;
        let ledger = shelf.join(LEDGER);
        let state = if super::profile::regular_or_missing(&ledger)?.is_some() {
            use std::io::Read as _;
            let mut data = Vec::new();
            fs::File::open(ledger)?
                .take(MAX_STATE + 1)
                .read_to_end(&mut data)?;
            if data.len() as u64 > MAX_STATE {
                return Err(reject());
            }
            serde_json::from_slice(&data).map_err(|_| reject())?
        } else {
            State::default()
        };
        if !validate_state(&state) {
            return Err(reject());
        }
        Ok(Self {
            state,
            shelf,
            output: profile.downloads.clone(),
            active: BTreeMap::new(),
            lookup: Lookup::Idle,
            lookup_id: 0,
            last_lookup_id: 0,
            dirty: false,
        })
    }
    fn save(&mut self) -> io::Result<()> {
        if self.shelf.canonicalize()? != self.shelf {
            return Err(reject());
        }
        let bytes = serde_json::to_vec(&self.state).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_STATE {
            return Err(reject());
        }
        replace_safe(&self.shelf.join(LEDGER), &bytes)?;
        self.dirty = false;
        Ok(())
    }

    pub(super) fn inspect(&self, path: &str) -> Value {
        read_torrent_choice(path)
            .and_then(|b| review_bytes(&b))
            .ok()
            .and_then(|m| serde_json::to_value(m).ok())
            .unwrap_or_else(|| super::fail("torrent-file-refused"))
    }
    pub(super) fn add(&mut self, req: wire::TorrentAdd) -> Value {
        let prepared = read_torrent_choice(&req.path)
            .and_then(|bytes| review_bytes(&bytes).map(|meta| (bytes, meta)));
        let Ok((bytes, meta)) = prepared else {
            return super::fail("torrent-input-changed");
        };
        self.save_prepared(
            bytes,
            meta,
            wire::TorrentSelection {
                sha256: req.sha256,
                selected: req.selected,
            },
        )
    }

    /// Called only after an approved RSS same-origin metadata fetch. The payload is
    /// neither scheduled nor started. The normal list Start action remains mandatory.
    pub(super) fn queue_rss(&mut self, bytes: Vec<u8>) -> bool {
        let Ok(meta) = review_bytes(&bytes) else {
            return false;
        };
        let safe_size = meta
            .files
            .iter()
            .try_fold(0u64, |n, f| n.checked_add(f.bytes))
            .is_some_and(|n| n > 0 && n <= (50u64 << 30));
        if !safe_size {
            return false;
        }
        let request = wire::TorrentSelection {
            sha256: meta.sha256.clone(),
            selected: meta.files.iter().map(|f| f.index).collect(),
        };
        let result = self.save_prepared(bytes, meta, request);
        result["id"]
            .as_u64()
            .is_some_and(|id| (wire::TORRENT_FIRST..wire::TORRENT_END).contains(&id))
    }

    fn save_prepared(
        &mut self,
        data: Vec<u8>,
        meta: wire::TorrentPreview,
        request: wire::TorrentSelection,
    ) -> Value {
        if meta.sha256 != request.sha256 || !can_select(&meta, &request.selected) {
            return super::fail("torrent-input-changed");
        }
        let Some(size) = meta
            .files
            .iter()
            .filter(|f| request.selected.contains(&f.index))
            .try_fold(0u64, |a, f| a.checked_add(f.bytes))
        else {
            return super::fail("torrent-input-changed");
        };
        if self.state.rows.len() >= LIMIT || self.state.next_id + 1 >= wire::TORRENT_END {
            return super::fail("torrent-list-limit");
        }
        if self.state.rows.iter().any(|i| i.hash == meta.hash) {
            return super::fail("torrent-duplicate");
        }
        let path = self.shelf.join(format!("{}.torrent", meta.hash));
        let existed = match super::profile::regular_or_missing(&path) {
            Ok(None) => false,
            Ok(Some(_)) => match mdm_torrent::read_file(&path) {
                Ok(found) if found == data => true,
                _ => return super::fail("torrent-metadata-conflict"),
            },
            Err(_) => return super::fail("torrent-not-saved"),
        };
        if !existed {
            let create = (|| -> io::Result<()> {
                let mut dst = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                if let Err(error) = dst.write_all(&data).and_then(|_| dst.sync_all()) {
                    drop(dst);
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                Ok(())
            })();
            if create.is_err() {
                return super::fail("torrent-not-saved");
            }
        }
        let id = self.state.next_id;
        self.state.rows.push(Row {
            id,
            hash: meta.hash,
            sha256: meta.sha256,
            name: meta.name,
            selected: request.selected,
            size,
            downloaded: 0,
            status: StoredStatus::Waiting,
        });
        self.state.next_id += 1;
        if self.save().is_err() {
            self.state.rows.pop();
            self.state.next_id = id;
            if !existed {
                let _ = fs::remove_file(path);
            }
            return super::fail("torrent-not-saved");
        }
        json!({"id":id})
    }

    pub(super) fn magnet_start(&mut self, req: wire::MagnetRequest, core: &super::Core) -> Value {
        if req.nonce == 0 || req.nonce <= self.last_lookup_id {
            return super::fail("magnet-cancelled");
        }
        if !self.active.is_empty() || matches!(self.lookup, Lookup::Pending(_)) {
            return super::fail("torrent-busy");
        }
        let Some((link, hash)) = magnet_source(&req.link) else {
            return super::fail("magnet-invalid");
        };
        let Ok(proxy) = proxy_for(core) else {
            return super::fail("torrent-proxy");
        };
        let Ok(dir) = super::profile::own_dir(&self.shelf, "metadata-lookup") else {
            return super::fail("torrent-not-saved");
        };
        let downloads = self.output.clone();
        let (stop, mut cancel) = oneshot::channel();
        let (send, receive) = mpsc::sync_channel(1);
        core.rt.spawn(async move {
            let Ok(session) = OwnedTorrents::start(dir, downloads, proxy).await else {
                let _ = send.send(LookupEvent::Failed);
                return;
            };
            let result = tokio::select! {
                biased;
                _ = &mut cancel => LookupEvent::Cancelled,
                response = session.magnet_metadata(&link, Duration::from_secs(30)) => {
                    response.ok().and_then(|result| {
                        let bytes = result.torrent;
                        if bytes.len() as u64 > mdm_torrent::MAX_TORRENT_FILE { return None; }
                        let preview = review_bytes(&bytes).ok()?;
                        if preview.hash != hash { return None; }
                        Some(LookupEvent::Resolved { bytes, preview })
                    }).unwrap_or(LookupEvent::Failed)
                }
            };
            session.stop().await;
            let _ = send.send(result);
        });
        self.lookup_id = req.nonce;
        self.last_lookup_id = req.nonce;
        self.lookup = Lookup::Pending(LookupWork {
            stop: Some(stop),
            receive,
        });
        json!({"state":"pending"})
    }

    pub(super) fn remote_start(&mut self, req: wire::MagnetRequest, core: &super::Core) -> Value {
        if req.nonce == 0 || req.nonce <= self.last_lookup_id {
            return super::fail("magnet-cancelled");
        }
        if !self.active.is_empty() || matches!(self.lookup, Lookup::Pending(_)) {
            return super::fail("torrent-busy");
        }
        if !super::media_tools::direct_route(core) {
            return super::fail("torrent-remote-direct");
        }
        let Some(url) = mdm_tools::owned_media::public_page(&req.link)
            .filter(|u| u.path().to_ascii_lowercase().ends_with(".torrent"))
        else {
            return super::fail("torrent-remote-address");
        };
        let (stop, mut cancel) = oneshot::channel();
        let (send, receive) = mpsc::sync_channel(1);
        core.rt.spawn(async move {
            let result=tokio::select! {
                biased;
                _=&mut cancel=>LookupEvent::Cancelled,
                got=super::rss_jobs::fetch(url,mdm_torrent::MAX_TORRENT_FILE)=> {
                    got.ok().and_then(|bytes|Some(LookupEvent::Resolved{preview:review_bytes(&bytes).ok()?,bytes}))
                        .unwrap_or(LookupEvent::Failed)
                }
            };
            let _=send.send(result);
        });
        self.lookup_id = req.nonce;
        self.last_lookup_id = req.nonce;
        self.lookup = Lookup::Pending(LookupWork {
            stop: Some(stop),
            receive,
        });
        json!({"state":"pending"})
    }
    pub(super) fn magnet_status(&self, nonce: u64) -> Value {
        if nonce != self.lookup_id {
            return json!({"state":"idle"});
        }
        match &self.lookup {
            Lookup::Idle => json!({"state":"idle"}),
            Lookup::Pending(_) => json!({"state":"pending"}),
            Lookup::Error => super::fail("magnet-not-ready"),
            Lookup::Ready { preview, at, .. } if at.elapsed() < Duration::from_secs(300) => {
                json!({"state":"ready", "preview":preview})
            }
            Lookup::Ready { .. } => super::fail("magnet-expired"),
        }
    }

    pub(super) fn cancel_magnet(&mut self, nonce: u64) -> Value {
        self.last_lookup_id = self.last_lookup_id.max(nonce);
        if nonce != self.lookup_id {
            return json!({"state":"cancelled"});
        }
        if let Lookup::Pending(work) = &mut self.lookup {
            if let Some(sender) = work.stop.take() {
                let _ = sender.send(());
            }
        } else {
            self.lookup = Lookup::Idle;
        }
        json!({"state":"cancelled"})
    }

    pub(super) fn save_magnet(&mut self, request: wire::MagnetSelection) -> Value {
        if request.nonce != self.lookup_id {
            return super::fail("magnet-expired");
        }
        let Lookup::Ready { bytes, preview, at } = &self.lookup else {
            return super::fail("magnet-expired");
        };
        if at.elapsed() >= Duration::from_secs(300) {
            return super::fail("magnet-expired");
        }
        let result = self.save_prepared(bytes.clone(), preview.clone(), request.selected);
        if result.get("id").is_some() {
            self.lookup = Lookup::Idle;
        }
        result
    }

    fn retry_inputs(&self, row: &Row) -> io::Result<(Vec<u8>, PathBuf, bool)> {
        let data_file = self.shelf.join(format!("{}.torrent", row.hash));
        if super::profile::regular_or_missing(&data_file)?.is_none() {
            return Err(reject());
        }
        let bytes = mdm_torrent::read_file(&data_file)?;
        let preview = review_bytes(&bytes)?;
        if preview.sha256 != row.sha256
            || preview.hash != row.hash
            || !can_select(&preview, &row.selected)
        {
            return Err(reject());
        }
        let state = super::profile::own_dir(&self.shelf, &format!("task-{}", row.id))?;
        let destination = self.output.join("torrents").join(&row.hash);
        // The engine independently verifies the full ownership seal; existence alone
        // never authorizes the low-level engine to write into this folder.
        let resume = match fs::symlink_metadata(destination) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        Ok((bytes, state, resume))
    }

    pub(super) fn act(
        &mut self,
        id: u64,
        verb: &str,
        core: &super::Core,
    ) -> Result<(), &'static str> {
        let idx = self
            .state
            .rows
            .iter()
            .position(|r| r.id == id)
            .ok_or("种子任务已不存在")?;
        match verb {
            "start" => {
                if self.active.contains_key(&id) {
                    return Err("种子任务正在运行");
                }
                if !self.active.is_empty() || matches!(self.lookup, Lookup::Pending(_)) {
                    return Err("先暂停当前种子或取消磁链解析；本版一次运行一个 BT 操作");
                }
                if self.state.rows[idx].status == StoredStatus::Complete {
                    return Err("种子任务已完成");
                }
                let proxy = proxy_for(core)?;
                let row = self.state.rows[idx].clone();
                let (bytes, folder, resume) = self
                    .retry_inputs(&row)
                    .map_err(|_| "种子源文件已改变或无法安全读取")?;
                let old = row.status;
                self.state.rows[idx].status = StoredStatus::Paused; // crash never auto-starts
                if self.save().is_err() {
                    self.state.rows[idx].status = old;
                    return Err("无法保存任务状态，未连接 BT 网络");
                }
                let (stop, stop_rx) = oneshot::channel();
                let (send, receive) = mpsc::sync_channel(8);
                spawn(
                    core.rt.clone(),
                    Run {
                        bytes,
                        folder,
                        downloads: self.output.clone(),
                        row,
                        proxy,
                        resume,
                        rate: core.global.get(),
                    },
                    stop_rx,
                    send,
                );
                self.active.insert(
                    id,
                    Active {
                        stop: Some(stop),
                        receive,
                        speed: 0,
                    },
                );
                Ok(())
            }
            "pause" => {
                let active = self.active.get_mut(&id).ok_or("种子任务未运行")?;
                let stop = active.stop.take().ok_or("正在暂停种子任务")?;
                let _ = stop.send(());
                Ok(())
            }
            "remove" => {
                if self.active.contains_key(&id) {
                    return Err("先暂停种子任务");
                }
                let dropped = self.state.rows.remove(idx);
                if self.save().is_err() {
                    self.state.rows.insert(idx, dropped);
                    return Err("无法保存种子清单，未移除");
                }
                // Preserve metainfo and existing user files; never delete the data directory.
                Ok(())
            }
            _ => Err("种子任务不支持此操作"),
        }
    }

    pub(super) fn tick(&mut self) {
        if let Lookup::Pending(ref work) = self.lookup {
            self.lookup = match work.receive.try_recv() {
                Ok(LookupEvent::Resolved { bytes, preview }) if work.stop.is_some() => {
                    Lookup::Ready {
                        bytes,
                        preview,
                        at: std::time::Instant::now(),
                    }
                }
                Ok(LookupEvent::Resolved { .. }) => Lookup::Idle,
                Ok(LookupEvent::Cancelled) => Lookup::Idle,
                Ok(LookupEvent::Failed) | Err(TryRecvError::Disconnected) => Lookup::Error,
                Err(TryRecvError::Empty) => {
                    // Worker has not acknowledged yet; keep its cancellation handle.
                    let mut finished = Vec::new();
                    self.poll_transfers(&mut finished);
                    return;
                }
            };
        }
        if matches!(&self.lookup, Lookup::Ready { at, .. } if at.elapsed() >= Duration::from_secs(300))
        {
            self.lookup = Lookup::Idle;
        }
        let mut finished = Vec::new();
        self.poll_transfers(&mut finished);
    }

    fn poll_transfers(&mut self, finished: &mut Vec<u64>) {
        for (id, live) in &mut self.active {
            let Some(row) = self.state.rows.iter_mut().find(|r| r.id == *id) else {
                continue;
            };
            loop {
                match live.receive.try_recv() {
                    Ok(Event::Progress { done, total, speed }) => {
                        let new = done.min(total);
                        if new != row.downloaded || row.size != total {
                            self.dirty = true;
                        }
                        row.downloaded = new;
                        row.size = total;
                        live.speed = speed;
                    }
                    Ok(Event::Complete) => {
                        row.status = StoredStatus::Complete;
                        row.downloaded = row.size;
                        finished.push(*id);
                        self.dirty = true;
                        break;
                    }
                    Ok(Event::Paused) => {
                        row.status = StoredStatus::Paused;
                        finished.push(*id);
                        self.dirty = true;
                        break;
                    }
                    Ok(Event::Problem) | Err(TryRecvError::Disconnected) => {
                        row.status = StoredStatus::Problem;
                        finished.push(*id);
                        self.dirty = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        for id in finished {
            self.active.remove(id);
        }
    }

    pub(super) fn flush_if_dirty(&mut self) -> io::Result<()> {
        if self.dirty {
            self.save()?;
        }
        Ok(())
    }
    pub(super) fn stop_all(&mut self) {
        let _ = self.cancel_magnet(self.lookup_id);
        for active in self.active.values_mut() {
            if let Some(stop) = active.stop.take() {
                let _ = stop.send(());
            }
        }
    }
    pub(super) fn running(&self) -> bool {
        !self.active.is_empty() || matches!(self.lookup, Lookup::Pending(_))
    }

    pub(super) fn snapshot(&self, list: &mut Value) {
        let mut rate: u64 = list["speed"].as_u64().unwrap_or(0);
        let Some(rows) = list["downloads"].as_array_mut() else {
            return;
        };
        for row in &self.state.rows {
            let working = self.active.get(&row.id);
            let speed = working.map_or(0, |a| a.speed);
            rate = rate.saturating_add(speed);
            let status = if working.is_some() {
                "Downloading"
            } else {
                match row.status {
                    StoredStatus::Waiting => "Queued",
                    StoredStatus::Paused => "Stopped",
                    StoredStatus::Complete => "Complete",
                    StoredStatus::Problem => "Error",
                }
            };
            rows.push(json!({
                "id": row.id, "file": row.name,
                "url": format!("magnet:?xt=urn:btih:{}", row.hash),
                "path": self.output.join("torrents").join(&row.hash).to_string_lossy(),
                "status":status, "size":row.size, "downloaded":row.downloaded,
                "speed":speed, "category":"Torrents", "error":
                    (row.status == StoredStatus::Problem && working.is_none()).then_some(
                        "BT 任务停止：请检查连接、代理和专用保存目录后再试"),
            }));
        }
        list["speed"] = json!(rate);
    }
}

struct Run {
    bytes: Vec<u8>,
    folder: PathBuf,
    downloads: PathBuf,
    row: Row,
    proxy: Option<String>,
    resume: bool,
    rate: Option<u64>,
}
fn spawn(rt: Handle, run: Run, mut stop: oneshot::Receiver<()>, sender: mpsc::SyncSender<Event>) {
    rt.spawn(async move {
        let result = OwnedTorrents::start(run.folder, run.downloads, run.proxy).await;
        let Ok(session) = result else { let _ = sender.send(Event::Problem); return; };
        session.set_download_limit(run.rate);
        let hash = &run.row.hash;
        let selected = Some(run.row.selected.into_iter().map(|i| i as usize).collect());
        let started = tokio::select! {
            biased;
            _ = &mut stop => { session.stop().await; let _ = sender.send(Event::Paused); return; }
            result = session.add_explicit(&run.bytes, hash, selected, run.resume) => result,
        };
        if started.is_err() { session.stop().await; let _ = sender.send(Event::Problem); return; }
        let end = loop {
            tokio::select! {
                biased;
                _ = &mut stop => {
                    break if session.pause(hash).await.is_ok() { Event::Paused } else { Event::Problem };
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            let Ok(stats) = session.stats(hash) else { break Event::Problem; };
            let _ = sender.try_send(Event::Progress { done: stats.done, total: stats.total, speed: stats.down_speed as u64 });
            match stats.phase {
                Phase::Finished => break Event::Complete,
                Phase::Paused => break Event::Paused,
                Phase::Error => break Event::Problem,
                Phase::Checking | Phase::Downloading => {}
            }
        };
        // Drop this single-job session immediately on finish/pause; no background seeding.
        if matches!(end, Event::Complete) { let _ = session.forget_keep_files(hash).await; }
        session.stop().await;
        let _ = sender.send(end);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const HASH: &str = "1234567890abcdef1234567890abcdef12345678";
    fn row() -> Row {
        Row {
            id: wire::TORRENT_FIRST,
            hash: HASH.into(),
            sha256: "ab".repeat(32),
            name: "owned-test".into(),
            selected: vec![0],
            size: 10,
            downloaded: 4,
            status: StoredStatus::Paused,
        }
    }

    #[test]
    fn normalizes_only_recognized_magnet_metadata_fields() {
        let raw = concat!(
            "magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "&dn=synthetic&tr=https%3A%2F%2Ftracker.invalid%2Fa&so=1-2&xs=https%3A%2F%2Forigin.invalid"
        );
        let (source, hash) = magnet_source(raw).unwrap();
        assert_eq!(hash, "0".repeat(40));
        let parts = url::Url::parse(&source).unwrap();
        let keys: Vec<_> = parts.query_pairs().map(|(k, _)| k.into_owned()).collect();
        assert_eq!(keys, ["xt", "dn", "tr"]);
        assert!(magnet_source(&format!("magnet:?xt=urn:btih:{HASH}&xt=urn:btih:{HASH}")).is_none());
        assert!(magnet_source("https://example.invalid/foo").is_none());
    }
    #[test]
    fn cancelling_a_queued_nonce_never_leaves_a_stale_preview() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path().canonicalize().unwrap();
        let mut t = Torrents {
            state: State::default(),
            shelf: dir.clone(),
            output: dir,
            active: BTreeMap::new(),
            lookup: Lookup::Idle,
            lookup_id: 0,
            last_lookup_id: 0,
            dirty: false,
        };
        assert_eq!(t.cancel_magnet(7)["state"], "cancelled");
        assert_eq!(t.last_lookup_id, 7);
        let (send, receive) = mpsc::sync_channel(1);
        let (stop, _) = oneshot::channel();
        t.lookup_id = 9;
        t.last_lookup_id = 9;
        t.lookup = Lookup::Pending(LookupWork {
            stop: Some(stop),
            receive,
        });
        t.cancel_magnet(7);
        assert_eq!(t.magnet_status(9)["state"], "pending");
        let preview = wire::TorrentPreview {
            name: "fixture".into(),
            hash: HASH.into(),
            sha256: "00".repeat(32),
            files: vec![],
        };
        send.send(LookupEvent::Resolved {
            bytes: vec![1],
            preview,
        })
        .unwrap();
        t.cancel_magnet(9);
        t.tick();
        assert_eq!(t.magnet_status(9)["state"], "idle");
    }
    #[test]
    fn validates_disjoint_ids_unique_selection_and_progress() {
        let mut state = State {
            version: 1,
            next_id: wire::TORRENT_FIRST + 1,
            rows: vec![row()],
        };
        assert!(validate_state(&state));
        state.rows[0].id = 1;
        assert!(!validate_state(&state));
        state.rows[0] = row();
        state.rows[0].selected = vec![0, 0];
        assert!(!validate_state(&state));
        state.rows[0].selected = vec![MAX_FILES as u32];
        assert!(!validate_state(&state));
        state.rows[0] = row();
        state.rows[0].downloaded = 11;
        assert!(!validate_state(&state));
    }

    #[test]
    fn snapshot_is_compatible_and_does_not_advertise_tracker_values() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path().canonicalize().unwrap();
        let service = Torrents {
            state: State {
                version: 1,
                next_id: wire::TORRENT_FIRST + 1,
                rows: vec![row()],
            },
            shelf: dir.clone(),
            output: dir,
            active: BTreeMap::new(),
            lookup: Lookup::Idle,
            lookup_id: 0,
            last_lookup_id: 0,
            dirty: false,
        };
        let mut list = json!({"downloads":[{"id":1}],"speed":17});
        service.snapshot(&mut list);
        assert_eq!(list["downloads"][0]["id"], 1);
        assert_eq!(list["downloads"][1]["status"], "Stopped");
        assert_eq!(list["downloads"][1]["downloaded"], 4);
        assert_eq!(
            list["downloads"][1]["url"],
            format!("magnet:?xt=urn:btih:{HASH}")
        );
        assert_eq!(list["speed"], 17);
    }
    #[test]
    fn accepts_only_distinct_non_padding_file_indexes_from_preview() {
        let preview = wire::TorrentPreview {
            name: "synthetic".into(),
            hash: HASH.into(),
            sha256: "8a".repeat(32),
            files: vec![
                wire::TorrentFile {
                    index: 0,
                    name: "one".into(),
                    bytes: 1,
                },
                wire::TorrentFile {
                    index: 2,
                    name: "two".into(),
                    bytes: 2,
                },
            ],
        };
        assert!(can_select(&preview, &[2, 0]));
        assert!(!can_select(&preview, &[]));
        assert!(!can_select(&preview, &[1]));
        assert!(!can_select(&preview, &[2, 2]));
    }
    #[test]
    fn completed_task_refuses_restart_and_remove_keeps_files() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let shelf = root.join("shelf");
        let output = root.join("downloads");
        let data = output.join("torrents").join(HASH);
        fs::create_dir_all(&shelf).unwrap();
        fs::create_dir_all(&data).unwrap();
        let user_file = data.join("owned-test.bin");
        fs::write(&user_file, b"user data").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let core = super::super::make_core(rt.handle().clone(), output.clone());
        let mut state = State::default();
        let mut row = row();
        row.status = StoredStatus::Complete;
        state.rows.push(row);
        let mut service = Torrents {
            state,
            shelf,
            output,
            active: BTreeMap::new(),
            lookup: Lookup::Idle,
            lookup_id: 0,
            last_lookup_id: 0,
            dirty: false,
        };
        assert_eq!(
            service.act(wire::TORRENT_FIRST, "start", &core),
            Err("种子任务已完成")
        );
        assert!(service.active.is_empty());
        assert_eq!(service.state.rows[0].status, StoredStatus::Complete);
        assert_eq!(service.act(wire::TORRENT_FIRST, "remove", &core), Ok(()));
        assert!(service.state.rows.is_empty());
        assert_eq!(fs::read(user_file).unwrap(), b"user data");
    }
}
