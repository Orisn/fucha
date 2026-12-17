//! Fucha media rows are independent of file and torrent persistence. Adding is offline.
use super::{
    Core, Profile, media_tools, profile,
    wire::{self, MediaAdd, MediaKind, MediaTool},
};
#[cfg(windows)]
use mdm_tools::owned_media::Kind;
use mdm_tools::owned_media::{self, Gate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_ROWS: usize = 64;
const MAX_STORE: u64 = 256 * 1024;
const STATE: &str = "media-tasks-v1.json";
const OUTPUT: &str = "media-v1";
const WORK: &str = "media-work-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Waiting,
    Paused,
    Complete,
    Problem,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: u64,
    request: MediaAdd,
    phase: Phase,
    attempt: u16,
    bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    version: u16,
    next: u64,
    items: Vec<Row>,
}

fn refused() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}
fn valid(req: &MediaAdd) -> bool {
    owned_media::public_page(&req.url).is_some_and(|url| url.as_str() == req.url.as_str())
        && match req.kind {
            MediaKind::Video => req.limit == 1,
            MediaKind::Gallery => (1..=100).contains(&req.limit),
        }
}
fn name(id: u64) -> String {
    format!("media-{id}")
}
fn attempt(n: u16) -> String {
    format!("attempt-{n}")
}
fn row_folder(root: &Path, id: u64) -> PathBuf {
    root.join(OUTPUT).join(name(id))
}
fn ensure_paths(data: &Path, downloads: &Path, id: u64, count: u16) -> io::Result<()> {
    let root = profile::own_dir(downloads, OUTPUT)?;
    let dir = profile::own_dir(&root, &name(id))?;
    let work = profile::own_dir(data, WORK)?;
    // Do not reuse a failed allocation, an old run or any user-created directory.
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir.join(attempt(count)))?;
    b.create(work.join(format!("{}-{}", name(id), attempt(count))))?;
    checked_paths(data, downloads, id, count)?;
    Ok(())
}
fn checked_paths(
    data: &Path,
    downloads: &Path,
    id: u64,
    count: u16,
) -> io::Result<(PathBuf, PathBuf)> {
    let root = profile::existing_dir(downloads, OUTPUT)?;
    let dir = profile::existing_dir(&root, &name(id))?;
    let work = profile::existing_dir(data, WORK)?;
    Ok((
        profile::existing_dir(&dir, &attempt(count))?,
        profile::existing_dir(&work, &format!("{}-{}", name(id), attempt(count)))?,
    ))
}

