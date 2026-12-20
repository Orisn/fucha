//! Fucha's own file-only load/save path. The legacy list loader is never called.
use super::{
    files::{self, FileIdentity},
    safe_url,
};
use mdm_core::{
    model::{Category, Item, Status},
    session::Core,
};
use mdm_engine::{
    naming::part_path,
    state::{ResumeState, state_path},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
};

const VERSION: u32 = 1;
const LIMIT: u64 = 4 * 1024 * 1024;
pub(super) const MAX_ROWS: usize = 500;
const OWNED_DIR: &str = "owned-core-dev-v1";
const FILE: &str = "fucha-queue.json";
const TRANSFERS: &str = "transfer-settings-v1.json";
const TRANSFER_LIMIT: u64 = 4096;
const DOWNLOAD_SETTINGS: &str = "download-settings-v1.json";
const DOWNLOAD_SETTINGS_LIMIT: u64 = 4096;
const TASK_FILES: &str = "task-files-v1.json";
const TASK_FILES_VERSION: u32 = 1;
const TASK_FILES_LIMIT: u64 = 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Fucha task store refused")
}

pub(super) fn own_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    existing_dir(parent, name)
}

pub(super) fn existing_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || files::is_link(&meta) || path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata(parent)?.uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(path)
}

pub(super) fn regular_or_missing(file: &Path) -> io::Result<Option<fs::Metadata>> {
    files::regular_or_missing(file)
}

#[derive(Default)]
struct Store {
    default_dir: String,
    identities: HashMap<u64, FileIdentity>,
    pending_persist: HashSet<u64>,
    described: HashSet<u64>,
}