impl Ledger {
    fn read(data: &Path) -> io::Result<Self> {
        let p = data.join(STATE);
        let Some(info) = profile::regular_or_missing(&p)? else {
            return Ok(Self {
                version: 1,
                next: wire::MEDIA_FIRST,
                items: Vec::new(),
            });
        };
        if info.len() > MAX_STORE {
            return Err(refused());
        }
        let mut bytes = Vec::new();
        fs::File::open(p)?
            .take(MAX_STORE + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(refused());
        }
        let this: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut ids = HashSet::new();
        if this.version != 1
            || this.items.len() > MAX_ROWS
            || !(wire::MEDIA_FIRST..=wire::MEDIA_END).contains(&this.next)
            || this.items.iter().any(|r| {
                !(wire::MEDIA_FIRST..this.next).contains(&r.id)
                    || !ids.insert(r.id)
                    || !valid(&r.request)
                    || (r.attempt == 0 && r.phase != Phase::Waiting)
            })
        {
            return Err(refused());
        }
        Ok(this)
    }
    fn write(&self, data: &Path) -> io::Result<()> {
        let p = data.join(STATE);
        profile::regular_or_missing(&p)?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(refused());
        }
        mdm_ipc::private_write(&p, &bytes)
    }
}
struct Active {
    id: u64,
    gate: Gate,
    output: PathBuf,
    bytes: u64,
    last_check: Instant,
}
pub(super) struct MediaJobs {
    data: PathBuf,
    downloads: PathBuf,
    state: Ledger,
    active: Option<Active>,
}
impl MediaJobs {
    pub(super) fn open(p: &Profile) -> io::Result<Self> {
        Ok(Self {
            data: p.data.clone(),
            downloads: p.downloads.clone(),
            state: Ledger::read(&p.data)?,
            active: None,
        })
    }
    pub(super) fn add(&mut self, mut req: MediaAdd) -> Value {
        if !cfg!(windows) {
            return super::fail("owned-media-windows-only");
        }
        let Some(url) = owned_media::public_page(&req.url) else {
            return super::fail("media-public-https");
        };
        req.url = url.into();
        self.save_task(req)
    }
    fn save_task(&mut self, req: MediaAdd) -> Value {
        if !valid(&req) {
            return super::fail("media-public-https");
        }
        if self.state.items.iter().any(|row| row.request == req) {
            return super::fail("media-duplicate");
        }
        let id = self.state.next;
        if self.state.items.len() >= MAX_ROWS || id >= wire::MEDIA_END {
            return super::fail("media-limit");
        }
        let mut update = self.state.clone();
        update.next += 1;
        update.items.push(Row {
            id,
            request: req,
            phase: Phase::Waiting,
            attempt: 0,
            bytes: 0,
        });
        match update.write(&self.data) {
            Ok(()) => {
                self.state = update;
                json!({"id":id})
            }
            Err(_) => super::fail("media-state-not-saved"),
        }
    }
    pub(super) fn act(&mut self, id: u64, verb: &str, core: &Core) -> Result<(), &'static str> {
        let at = self
            .state
            .items
            .iter()
            .position(|r| r.id == id)
            .ok_or("找不到媒体任务")?;
        let is_active = self.active.as_ref().is_some_and(|a| a.id == id);
        match verb {
            "remove" => {
                if is_active {
                    return Err("请先停止媒体任务");
                }
                let mut update = self.state.clone();
                update.items.remove(at);
                update.write(&self.data).map_err(|_| "无法保存媒体队列")?;
                self.state = update;
                Ok(())
            }
            "pause" => {
                if is_active {
                    self.stop();
                }
                Ok(())
            }
            "start" => {
                if !cfg!(windows) {
                    return Err("媒体任务仅支持 Windows");
                }
                if self.active.is_some() {
                    return Err("当前一次只运行一个媒体任务");
                }
                if !media_tools::direct_route(core) {
                    return Err("媒体任务须选择显式直连，不会绕过已设置代理");
                }
                let mut update = self.state.clone();
                let row = &mut update.items[at];
                if row.phase == Phase::Complete {
                    return Err("任务已完成");
                }
                if media_tools::verified_exe(&self.data, tool(row.request.kind)).is_none() {
                    return Err("请到设置准备或重新验证媒体组件");
                }
                let count = row.attempt.checked_add(1).ok_or("媒体重试次数超限")?;
                row.attempt = count;
                // Persist a stopped checkpoint before any process may have network access.
                // Even a crash cannot silently resume at next Fucha start.
                row.phase = Phase::Paused;
                row.bytes = 0;
                update
                    .write(&self.data)
                    .map_err(|_| "无法保存媒体任务检查点")?;
                self.state = update;
                let operation = (|| {
                    ensure_paths(&self.data, &self.downloads, id, count)?;
                    let (output, _) = checked_paths(&self.data, &self.downloads, id, count)?;
                    let bytes = serde_json::to_vec(&Resume { id, attempt: count })
                        .map_err(io::Error::other)?;
                    let gate = Gate::start(&bytes)?;
                    Ok::<_, io::Error>(Active {
                        id,
                        gate,
                        output,
                        bytes: 0,
                        last_check: Instant::now(),
                    })
                })();
                match operation {
                    Ok(next) => {
                        self.active = Some(next);
                        Ok(())
                    }
                    Err(_) => {
                        self.record(id, Phase::Problem, 0)?;
                        Err("无法启动受控媒体进程")
                    }
                }
            }
            _ => Err("该操作不支持媒体任务"),
        }
    }
    fn record(&mut self, id: u64, phase: Phase, bytes: u64) -> Result<(), &'static str> {
        let mut update = self.state.clone();
        if let Some(row) = update.items.iter_mut().find(|r| r.id == id) {
            row.phase = phase;
            row.bytes = bytes;
            update
                .write(&self.data)
                .map_err(|_| "无法保存媒体任务状态")?;
            self.state = update;
        }
        Ok(())
    }
    pub(super) fn poll(&mut self) -> Result<(), &'static str> {
        let Some(a) = self.active.as_mut() else {
            return Ok(());
        };
        match a.gate.finished() {
            Ok(None) => {
                if a.last_check.elapsed() >= Duration::from_secs(1) {
                    a.last_check = Instant::now();
                    a.bytes = disk_progress(&a.output).map_or(a.bytes, |p| p.0);
                }
                return Ok(());
            }
            end => {
                let id = a.id;
                let ok = matches!(end, Ok(Some(true)));
                // Kill any straggling helper descendants before inspecting final output.
                let a = self.active.take().expect("examined active media");
                drop(a.gate);
                let (bytes, final_count) = disk_progress(&a.output).unwrap_or((a.bytes, 0));
                self.record(
                    id,
                    if ok && final_count > 0 {
                        Phase::Complete
                    } else {
                        Phase::Problem
                    },
                    bytes,
                )
            }
        }
    }
    pub(super) fn stop(&mut self) {
        if let Some(a) = self.active.take() {
            drop(a.gate);
            // Checkpoint already persists paused; any partial file stays in that attempt.
        }
    }
    pub(super) fn snapshot(&self, list: &mut Value) {
        let Some(items) = list["downloads"].as_array_mut() else {
            return;
        };
        for row in &self.state.items {
            let active = self.active.as_ref().filter(|a| a.id == row.id);
            let status = if active.is_some() {
                "Downloading"
            } else {
                match row.phase {
                    Phase::Waiting => "Queued",
                    Phase::Paused => "Stopped",
                    Phase::Complete => "Complete",
                    Phase::Problem => "Error",
                }
            };
            let host = owned_media::public_page(&row.request.url)
                .as_ref()
                .and_then(|u| u.host_str())
                .unwrap_or("公开站点")
                .to_owned();
            let title = if row.request.kind == MediaKind::Video {
                "视频"
            } else {
                "图库"
            };
            let bytes = active.map_or(row.bytes, |a| a.bytes);
            let folder = row_folder(&self.downloads, row.id).join(attempt(row.attempt));
            let open_path = if row.attempt != 0 && disk_folder_safe(&folder) {
                folder.to_string_lossy().into_owned()
            } else {
                String::new()
            };
            // UI snapshots show host only; signed query parameters are not echoed into the UI.
            items.push(json!({"id":row.id,"file":format!("{title} · {host}"),"url":format!("https://{host}/"),
                "path":open_path,"status":status,"size":null,"downloaded":bytes,"speed":0,"category":"Video",
                "error":(row.phase == Phase::Problem).then_some("没有完成可用文件。请检查公开链接和自有媒体组件；不支持登录及受保护内容。")
            }));
        }
    }
}
fn tool(kind: MediaKind) -> MediaTool {
    match kind {
        MediaKind::Video => MediaTool::Video,
        MediaKind::Gallery => MediaTool::Gallery,
    }
}
fn disk_folder_safe(path: &Path) -> bool {
    path.canonicalize().is_ok_and(|p| p == path) && path.is_dir()
}
fn disk_progress(path: &Path) -> io::Result<(u64, usize)> {
    if !disk_folder_safe(path) {
        return Err(refused());
    }
    let mut bytes = 0u64;
    let mut complete = 0;
    for (i, row) in fs::read_dir(path)?.enumerate() {
        if i >= 256 {
            return Err(refused());
        }
        let row = row?;
        let m = profile::regular_or_missing(&row.path())?.ok_or_else(refused)?;
        bytes = bytes.saturating_add(m.len());
        let name = row.file_name().to_string_lossy().to_ascii_lowercase();
        if m.len() > 0
            && ![".part", ".tmp", ".ytdl", ".download"]
                .iter()
                .any(|ext| name.ends_with(ext))
        {
            complete += 1;
        }
    }
    Ok((bytes, complete))
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    id: u64,
    attempt: u16,
}