pub(super) struct Profile {
    pub data: PathBuf,
    pub downloads: PathBuf,
    // Keep this handle open until the runtime and disk operations are completely done.
    _lock: fs::File,
    store: Mutex<Store>,
}
impl Profile {
    pub fn open(scope: &str) -> io::Result<Self> {
        let base = dirs::data_local_dir().ok_or(io::ErrorKind::NotFound)?;
        if !base.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::in_base(&base.canonicalize()?, scope)
    }
    #[cfg(windows)]
    pub(super) fn media_worker_paths() -> io::Result<(PathBuf, PathBuf)> {
        // Called only by the gated child, no files created or legacy state opened.
        let base = dirs::data_local_dir()
            .ok_or(io::ErrorKind::NotFound)?
            .canonicalize()?;
        let app = existing_dir(&base, "Fucha")?;
        let root = existing_dir(&app, OWNED_DIR)?;
        Ok((
            existing_dir(&root, "data")?,
            existing_dir(&root, "downloads")?,
        ))
    }
    pub fn open_for_probe() -> io::Result<Self> {
        let base = dirs::data_local_dir()
            .ok_or(io::ErrorKind::NotFound)?
            .canonicalize()?;
        let app = existing_dir(&base, "Fucha")?;
        let root = existing_dir(&app, OWNED_DIR)?;
        let data = existing_dir(&root, "data")?;
        let downloads = existing_dir(&root, "downloads")?;
        let lock_path = data.join("instance.lock");
        if regular_or_missing(&lock_path)?.is_none() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            data,
            downloads,
            _lock: lock,
            store: Mutex::new(Store::default()),
        })
    }
    #[cfg(test)]
    pub(super) fn test_owned(base: &Path) -> io::Result<Self> {
        Self::in_base(base, "dev")
    }

    fn in_base(base: &Path, scope: &str) -> io::Result<Self> {
        let app = own_dir(base, "Fucha")?;
        let directory = match scope {
            "dev" => OWNED_DIR,
            _ => return Err(invalid()),
        };
        let root = own_dir(&app, directory)?;
        let data = own_dir(&root, "data")?;
        let lock_path = data.join("instance.lock");
        regular_or_missing(&lock_path)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(io::Error::from)?;
        let downloads = own_dir(&root, "downloads")?;
        Ok(Self {
            data,
            downloads,
            _lock: lock,
            store: Mutex::new(Store::default()),
        })
    }

    // Keep this separate from the version-1 queue. An older pair can roll back without
    // erasing the new settings or having to parse unknown queue fields.
    pub fn load_transfers(&self) -> io::Result<super::wire::TransferSettings> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(TRANSFERS);
        if regular_or_missing(&path)?.is_none() {
            return Ok(Default::default());
        }
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(TRANSFER_LIMIT + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > TRANSFER_LIMIT {
            return Err(invalid());
        }
        serde_json::from_slice(&data).map_err(|_| invalid())
    }

    pub fn save_transfers(&self, value: &super::wire::TransferSettings) -> io::Result<()> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(TRANSFERS);
        regular_or_missing(&path)?;
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        if bytes.len() as u64 > TRANSFER_LIMIT {
            return Err(invalid());
        }
        mdm_ipc::private_write(&path, &bytes)
    }

    fn read_download_settings(&self) -> io::Result<super::wire::DownloadSettings> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(DOWNLOAD_SETTINGS);
        let Some(meta) = regular_or_missing(&path)? else {
            return Ok(super::wire::DownloadSettings {
                default_dir: String::new(),
            });
        };
        if meta.len() > DOWNLOAD_SETTINGS_LIMIT {
            return Err(invalid());
        }
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(DOWNLOAD_SETTINGS_LIMIT + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > DOWNLOAD_SETTINGS_LIMIT {
            return Err(invalid());
        }
        let settings: super::wire::DownloadSettings =
            serde_json::from_slice(&data).map_err(|_| invalid())?;
        if !settings.default_dir.is_empty() {
            let dir = files::saved_dir(&settings.default_dir).map_err(|_| invalid())?;
            if files::overlaps_private(&dir, &self.data) {
                return Err(invalid());
            }
        }
        Ok(settings)
    }

    pub fn load_download_settings(&self) -> io::Result<super::wire::DownloadSettings> {
        let stored = self.read_download_settings()?.default_dir;
        let default_dir = if stored.is_empty() {
            files::display_path(&self.downloads)
        } else {
            files::display_path(&files::saved_dir(&stored)?)
        };
        Ok(super::wire::DownloadSettings { default_dir })
    }

    pub fn save_download_settings(&self, raw: &str) -> io::Result<super::wire::DownloadSettings> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let stored = if raw.trim().is_empty() {
            String::new()
        } else {
            let dir = files::canonical_user_dir(raw, &self.data)?;
            dir.to_string_lossy().into_owned()
        };
        let path = self.data.join(DOWNLOAD_SETTINGS);
        regular_or_missing(&path)?;
        let settings = super::wire::DownloadSettings {
            default_dir: stored.clone(),
        };
        let bytes = serde_json::to_vec(&settings).map_err(io::Error::other)?;
        if bytes.len() as u64 > DOWNLOAD_SETTINGS_LIMIT {
            return Err(invalid());
        }
        mdm_ipc::private_write(&path, &bytes)?;
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .default_dir = stored;
        self.load_download_settings()
    }

    pub fn resolve_download_dir(&self, raw: &str) -> io::Result<PathBuf> {
        if raw.trim().is_empty() {
            let stored = self
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .default_dir
                .clone();
            if stored.is_empty() {
                return files::live_dir(&self.downloads);
            }
            return files::canonical_user_dir(&stored, &self.data);
        }
        files::canonical_user_dir(raw, &self.data)
    }

    pub fn identity(&self, id: u64) -> Option<FileIdentity> {
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .identities
            .get(&id)
            .cloned()
    }

    pub fn identity_needs_persist(&self, id: u64) -> bool {
        let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        store.pending_persist.contains(&id) || !store.described.contains(&id)
    }

    pub fn forget(&self, id: u64) {
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        store.identities.remove(&id);
        store.pending_persist.remove(&id);
        store.described.remove(&id);
    }

    fn read_task_files(&self) -> io::Result<Vec<TaskFileRow>> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(TASK_FILES);
        let Some(meta) = regular_or_missing(&path)? else {
            return Ok(Vec::new());
        };
        if meta.len() > TASK_FILES_LIMIT {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(TASK_FILES_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > TASK_FILES_LIMIT {
            return Err(invalid());
        }
        let files: TaskFilesState = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if files.version != TASK_FILES_VERSION || files.rows.len() > MAX_ROWS {
            return Err(invalid());
        }
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        for row in &files.rows {
            if row.id == 0 || row.id >= super::wire::TORRENT_FIRST || !ids.insert(row.id) {
                return Err(invalid());
            }
            safe_url(&row.url).ok_or_else(invalid)?;
            let dir = files::saved_dir(&row.dir).map_err(|_| invalid())?;
            if files::overlaps_private(&dir, &self.data) {
                return Err(invalid());
            }
            let dest = files::task_path(&dir, &row.name)
                .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(row.name.as_str()))
                .ok_or_else(invalid)?;
            if !paths.insert(files::path_key(&dest)) {
                return Err(invalid());
            }
        }
        Ok(files.rows)
    }

    pub fn restore(&self, core: &mut Core) -> io::Result<()> {
        let settings = self.read_download_settings()?;
        let task_files: HashMap<u64, TaskFileRow> = self
            .read_task_files()?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        {
            let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            store.default_dir = settings.default_dir;
            store.identities.clear();
            store.pending_persist.clear();
            store.described.clear();
        }
        let path = self.data.join(FILE);
        let Some(meta) = regular_or_missing(&path)? else {
            return Ok(());
        };
        if meta.len() > LIMIT {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let state: State = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if state.version != VERSION
            || state.rows.len() > MAX_ROWS
            || state.next_id == 0
            || state.next_id >= super::wire::TORRENT_FIRST
            || state.queues.len() != core.queues.len()
        {
            return Err(invalid());
        }
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        let mut rows = Vec::new();
        let mut stopped = HashSet::new();
        // Validate every stored row before doing I/O for any destination.
        for row in state.rows {
            if row.id == 0 || row.id >= state.next_id || !ids.insert(row.id) {
                return Err(invalid());
            }
            let valid_name = |name: &str| {
                files::task_path(&core.downloads, name)
                    .and_then(|p| p.file_name().map(|n| n == name))
                    .unwrap_or(false)
            };
            if !valid_name(&row.name) {
                return Err(invalid());
            }
            let task_meta = task_files.get(&row.id);
            if let Some(meta) = task_meta
                && (meta.url != row.url || meta.name != row.name)
            {
                return Err(invalid());
            }
            let described = task_meta.is_some();
            let (dir, name, saved_identity) = if let Some(meta) = task_meta {
                (
                    files::saved_dir(&meta.dir).map_err(|_| invalid())?,
                    meta.name.clone(),
                    meta.identity.clone(),
                )
            } else {
                (core.downloads.clone(), row.name, None)
            };
            let dest = files::task_path(&dir, &name)
                .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(name.as_str()))
                .ok_or_else(invalid)?;
            if !paths.insert(files::path_key(&dest)) {
                return Err(invalid());
            }
            let url = safe_url(&row.url).ok_or_else(invalid)?;
            let mut item = Item::new(row.id, url, dest, row.category);
            item.direct = true;
            item.status = row.status.to_core();
            item.last_try = row.attempted.then(mdm_core::model::now_stamp);
            item.size = row.size;
            if row.held {
                stopped.insert(row.id);
            }
            rows.push((item, described, saved_identity));
        }
        for q in &state.queues {
            let entry: HashSet<_> = q.iter().copied().collect();
            if entry.len() != q.len() || !entry.is_subset(&ids) {
                return Err(invalid());
            }
        }
        let mut items = Vec::with_capacity(rows.len());
        let mut identities = HashMap::new();
        let mut pending = HashSet::new();
        let mut described_ids = HashSet::new();
        for (mut item, described, saved_identity) in rows {
            if described {
                described_ids.insert(item.id);
            }
            let (file, resume) = match inspect(&item) {
                Ok(pair) => pair,
                Err(_) => {
                    item.status = Status::Error;
                    item.error = Some("Resume files need review".to_owned());
                    items.push(item);
                    continue;
                }
            };
            if item.status == Status::Complete {
                if described {
                    match (file, saved_identity) {
                        (Some(file), Some(want)) => {
                            // Retain the original observation even when verification refuses the
                            // current file, so a later save cannot bless the replacement.
                            identities.insert(item.id, want.clone());
                            match files::current_identity(&item.dest) {
                                Ok(Some(current))
                                    if current == want && current.len == file.len() =>
                                {
                                    item.size = Some(file.len());
                                    item.downloaded = file.len();
                                }
                                Ok(Some(_)) => {
                                    item.status = Status::Error;
                                    item.error = Some(
                                        "Finished file changed; review before opening or deleting"
                                            .into(),
                                    );
                                }
                                Ok(None) => {
                                    item.status = Status::Error;
                                    item.error = Some("Finished destination is missing".to_owned());
                                }
                                Err(_) => {
                                    item.status = Status::Error;
                                    item.error =
                                        Some("Finished file could not be verified".to_owned());
                                }
                            }
                        }
                        (None, Some(want)) => {
                            identities.insert(item.id, want);
                            item.status = Status::Error;
                            item.error = Some("Finished destination is missing".to_owned());
                        }
                        (None, None) => {
                            item.status = Status::Error;
                            item.error = Some("Finished destination is missing".to_owned());
                        }
                        (Some(_), None) => {
                            item.status = Status::Error;
                            item.error = Some("Finished file could not be verified".to_owned());
                        }
                    }
                } else if let Some(file) = file {
                    match files::current_identity(&item.dest) {
                        Ok(Some(current)) if current.len == file.len() => {
                            // Legacy rows had no stored identity: capture it once, then persist it
                            // through the sidecar before the first open or delete operation.
                            item.size = Some(file.len());
                            item.downloaded = file.len();
                            identities.insert(item.id, current);
                            pending.insert(item.id);
                        }
                        _ => {
                            item.status = Status::Error;
                            item.error = Some("Finished file could not be verified".to_owned());
                        }
                    }
                } else {
                    item.status = Status::Error;
                    item.error = Some("Finished destination is missing".to_owned());
                }
            } else if let Some(state) = resume {
                let Some(downloaded) = files::downloaded_bytes(&state) else {
                    item.status = Status::Error;
                    item.error = Some("Resume files need review".to_owned());
                    items.push(item);
                    continue;
                };
                item.size = Some(state.size);
                item.downloaded = downloaded;
                item.resumable = Some(true);
                item.status = Status::Stopped;
                item.last_try = Some(mdm_core::model::now_stamp());
            } else if file.is_some() {
                // Preserve a file when a crash occurred after its atomic rename but before the
                // manifest could acknowledge completion. Do not guess that it is complete.
                item.status = Status::Error;
                item.error = Some("Existing file needs review".to_owned());
            }
            items.push(item);
        }
        core.items = items;
        core.next_id = state.next_id;
        core.stopped_by_hand = stopped;
        for (q, members) in core.queues.iter_mut().zip(state.queues) {
            q.items = members;
            q.running = false;
        }
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        store.identities = identities;
        store.pending_persist = pending;
        store.described = described_ids;
        Ok(())
    }

    pub fn save(&self, core: &Core) -> io::Result<()> {
        let path = self.data.join(FILE);
        let task_path_file = self.data.join(TASK_FILES);
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        regular_or_missing(&path)?;
        regular_or_missing(&task_path_file)?;
        let previous = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .identities
            .clone();
        let mut identities = HashMap::new();
        let mut rows = Vec::with_capacity(core.items.len());
        let mut current_files = Vec::with_capacity(core.items.len());
        for i in &core.items {
            let parent = i.dest.parent().ok_or_else(invalid)?;
            let dir = files::saved_dir(&parent.to_string_lossy()).map_err(|_| invalid())?;
            if files::overlaps_private(&dir, &self.data) {
                return Err(invalid());
            }
            let expected = files::task_path(&dir, &i.file_name).ok_or_else(invalid)?;
            if expected != i.dest {
                return Err(invalid());
            }
            let identity = if let Some(old) = previous.get(&i.id) {
                // A recorded identity belongs to the earlier completed file. Keep it when a
                // replacement or later error is saved instead of blessing the new contents.
                Some(old.clone())
            } else if i.status == Status::Complete {
                files::current_identity(&i.dest).ok().flatten()
            } else {
                None
            };
            if let Some(id) = &identity {
                identities.insert(i.id, id.clone());
            }
            current_files.push(TaskFileRow {
                id: i.id,
                url: i.url.to_string(),
                name: i.file_name.clone(),
                dir: parent.to_string_lossy().into_owned(),
                identity,
            });
            rows.push(Row {
                id: i.id,
                url: i.url.to_string(),
                name: i.file_name.clone(),
                category: i.category.clone(),
                status: SavedStatus::from_core(&i.status),
                attempted: i.last_try.is_some(),
                held: core.stopped_by_hand.contains(&i.id),
                size: i.size,
            });
        }
        let state = State {
            version: VERSION,
            next_id: core.next_id,
            rows,
            queues: core.queues.iter().map(|q| q.items.clone()).collect(),
        };
        let bytes = serde_json::to_vec(&state).map_err(io::Error::other)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let current = TaskFilesState {
            version: TASK_FILES_VERSION,
            rows: current_files,
        };
        let file_bytes = serde_json::to_vec(&current).map_err(io::Error::other)?;
        if file_bytes.len() as u64 > TASK_FILES_LIMIT {
            return Err(invalid());
        }

        // The queue and task sidecar cannot be replaced in one filesystem operation. Write a
        // union first so an interruption can never leave a saved queue row without its sidecar
        // metadata, then commit the queue, and finally drop removed rows. Extra sidecar rows are
        // ignored on restore, so any crash point is recoverable.
        let current_ids: HashSet<_> = current.rows.iter().map(|row| row.id).collect();
        let mut merged: HashMap<u64, TaskFileRow> = self
            .read_task_files()?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let needs_prune = merged.keys().any(|id| !current_ids.contains(id));
        for row in &current.rows {
            merged.insert(row.id, row.clone());
        }
        if merged.len() > MAX_ROWS {
            return Err(invalid());
        }
        let mut merged_rows: Vec<_> = merged.into_values().collect();
        merged_rows.sort_by_key(|row| row.id);
        let union = TaskFilesState {
            version: TASK_FILES_VERSION,
            rows: merged_rows,
        };
        let union_bytes = serde_json::to_vec(&union).map_err(io::Error::other)?;
        if union_bytes.len() as u64 > TASK_FILES_LIMIT {
            return Err(invalid());
        }
        mdm_ipc::private_write(&task_path_file, &union_bytes)?;
        mdm_ipc::private_write(&path, &bytes)?;
        if needs_prune {
            // The queue is already committed and the union is a valid sidecar. Failure to prune
            // old rows must not report the completed save as failed.
            let _ = mdm_ipc::private_write(&task_path_file, &file_bytes);
        }
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        store.identities = identities;
        store.pending_persist.clear();
        store.described = core.items.iter().map(|i| i.id).collect();
        Ok(())
    }
}

pub(super) fn inspect(item: &Item) -> io::Result<(Option<fs::Metadata>, Option<ResumeState>)> {
    let file = regular_or_missing(&item.dest)?;
    let part = regular_or_missing(&part_path(&item.dest))?;
    let path = state_path(&item.dest);
    let state_file = regular_or_missing(&path)?;
    match (part, state_file) {
        (None, None) => Ok((file, None)),
        (Some(part), Some(state_meta)) if file.is_none() && state_meta.len() <= LIMIT => {
            let saved = ResumeState::load(&path).map_err(|_| invalid())?;
            let downloaded = files::downloaded_bytes(&saved).ok_or_else(invalid)?;
            let part_ok = part.len() >= downloaded && (saved.size == 0 || part.len() == saved.size);
            if saved.version != 1
                || saved.dest != item.dest
                || saved.url != item.url
                || safe_url(saved.final_url.as_str()).is_none()
                || !part_ok
            {
                return Err(invalid());
            }
            Ok((None, Some(saved)))
        }
        _ => Err(invalid()),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    next_id: u64,
    rows: Vec<Row>,
    queues: Vec<Vec<u64>>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: u64,
    url: String,
    name: String,
    category: Category,
    status: SavedStatus,
    attempted: bool,
    held: bool,
    size: Option<u64>,
}

/// Per-task destination and verified completion identity. This separate, versioned file
/// keeps `fucha-queue.json` byte-compatible with the earlier standalone core.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFilesState {
    version: u32,
    rows: Vec<TaskFileRow>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFileRow {
    id: u64,
    url: String,
    name: String,
    dir: String,
    #[serde(default)]
    identity: Option<FileIdentity>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavedStatus {
    Queued,
    Stopped,
    Complete,
    Error,
}
impl SavedStatus {
    fn from_core(status: &Status) -> Self {
        match status {
            Status::Queued => Self::Queued,
            Status::Downloading | Status::Stopped => Self::Stopped,
            Status::Complete => Self::Complete,
            Status::Error => Self::Error,
        }
    }
    fn to_core(&self) -> Status {
        match self {
            Self::Queued => Status::Queued,
            Self::Stopped => Status::Stopped,
            Self::Complete => Status::Complete,
            Self::Error => Status::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use url::Url;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn task(id: u64, url: &str, dir: &Path, name: &str, status: Status) -> Item {
        let dest = files::task_path(dir, name).unwrap();
        let mut item = Item::new(id, Url::parse(url).unwrap(), dest, Category::General);
        item.direct = true;
        item.status = status;
        item
    }

    #[test]
    fn profile_lock_is_exclusive_and_reopening_preserves_own_store() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::in_base(&base, "dev").unwrap();
        let path = profile.data.join(FILE);
        mdm_ipc::private_write(&path, b"Fucha data").unwrap();
        assert!(Profile::in_base(&base, "dev").is_err());
        drop(profile);
        let reopened = Profile::in_base(&base, "dev").unwrap();
        assert_eq!(fs::read(reopened.data.join(FILE)).unwrap(), b"Fucha data");
    }

    #[test]
    fn owned_transfer_settings_restart_separately_from_queue() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::in_base(&base, "dev").unwrap();
        let queue = profile.data.join(FILE);
        mdm_ipc::private_write(&queue, b"preserve queue fixture").unwrap();
        assert_eq!(profile.load_transfers().unwrap(), Default::default());
        let limits = super::super::wire::TransferSettings {
            total_kib: Some(500),
            queue_parallel: 2,
            ..Default::default()
        };
        profile.save_transfers(&limits).unwrap();
        drop(profile);
        let reopened = Profile::in_base(&base, "dev").unwrap();
        assert_eq!(reopened.load_transfers().unwrap(), limits);
        assert_eq!(
            fs::read(reopened.data.join(FILE)).unwrap(),
            b"preserve queue fixture"
        );
    }

    #[test]
    fn saved_schema_cannot_accept_a_custom_destination_or_session_credentials() {
        let forged = br#"{"version":1,"next_id":1,"rows":[],"queues":[],"destination":"other"}"#;
        assert!(serde_json::from_slice::<State>(forged).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuse_link_even_if_its_target_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("nonexistent"), &link).unwrap();
        assert!(regular_or_missing(&link).is_err());
    }

    #[test]
    fn custom_default_directory_persists_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom default");
        fs::create_dir(&custom).unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let saved = profile
            .save_download_settings(&custom.to_string_lossy())
            .unwrap();
        assert_eq!(
            files::path_key(Path::new(&saved.default_dir)),
            files::path_key(&custom)
        );
        drop(profile);

        let reopened = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut core).unwrap();
        assert_eq!(
            files::path_key(&reopened.resolve_download_dir("").unwrap()),
            files::path_key(&custom)
        );
        let listed = reopened.load_download_settings().unwrap();
        assert_eq!(
            files::path_key(Path::new(&listed.default_dir)),
            files::path_key(&custom)
        );

        // Empty input clears the override back to the private downloads directory.
        let reset = reopened.save_download_settings("").unwrap();
        assert_eq!(
            files::path_key(Path::new(&reset.default_dir)),
            files::path_key(&reopened.downloads)
        );
        assert!(reopened.resolve_download_dir("").is_ok());
    }

    #[test]
    fn download_settings_reject_unknown_fields_traversal_and_private_overlap() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let path = profile.data.join(DOWNLOAD_SETTINGS);
        mdm_ipc::private_write(&path, br#"{"default_dir":"","unexpected":true}"#).unwrap();
        assert!(profile.load_download_settings().is_err());
        mdm_ipc::private_write(
            &path,
            format!("{{\"default_dir\":{:?}}}", profile.data.to_string_lossy()).as_bytes(),
        )
        .unwrap();
        assert!(profile.load_download_settings().is_err());
        mdm_ipc::private_write(&path, br#"{"default_dir":"relative\\dir"}"#).unwrap();
        assert!(profile.load_download_settings().is_err());
        assert!(
            profile
                .save_download_settings(&profile.data.to_string_lossy())
                .is_err()
        );
    }

    #[test]
    fn queue_remains_v1_while_task_destinations_and_identities_use_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let first_dir = base.join("first");
        let second_dir = base.join("second");
        fs::create_dir(&first_dir).unwrap();
        fs::create_dir(&second_dir).unwrap();
        fs::write(first_dir.join("same.bin"), b"first").unwrap();
        fs::write(second_dir.join("same.bin"), b"second").unwrap();

        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        let first = task(
            1,
            "https://example.test/one.bin",
            &first_dir,
            "same.bin",
            Status::Complete,
        );
        let second = task(
            2,
            "https://example.test/two.bin",
            &second_dir,
            "same.bin",
            Status::Complete,
        );
        let first_id = files::current_identity(&first.dest).unwrap().unwrap();
        let second_id = files::current_identity(&second.dest).unwrap().unwrap();
        core.items = vec![first, second];
        core.next_id = 3;
        profile.save(&core).unwrap();

        // The queue file itself stays exactly in the earlier v1 row shape.
        let queue: Value =
            serde_json::from_slice(&fs::read(profile.data.join(FILE)).unwrap()).unwrap();
        assert_eq!(queue["version"], 1);
        for row in queue["rows"].as_array().unwrap() {
            let keys: HashSet<_> = row
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                HashSet::from([
                    "attempted",
                    "category",
                    "held",
                    "id",
                    "name",
                    "size",
                    "status",
                    "url"
                ])
            );
            assert!(row.get("dir").is_none());
            assert!(row.get("identity").is_none());
        }
        assert!(profile.data.join(TASK_FILES).is_file());
        drop(profile);

        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut restored).unwrap();
        assert_eq!(restored.items.len(), 2);
        assert_eq!(
            files::path_key(&restored.items[0].dest.parent().unwrap()),
            files::path_key(&first_dir)
        );
        assert_eq!(
            files::path_key(&restored.items[1].dest.parent().unwrap()),
            files::path_key(&second_dir)
        );
        assert!(restored.items.iter().all(|i| i.status == Status::Complete));
        assert_eq!(reopened.identity(1), Some(first_id));
        assert_eq!(reopened.identity(2), Some(second_id));
        assert!(!reopened.identity_needs_persist(1));
        assert!(!reopened.identity_needs_persist(2));
    }

    #[test]
    fn restart_rejects_replaced_or_truncated_finished_files_without_overwriting_identity() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        let finished = custom.join("finished.bin");
        fs::write(&finished, b"original").unwrap();
        let original_id = files::current_identity(&finished).unwrap().unwrap();

        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        core.items = vec![task(
            1,
            "https://example.test/finished.bin",
            &custom,
            "finished.bin",
            Status::Complete,
        )];
        core.next_id = 2;
        profile.save(&core).unwrap();
        drop(profile);

        let moved = custom.join("original-kept.bin");
        fs::rename(&finished, &moved).unwrap();
        fs::write(&finished, b"replaced").unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut restored).unwrap();
        assert_eq!(restored.items[0].status, Status::Error);
        assert!(
            restored.items[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("changed"))
        );
        assert_eq!(reopened.identity(1), Some(original_id.clone()));
        assert_eq!(fs::read(&finished).unwrap(), b"replaced");

        // Saving the error record must not overwrite the stored original identity.
        reopened.save(&restored).unwrap();
        let stored: Value =
            serde_json::from_slice(&fs::read(reopened.data.join(TASK_FILES)).unwrap()).unwrap();
        let stored_identity: FileIdentity =
            serde_json::from_value(stored["rows"][0]["identity"].clone()).unwrap();
        assert_eq!(stored_identity, original_id);
        assert_eq!(stored["rows"][0]["dir"], custom.to_string_lossy().as_ref());
    }

    #[test]
    fn private_task_files_reject_corruption_unknown_fields_links_and_forged_paths() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        fs::write(custom.join("file.bin"), b"bytes").unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        core.items = vec![task(
            1,
            "https://example.test/file.bin",
            &custom,
            "file.bin",
            Status::Complete,
        )];
        core.next_id = 2;
        profile.save(&core).unwrap();
        drop(profile);

        let task_file = base
            .join("Fucha")
            .join(OWNED_DIR)
            .join("data")
            .join(TASK_FILES);
        let valid = fs::read(&task_file).unwrap();

        fs::write(&task_file, b"not json").unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
        drop(reopened);

        let mut unknown: Value = serde_json::from_slice(&valid).unwrap();
        unknown["unexpected"] = Value::Bool(true);
        mdm_ipc::private_write(&task_file, &serde_json::to_vec(&unknown).unwrap()).unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
        drop(reopened);

        let mut private: Value = serde_json::from_slice(&valid).unwrap();
        private["rows"][0]["dir"] = Value::String(
            base.join("Fucha")
                .join(OWNED_DIR)
                .join("data")
                .to_string_lossy()
                .into_owned(),
        );
        mdm_ipc::private_write(&task_file, &serde_json::to_vec(&private).unwrap()).unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
        drop(reopened);

        let mut traversal: Value = serde_json::from_slice(&valid).unwrap();
        traversal["rows"][0]["dir"] = Value::String(format!("{}\\..\\escape", custom.display()));
        mdm_ipc::private_write(&task_file, &serde_json::to_vec(&traversal).unwrap()).unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
        drop(reopened);

        let mut renamed: Value = serde_json::from_slice(&valid).unwrap();
        renamed["rows"][0]["name"] = Value::String("other.bin".into());
        mdm_ipc::private_write(&task_file, &serde_json::to_vec(&renamed).unwrap()).unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
        drop(reopened);

        mdm_ipc::private_write(&task_file, &valid).unwrap();
        let alias = base.join("task-files-alias.json");
        fs::hard_link(&task_file, &alias).unwrap();
        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        assert!(reopened.restore(&mut restored).is_err());
    }

    #[test]
    fn explicit_unverified_identity_is_never_upgraded_to_trusted_on_restart() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        fs::write(custom.join("file.bin"), b"bytes").unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        core.items = vec![task(
            1,
            "https://example.test/file.bin",
            &custom,
            "file.bin",
            Status::Complete,
        )];
        core.next_id = 2;
        profile.save(&core).unwrap();
        let path = profile.data.join(TASK_FILES);
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["rows"][0]["identity"] = Value::Null;
        mdm_ipc::private_write(&path, &serde_json::to_vec(&value).unwrap()).unwrap();
        drop(profile);

        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut restored).unwrap();
        assert_eq!(restored.items[0].status, Status::Error);
        assert!(reopened.identity(1).is_none());
        assert!(!reopened.identity_needs_persist(1));
    }

    #[test]
    fn legacy_queue_without_sidecar_captures_identity_once_then_persists_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let finished = profile.downloads.join("legacy.bin");
        fs::write(&finished, b"legacy bytes").unwrap();
        let legacy = State {
            version: 1,
            next_id: 2,
            rows: vec![Row {
                id: 1,
                url: "https://example.test/legacy.bin".into(),
                name: "legacy.bin".into(),
                category: Category::General,
                status: SavedStatus::Complete,
                attempted: true,
                held: false,
                size: Some(12),
            }],
            queues: vec![Vec::new(), Vec::new()],
        };
        mdm_ipc::private_write(
            &profile.data.join(FILE),
            &serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();

        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        profile.restore(&mut core).unwrap();
        assert_eq!(core.items[0].status, Status::Complete);
        let captured = profile.identity(1).unwrap();
        assert!(profile.identity_needs_persist(1));

        profile.save(&core).unwrap();
        assert!(!profile.identity_needs_persist(1));
        let sidecar: Value =
            serde_json::from_slice(&fs::read(profile.data.join(TASK_FILES)).unwrap()).unwrap();
        assert_eq!(sidecar["rows"].as_array().unwrap().len(), 1);
        let saved: FileIdentity =
            serde_json::from_value(sidecar["rows"][0]["identity"].clone()).unwrap();
        assert_eq!(saved, captured);
    }

    #[test]
    fn extra_sidecar_rows_from_an_interrupted_save_are_ignored_then_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        fs::write(custom.join("one.bin"), b"one").unwrap();
        fs::write(custom.join("two.bin"), b"two").unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        core.items = vec![task(
            1,
            "https://example.test/one.bin",
            &custom,
            "one.bin",
            Status::Complete,
        )];
        core.next_id = 2;
        profile.save(&core).unwrap();
        let queue_path = profile.data.join(FILE);
        let task_file = profile.data.join(TASK_FILES);
        let sidecar_with_old = fs::read(&task_file).unwrap();
        drop(profile);

        // Simulate a crash after a newer queue without task 1 was committed, while the task
        // sidecar still contains the temporary union row for task 1.
        let empty = State {
            version: VERSION,
            next_id: 2,
            rows: Vec::new(),
            queues: vec![Vec::new(), Vec::new()],
        };
        mdm_ipc::private_write(&queue_path, &serde_json::to_vec(&empty).unwrap()).unwrap();
        mdm_ipc::private_write(&task_file, &sidecar_with_old).unwrap();

        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut restored).unwrap();
        assert!(restored.items.is_empty());

        restored.items.push(task(
            2,
            "https://example.test/two.bin",
            &custom,
            "two.bin",
            Status::Complete,
        ));
        restored.next_id = 3;
        reopened.save(&restored).unwrap();
        let sidecar: Value = serde_json::from_slice(&fs::read(&task_file).unwrap()).unwrap();
        let ids: Vec<u64> = sidecar["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, vec![2]);
    }

    #[test]
    fn legacy_mdm_lists_are_neither_read_nor_rewritten_by_the_owned_queue() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        fs::write(custom.join("one.bin"), b"one").unwrap();
        let profile = Profile::test_owned(&base).unwrap();
        let rt = runtime();
        let mut core = super::super::make_core(rt.handle().clone(), profile.downloads.clone());
        core.items = vec![task(
            1,
            "https://example.test/one.bin",
            &custom,
            "one.bin",
            Status::Complete,
        )];
        core.next_id = 2;
        profile.save(&core).unwrap();

        // Standalone stores use their own versioned names, never MDM's lists or backups.
        let old = br#"{"version":1,"saved_by":"old","downloads":[{"id":99}]}"#;
        let newer = br#"{"version":2,"saved_by":"new","downloads":[{"id":100}]}"#;
        let old_path = profile.data.join("downloads.json");
        let backup_path = profile.data.join("downloads.json.newest.bak");
        mdm_ipc::private_write(&old_path, old).unwrap();
        mdm_ipc::private_write(&backup_path, newer).unwrap();
        drop(profile);

        let reopened = Profile::test_owned(&base).unwrap();
        let mut restored = super::super::make_core(rt.handle().clone(), reopened.downloads.clone());
        reopened.restore(&mut restored).unwrap();
        let ids: Vec<u64> = restored.items.iter().map(|item| item.id).collect();
        assert_eq!(ids, vec![1]);
        reopened.save(&restored).unwrap();
        assert_eq!(fs::read(&old_path).unwrap(), old);
        assert_eq!(fs::read(&backup_path).unwrap(), newer);
    }
}