#[cfg(windows)]
pub(super) fn worker() -> io::Result<()> {
    // Nothing before this reads from the real profile or spawns a helper. The parent only
    // sends this bounded document after assigning this Rust process to its kill-on-close Job.
    let mut body = Vec::new();
    io::stdin().lock().take(129).read_to_end(&mut body)?;
    if body.len() > 128 {
        return Err(refused());
    }
    let launch: Resume = serde_json::from_slice(&body).map_err(io::Error::other)?;
    if launch.attempt == 0 || !(wire::MEDIA_FIRST..wire::MEDIA_END).contains(&launch.id) {
        return Err(refused());
    }
    let (data, downloads) = Profile::media_worker_paths()?;
    let state = Ledger::read(&data)?;
    let row = state
        .items
        .iter()
        .find(|r| r.id == launch.id && r.attempt == launch.attempt && r.phase == Phase::Paused)
        .ok_or_else(refused)?;
    let exe = media_tools::verified_exe(&data, tool(row.request.kind)).ok_or_else(refused)?;
    let (output, tmp) = checked_paths(&data, &downloads, row.id, row.attempt)?;
    if fs::read_dir(&output)?.next().is_some() || fs::read_dir(&tmp)?.next().is_some() {
        return Err(refused());
    }
    let kind = match row.request.kind {
        MediaKind::Video => Kind::Video,
        MediaKind::Gallery => Kind::Gallery,
    };
    if !owned_media::run_verified(
        kind,
        &exe,
        &output,
        &tmp,
        &row.request.url,
        row.request.limit,
    )? {
        return Err(refused());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_add_persists_no_transport_and_rejects_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().canonicalize().unwrap();
        let mut jobs = MediaJobs {
            data: p.clone(),
            downloads: p.clone(),
            state: Ledger::read(&p).unwrap(),
            active: None,
        };
        let request = MediaAdd {
            kind: MediaKind::Gallery,
            url: "https://media.example.org/list?q=public".into(),
            limit: 17,
        };
        assert_eq!(jobs.save_task(request.clone())["id"], wire::MEDIA_FIRST);
        assert!(jobs.active.is_none());
        assert!(!p.join(OUTPUT).exists());
        assert_eq!(jobs.save_task(request)["code"], "media-duplicate");
        let restored = Ledger::read(&p).unwrap();
        assert_eq!(restored.items[0].phase, Phase::Waiting);
        let mut snapshot = json!({"downloads":[]});
        jobs.snapshot(&mut snapshot);
        assert_eq!(
            snapshot["downloads"][0]["url"],
            "https://media.example.org/"
        );
        assert!(!snapshot.to_string().contains("q=public"));
        fs::write(p.join(STATE), b"{}").unwrap();
        assert!(Ledger::read(&p).is_err());
    }
    #[test]
    fn attempts_preserve_partial_or_existing_files_without_reuse() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().canonicalize().unwrap();
        let id = wire::MEDIA_FIRST;
        ensure_paths(&p, &p, id, 1).unwrap();
        let (first, _) = checked_paths(&p, &p, id, 1).unwrap();
        fs::write(first.join("test.part"), b"partial").unwrap();
        assert_eq!(disk_progress(&first).unwrap(), (7, 0));
        assert!(ensure_paths(&p, &p, id, 1).is_err());
        ensure_paths(&p, &p, id, 2).unwrap();
        let (second, _) = checked_paths(&p, &p, id, 2).unwrap();
        fs::write(second.join("test.jpg"), b"image").unwrap();
        assert_eq!(disk_progress(&second).unwrap(), (5, 1));
        assert_eq!(fs::read(first.join("test.part")).unwrap(), b"partial");
    }
}
