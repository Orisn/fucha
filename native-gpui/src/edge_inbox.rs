//! Isolated, explicit browser handoff mailbox and native-messaging host.
//!
//! The browser extension sends only the public download URL and file name. No cookies, headers,
//! passwords or browser profile data cross this boundary. A browser download is cancelled only
//! after the running standalone GUI has successfully added the task to its owned core.
#![allow(dead_code)] // Built from both the host path and the GUI worker, which use opposite sides.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};

pub const HOST: &str = "com.fucha.download_link";
pub const EXTENSION_ID: &str = "mkldnecifpmjfpiojfiikdnelphmnfhf";
pub const ORIGIN: &str = "chrome-extension://mkldnecifpmjfpiojfiikdnelphmnfhf/";
pub const VERSION: u32 = 2;
pub const CAP: usize = 8192;

const ROOT: &str = "browser-handoff-v1";
const PERMISSION: &str = "permission.json";
const REQUESTS: &str = "requests";
const RESPONSES: &str = "responses";
const LOCK: &str = "inbox.lock";
const HEARTBEAT: &str = "worker.heartbeat";
const WAKE_LOCK: &str = "wake.lock";
const COLD_WAIT: Duration = Duration::from_secs(8);
const OFFER_LIFETIME: Duration = Duration::from_secs(18);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub filename: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Accepted,
    Unavailable,
    Refused,
}

impl Outcome {
    pub fn accepted(self) -> bool {
        self == Self::Accepted
    }
    fn code(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Unavailable => "unavailable",
            Self::Refused => "refused",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permission {
    version: u32,
    origin: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incoming {
    version: u32,
    action: String,
    url: String,
    #[serde(default)]
    filename: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredResponse {
    version: u32,
    result: Outcome,
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub heartbeat_age: Duration,
    pub heartbeat_wait: Duration,
    pub response_wait: Duration,
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            heartbeat_age: Duration::from_secs(3),
            heartbeat_wait: Duration::from_millis(900),
            response_wait: Duration::from_secs(7),
            poll: Duration::from_millis(25),
        }
    }
}

pub struct Inbox {
    dir: PathBuf,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}
pub(crate) fn check_dir(parent: &Path, leaf: &str) -> io::Result<PathBuf> {
    let path = parent.join(leaf);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || !ordinary(&meta) || path.canonicalize()? != path {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata(parent)?.uid() {
            return Err(invalid());
        }
    }
    Ok(path)
}
pub(crate) fn own_dir(parent: &Path, leaf: &str) -> io::Result<PathBuf> {
    let path = parent.join(leaf);
    #[allow(unused_mut)]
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
    check_dir(parent, leaf)
}
pub(crate) fn check_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && ordinary(&m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.nlink() != 1 {
                    return Err(invalid());
                }
            }
            Ok(Some(m))
        }
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    if check_file(path)?.is_none() {
        return Ok(None);
    }
    let mut data = Vec::new();
    File::open(path)?
        .take((CAP + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > CAP {
        return Err(invalid());
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|_| invalid())
}
fn write_json_new<T: Serialize>(dir: &Path, path: &Path, value: &T) -> io::Result<()> {
    let mut scratch = tempfile::Builder::new()
        .prefix("pending-")
        .tempfile_in(dir)?;
    serde_json::to_writer(scratch.as_file_mut(), value).map_err(io::Error::other)?;
    scratch.as_file_mut().flush()?;
    scratch.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}
fn edge_origin(value: &str) -> bool {
    value
        .strip_prefix("chrome-extension://")
        .and_then(|v| v.strip_suffix('/'))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|ch| (b'a'..=b'p').contains(&ch)))
}
fn offer_id(id: &str) -> bool {
    (6..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
pub(crate) fn acceptable_link(value: &str) -> Option<String> {
    if value.len() > 4096 || value.chars().any(char::is_control) || value.trim() != value {
        return None;
    }
    let mut uri = url::Url::parse(value).ok()?;
    if !matches!(uri.scheme(), "https" | "http")
        || !uri.has_host()
        || !uri.username().is_empty()
        || uri.password().is_some()
    {
        return None;
    }
    uri.set_fragment(None);
    Some(uri.into())
}
fn clean_filename(value: &str) -> String {
    let base = value.rsplit(['/', '\\']).next().unwrap_or("");
    let trimmed = base.trim().trim_end_matches(['.', ' ']);
    let cleaned: String = trimmed
        .chars()
        .filter(|ch| !ch.is_control())
        .take(180)
        .collect();
    if matches!(cleaned.as_str(), "" | "." | "..") {
        String::new()
    } else {
        cleaned
    }
}
fn valid_filename(value: &str) -> bool {
    clean_filename(value) == value
}

impl Inbox {
    pub fn user() -> io::Result<Self> {
        Self::at(&dirs::data_local_dir().ok_or(io::ErrorKind::NotFound)?)
    }

    /// Create only Fucha's private mailbox directories. The caller writes permission last.
    pub fn create_at(local: &Path) -> io::Result<Self> {
        let base = local.canonicalize()?;
        let product = own_dir(&base, "Fucha")?;
        let dir = own_dir(&product, ROOT)?;
        let _ = own_dir(&dir, REQUESTS)?;
        let _ = own_dir(&dir, RESPONSES)?;
        Ok(Self { dir })
    }

    pub fn at(local: &Path) -> io::Result<Self> {
        let base = local.canonicalize()?;
        let product = check_dir(&base, "Fucha")?;
        let dir = check_dir(&product, ROOT)?;
        let _ = check_dir(&dir, REQUESTS)?;
        let _ = check_dir(&dir, RESPONSES)?;
        let permissions = Self::enabled(&dir)?;
        if permissions.origin != ORIGIN {
            return Err(invalid());
        }
        Ok(Self { dir })
    }

    fn enabled(dir: &Path) -> io::Result<Permission> {
        let config: Permission =
            read_json(&dir.join(PERMISSION))?.ok_or(io::ErrorKind::NotFound)?;
        if config.version != VERSION || !edge_origin(&config.origin) {
            return Err(invalid());
        }
        Ok(config)
    }

    pub fn write_permission(&self) -> io::Result<()> {
        let path = self.dir.join(PERMISSION);
        if check_file(&path)?.is_some() {
            fs::remove_file(&path)?;
        }
        write_json_new(
            &self.dir,
            &path,
            &serde_json::json!({"version": VERSION, "origin": ORIGIN}),
        )
    }

    pub fn remove_permission(&self) {
        let path = self.dir.join(PERMISSION);
        if check_file(&path).ok().flatten().is_some() {
            let _ = fs::remove_file(path);
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn lock(&self) -> io::Result<File> {
        if self.dir.canonicalize()? != self.dir {
            return Err(invalid());
        }
        let path = self.dir.join(LOCK);
        check_file(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(io::Error::from)?;
        let permission = Self::enabled(&self.dir)?;
        if permission.origin != ORIGIN {
            return Err(invalid());
        }
        Ok(file)
    }

    fn request_dir(&self) -> io::Result<PathBuf> {
        check_dir(&self.dir, REQUESTS)
    }
    fn response_dir(&self) -> io::Result<PathBuf> {
        check_dir(&self.dir, RESPONSES)
    }

    fn request_ids(&self) -> io::Result<Vec<String>> {
        let dir = self.request_dir()?;
        let mut ids = Vec::new();
        for item in fs::read_dir(dir)? {
            let item = item?;
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            if offer_id(id) {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    fn response_path(&self, id: &str) -> io::Result<PathBuf> {
        if !offer_id(id) {
            return Err(invalid());
        }
        Ok(self.response_dir()?.join(format!("{id}.json")))
    }
    fn request_path(&self, id: &str) -> io::Result<PathBuf> {
        if !offer_id(id) {
            return Err(invalid());
        }
        Ok(self.request_dir()?.join(format!("{id}.json")))
    }

    pub fn has_requests(&self) -> io::Result<bool> {
        Ok(self.request_ids()?.first().is_some())
    }

    fn enqueue(&self, origin: &str, incoming: Incoming) -> io::Result<Option<Request>> {
        if incoming.version != VERSION || incoming.action != "download" || !edge_origin(origin) {
            return Ok(None);
        }
        let Some(url) = acceptable_link(&incoming.url) else {
            return Ok(None);
        };
        let filename = clean_filename(&incoming.filename);
        // Independent browser processes may offer files simultaneously. Do not reject the
        // second valid request merely because a first admission holds the mailbox briefly.
        let deadline = Instant::now() + Duration::from_secs(2);
        let _lock = loop {
            match self.lock() {
                Ok(lock) => break lock,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        };
        if Self::enabled(&self.dir)?.origin != origin {
            return Ok(None);
        }
        let requests = self.request_dir()?;
        let mut scratch = tempfile::Builder::new()
            .prefix("pending-")
            .tempfile_in(&self.dir)?;
        let id = scratch
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("pending-"))
            .filter(|id| offer_id(id))
            .ok_or_else(invalid)?
            .to_owned();
        let request = Request {
            version: VERSION,
            id: id.clone(),
            url,
            filename,
        };
        serde_json::to_writer(scratch.as_file_mut(), &request).map_err(io::Error::other)?;
        scratch.as_file_mut().flush()?;
        scratch
            .persist_noclobber(requests.join(format!("{id}.json")))
            .map_err(|e| e.error)?;
        Ok(Some(request))
    }

    /// Process at most one queued browser request while holding the mailbox lock. Keeping the
    /// lock across `handler` makes timeout cancellation and core acceptance mutually exclusive.
    pub fn service_one(
        &self,
        handler: impl FnOnce(&Request) -> Outcome,
    ) -> io::Result<Option<(Option<Request>, Outcome)>> {
        let _lock = self.lock()?;
        let Some(id) = self.request_ids()?.into_iter().next() else {
            return Ok(None);
        };
        let path = self.request_path(&id)?;
        // Never replay an old orphan on a later cold launch after its browser was closed.
        let fresh = check_file(&path)?
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age <= OFFER_LIFETIME);
        if !fresh {
            fs::remove_file(&path)?;
            return Ok(Some((None, Outcome::Unavailable)));
        }
        let parsed = read_json::<Request>(&path);
        let outcome = match parsed {
            Ok(Some(request))
                if request.version == VERSION
                    && request.id == id
                    && acceptable_link(&request.url).as_deref() == Some(request.url.as_str())
                    && valid_filename(&request.filename) =>
            {
                let outcome = handler(&request);
                let responses = self.response_dir()?;
                write_json_new(
                    &responses,
                    &responses.join(format!("{id}.json")),
                    &StoredResponse {
                        version: VERSION,
                        result: outcome,
                    },
                )?;
                let _ = fs::remove_file(&path);
                return Ok(Some((Some(request), outcome)));
            }
            _ => Outcome::Refused,
        };
        let responses = self.response_dir()?;
        write_json_new(
            &responses,
            &responses.join(format!("{id}.json")),
            &StoredResponse {
                version: VERSION,
                result: outcome,
            },
        )?;
        let _ = fs::remove_file(&path);
        Ok(Some((None, outcome)))
    }

    fn take_response(&self, id: &str) -> io::Result<Option<Outcome>> {
        let _lock = self.lock()?;
        let path = self.response_path(id)?;
        let Some(response) = read_json::<StoredResponse>(&path)? else {
            return Ok(None);
        };
        let _ = fs::remove_file(path);
        if response.version != VERSION {
            return Err(invalid());
        }
        Ok(Some(response.result))
    }

    fn cancel_or_response(&self, id: &str) -> io::Result<Option<Outcome>> {
        // A GUI worker may hold this lock while waiting for the core receipt. Wait for that
        // in-flight decision instead of cancelling underneath it and creating a duplicate.
        let deadline = Instant::now() + Duration::from_secs(6);
        let _lock = loop {
            match self.lock() {
                Ok(lock) => break lock,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        };
        let response_path = self.response_path(id)?;
        if let Some(response) = read_json::<StoredResponse>(&response_path)? {
            let _ = fs::remove_file(response_path);
            if response.version == VERSION {
                return Ok(Some(response.result));
            }
            return Err(invalid());
        }
        let request = self.request_path(id)?;
        if check_file(&request)?.is_some() {
            let _ = fs::remove_file(request);
        }
        Ok(None)
    }

    pub fn clear_pending(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        for (dir, suffix) in [
            (self.request_dir()?, ".json"),
            (self.response_dir()?, ".json"),
        ] {
            for item in fs::read_dir(dir)? {
                let item = item?;
                let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Some(id) = name.strip_suffix(suffix) else {
                    continue;
                };
                if offer_id(id) && check_file(&item.path())?.is_some() {
                    let _ = fs::remove_file(item.path());
                }
            }
        }
        self.clear_heartbeat();
        Ok(())
    }

    pub fn touch_heartbeat(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        let path = self.dir.join(HEARTBEAT);
        check_file(&path)?;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        file.write_all(b"2")?;
        file.flush()
    }

    pub fn clear_heartbeat(&self) {
        let path = self.dir.join(HEARTBEAT);
        if check_file(&path).ok().flatten().is_some() {
            let _ = fs::remove_file(path);
        }
    }

    pub fn heartbeat_fresh(&self, within: Duration) -> bool {
        let Ok(meta) = fs::symlink_metadata(self.dir.join(HEARTBEAT)) else {
            return false;
        };
        if !meta.is_file() || !ordinary(&meta) {
            return false;
        }
        let Ok(modified) = meta.modified() else {
            return false;
        };
        SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age <= within)
    }

    fn await_with_wake(
        &self,
        id: &str,
        mut timing: Timing,
        wake: Option<&dyn Fn() -> io::Result<bool>>,
    ) -> Outcome {
        let mut leader = None;
        if let Some(launch) = wake {
            let gate = self.dir.join(WAKE_LOCK);
            let lock_result = check_file(&gate).and_then(|_| {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&gate)?;
                file.try_lock().map_err(io::Error::from)?;
                Ok(file)
            });
            match lock_result {
                Ok(file) => match launch() {
                    Ok(true) => {
                        timing.heartbeat_wait = COLD_WAIT;
                        leader = Some(file);
                    }
                    Ok(false) => {} // Existing GUI holds the primary lock; no window restore.
                    Err(_) => {}    // Normal bounded browser fallback still wins.
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    timing.heartbeat_wait = COLD_WAIT;
                }
                Err(_) => {}
            }
        }
        let result = self.await_response(id, timing);
        drop(leader);
        result
    }

    fn await_response(&self, id: &str, timing: Timing) -> Outcome {
        if !self.heartbeat_fresh(timing.heartbeat_age) {
            let grace = Instant::now() + timing.heartbeat_wait;
            while Instant::now() < grace {
                if self.heartbeat_fresh(timing.heartbeat_age) {
                    break;
                }
                thread::sleep(timing.poll);
            }
        }
        if !self.heartbeat_fresh(timing.heartbeat_age) {
            return self
                .cancel_or_response(id)
                .ok()
                .flatten()
                .unwrap_or(Outcome::Unavailable);
        }
        let deadline = Instant::now() + timing.response_wait;
        loop {
            match self.take_response(id) {
                Ok(Some(outcome)) => return outcome,
                Ok(None) if Instant::now() < deadline => thread::sleep(timing.poll),
                Ok(None) => {
                    return self
                        .cancel_or_response(id)
                        .ok()
                        .flatten()
                        .unwrap_or(Outcome::Unavailable);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(timing.poll);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return self
                        .cancel_or_response(id)
                        .ok()
                        .flatten()
                        .unwrap_or(Outcome::Unavailable);
                }
                Err(_) => return Outcome::Unavailable,
            }
        }
    }
}

fn frame(input: &mut impl Read) -> io::Result<Incoming> {
    let mut n = [0; 4];
    input.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n == 0 || n > CAP {
        return Err(invalid());
    }
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

fn write_frame(output: &mut impl Write, outcome: Outcome) -> io::Result<()> {
    // Never return the received address, a local path or a secret to the page/console.
    let payload = serde_json::to_vec(&serde_json::json!({
        "version": VERSION,
        "ok": outcome.accepted(),
        "result": outcome.code(),
    }))
    .map_err(io::Error::other)?;
    output.write_all(&(payload.len() as u32).to_le_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

fn valid_host_args(args: &[String]) -> Option<&str> {
    let origin = args.first()?.as_str();
    if !edge_origin(origin) {
        return None;
    }
    if let Some(parent) = args.get(1)
        && !parent.strip_prefix("--parent-window=").is_some_and(|v| {
            !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit())
        })
    {
        return None;
    }
    if args.len() > 2 {
        return None;
    }
    Some(origin)
}

pub fn is_native_host_invocation(args: &[String]) -> bool {
    args.first()
        .is_some_and(|arg| arg.starts_with("chrome-extension://"))
}

pub fn serve_native(
    inbox: &Inbox,
    args: &[String],
    input: &mut impl Read,
    output: &mut impl Write,
    timing: Timing,
) -> io::Result<Outcome> {
    serve_with_wake(inbox, args, input, output, timing, None)
}

fn serve_with_wake(
    inbox: &Inbox,
    args: &[String],
    input: &mut impl Read,
    output: &mut impl Write,
    timing: Timing,
    wake: Option<&dyn Fn() -> io::Result<bool>>,
) -> io::Result<Outcome> {
    let Some(origin) = valid_host_args(args) else {
        write_frame(output, Outcome::Refused)?;
        return Ok(Outcome::Refused);
    };
    let incoming = match frame(input) {
        Ok(message) => message,
        Err(_) => {
            write_frame(output, Outcome::Refused)?;
            return Ok(Outcome::Refused);
        }
    };
    let outcome = match inbox.enqueue(origin, incoming) {
        Ok(Some(request)) => inbox.await_with_wake(&request.id, timing, wake),
        Ok(None) => Outcome::Refused,
        Err(_) => Outcome::Unavailable,
    };
    write_frame(output, outcome)?;
    Ok(outcome)
}

pub fn run_native_host(args: &[String]) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let Ok(inbox) = Inbox::user() else {
        // The extension treats an unavailable host as a reason to keep the browser download.
        return write_frame(&mut output, Outcome::Unavailable);
    };
    #[cfg(all(windows, feature = "standalone-distribution"))]
    let wake: Option<&dyn Fn() -> io::Result<bool>> = crate::settings::Preferences::load_owned()
        .ok()
        .filter(|p| p.browser_wake_allowed())
        .map(|_| {
            &crate::standalone_distribution::wake_for_browser as &dyn Fn() -> io::Result<bool>
        });
    #[cfg(not(all(windows, feature = "standalone-distribution")))]
    let wake = None;
    serve_with_wake(
        &inbox,
        args,
        &mut input,
        &mut output,
        Timing::default(),
        wake,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root() -> (tempfile::TempDir, Inbox) {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::create_at(dir.path()).unwrap();
        inbox.write_permission().unwrap();
        let inbox = Inbox::at(dir.path()).unwrap();
        (dir, inbox)
    }
    fn args() -> Vec<String> {
        vec![ORIGIN.to_owned(), "--parent-window=42".to_owned()]
    }
    fn framed(json: &[u8]) -> Vec<u8> {
        let mut msg = (json.len() as u32).to_le_bytes().to_vec();
        msg.extend_from_slice(json);
        msg
    }
    fn reply(bytes: &[u8]) -> serde_json::Value {
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        serde_json::from_slice(&bytes[4..4 + len]).unwrap()
    }
    fn fast_timing() -> Timing {
        Timing {
            heartbeat_age: Duration::from_secs(2),
            heartbeat_wait: Duration::from_millis(120),
            response_wait: Duration::from_millis(800),
            poll: Duration::from_millis(5),
        }
    }

    #[test]
    fn cold_offer_authorizes_one_wake_then_waits_for_startup() {
        use std::cell::Cell;
        let (root, inbox) = test_root();
        let base = root.path().to_path_buf();
        let calls = Cell::new(0);
        let launch = || {
            calls.set(calls.get() + 1);
            let dir = base.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(145));
                let w = Inbox::at(&dir).unwrap();
                w.touch_heartbeat().unwrap();
                let until = Instant::now() + Duration::from_secs(2);
                loop {
                    if matches!(w.service_one(|_| Outcome::Accepted), Ok(Some(_))) {
                        break;
                    }
                    assert!(Instant::now() < until);
                    thread::sleep(Duration::from_millis(2));
                }
            });
            Ok(true)
        };
        let msg = framed(
            br#"{"version":2,"action":"download","url":"https://example.invalid/fixture.txt"}"#,
        );
        let mut out = Vec::new();
        let result = serve_with_wake(
            &inbox,
            &args(),
            &mut msg.as_slice(),
            &mut out,
            fast_timing(),
            Some(&launch),
        )
        .unwrap();
        assert_eq!(result, Outcome::Accepted);
        assert_eq!(calls.get(), 1);
        assert!(!inbox.has_requests().unwrap());
    }

    #[test]
    fn invalid_or_unpermitted_offer_never_calls_wake() {
        let (_root, inbox) = test_root();
        let launch = || -> io::Result<bool> { panic!("invalid input must never launch an app") };
        for (origin, url) in [
            (ORIGIN, "file:///test"),
            (
                "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/",
                "https://example.invalid/test",
            ),
        ] {
            let j = serde_json::json!({"version":VERSION,"action":"download","url":url});
            let msg = framed(j.to_string().as_bytes());
            let mut out = Vec::new();
            assert_eq!(
                serve_with_wake(
                    &inbox,
                    &[origin.into()],
                    &mut msg.as_slice(),
                    &mut out,
                    fast_timing(),
                    Some(&launch)
                )
                .unwrap(),
                Outcome::Refused
            );
        }
    }

    #[test]
    fn expired_orphan_is_not_replayed_after_restart() {
        let (_root, inbox) = test_root();
        let item = inbox
            .enqueue(
                ORIGIN,
                Incoming {
                    version: VERSION,
                    action: "download".into(),
                    url: "https://example.invalid/expired".into(),
                    filename: String::new(),
                },
            )
            .unwrap()
            .unwrap();
        let path = inbox.request_path(&item.id).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - OFFER_LIFETIME - Duration::from_secs(2))
            .unwrap();
        let result = inbox
            .service_one(|_| panic!("stale downloads must not be added"))
            .unwrap()
            .unwrap();
        assert_eq!(result.1, Outcome::Unavailable);
        assert!(!path.exists());
    }

    #[test]
    fn browser_download_reaches_core_then_host_accepts_and_cancels() {
        let (_dir, inbox) = test_root();
        inbox.touch_heartbeat().unwrap();
        let message = r#"{"version":2,"action":"download","url":"https://example.invalid/file?token=public#frag","filename":"../报告.zip"}"#.as_bytes();
        // Hold the lock in the GUI worker while the host deposits and waits for the core receipt.
        let worker = std::thread::spawn({
            let dir = _dir.path().to_path_buf();
            move || {
                let inbox = Inbox::at(&dir).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    match inbox.service_one(|request| {
                        assert_eq!(request.url, "https://example.invalid/file?token=public");
                        assert_eq!(request.filename, "报告.zip");
                        Outcome::Accepted
                    }) {
                        Ok(Some((Some(request), outcome))) => {
                            assert!(outcome.accepted());
                            return request;
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => panic!("unexpected inbox error: {e}"),
                    }
                    if Instant::now() >= deadline {
                        panic!("browser request never arrived");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let input = framed(message);
        let mut output = Vec::new();
        let outcome = serve_native(
            &inbox,
            &args(),
            &mut input.as_slice(),
            &mut output,
            fast_timing(),
        )
        .unwrap();
        assert_eq!(outcome, Outcome::Accepted);
        let body = reply(&output);
        assert_eq!(body["version"], VERSION);
        assert_eq!(body["ok"], true);
        assert_eq!(body["result"], "accepted");
        assert!(body.get("url").is_none());
        worker.join().unwrap();
        assert!(!inbox.has_requests().unwrap());
    }

    #[test]
    fn failed_core_handoff_returns_negative_and_leaves_no_request() {
        let (_dir, inbox) = test_root();
        inbox.touch_heartbeat().unwrap();
        let worker = std::thread::spawn({
            let dir = _dir.path().to_path_buf();
            move || {
                let inbox = Inbox::at(&dir).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    match inbox.service_one(|_| Outcome::Refused) {
                        Ok(Some((_, outcome))) => {
                            assert_eq!(outcome, Outcome::Refused);
                            return;
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => panic!("unexpected inbox error: {e}"),
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                panic!("request never arrived");
            }
        });
        let input = framed(
            br#"{"version":2,"action":"download","url":"https://example.invalid/file","filename":"a.bin"}"#,
        );
        let mut output = Vec::new();
        let outcome = serve_native(
            &inbox,
            &args(),
            &mut input.as_slice(),
            &mut output,
            fast_timing(),
        )
        .unwrap();
        assert_eq!(outcome, Outcome::Refused);
        assert_eq!(reply(&output)["ok"], false);
        assert_eq!(reply(&output)["result"], "refused");
        worker.join().unwrap();
        assert!(!inbox.has_requests().unwrap());
    }

    #[test]
    fn unavailable_gui_times_out_and_browser_keeps_the_download() {
        let (_dir, inbox) = test_root();
        let input = framed(
            br#"{"version":2,"action":"download","url":"https://example.invalid/file","filename":"a.bin"}"#,
        );
        let mut output = Vec::new();
        let timing = Timing {
            heartbeat_wait: Duration::from_millis(40),
            ..fast_timing()
        };
        let outcome =
            serve_native(&inbox, &args(), &mut input.as_slice(), &mut output, timing).unwrap();
        assert_eq!(outcome, Outcome::Unavailable);
        assert_eq!(reply(&output)["ok"], false);
        assert_eq!(reply(&output)["result"], "unavailable");
        assert!(!inbox.has_requests().unwrap());
    }

    #[test]
    fn refuses_wrong_origin_login_data_and_extra_fields() {
        let (_dir, inbox) = test_root();
        inbox.touch_heartbeat().unwrap();
        let bad = [
            br#"{"version":2,"action":"download","url":"https://user:pass@example.invalid/file"}"#.as_slice(),
            br#"{"version":2,"action":"download","url":"file:///private"}"#,
            br#"{"version":2,"action":"download","url":"https://example.invalid/","cookies":"login"}"#,
            br#"{"version":2,"action":"download","url":"https://example.invalid/","headers":{"Cookie":"x"}}"#,
        ];
        for message in bad {
            let input = framed(message);
            let mut output = Vec::new();
            let outcome = serve_native(
                &inbox,
                &args(),
                &mut input.as_slice(),
                &mut output,
                fast_timing(),
            )
            .unwrap();
            assert_eq!(outcome, Outcome::Refused);
            assert_eq!(reply(&output)["ok"], false);
        }
        let input =
            framed(br#"{"version":2,"action":"download","url":"https://example.invalid/file"}"#);
        let mut output = Vec::new();
        let wrong = vec!["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/".to_owned()];
        assert_eq!(
            serve_native(
                &inbox,
                &wrong,
                &mut input.as_slice(),
                &mut output,
                fast_timing()
            )
            .unwrap(),
            Outcome::Refused
        );
        let mut output = Vec::new();
        let mut huge = framed(b"{}");
        huge[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        serve_native(
            &inbox,
            &args(),
            &mut huge.as_slice(),
            &mut output,
            fast_timing(),
        )
        .unwrap();
        assert_eq!(reply(&output)["result"], "refused");
        assert!(!inbox.has_requests().unwrap());
    }

    #[test]
    fn permission_file_is_required_and_contains_only_fixed_extension_origin() {
        let (dir, inbox) = test_root();
        assert_eq!(EXTENSION_ID.len(), 32);
        assert!(ORIGIN.ends_with('/'));
        let permission: serde_json::Value =
            serde_json::from_slice(&fs::read(inbox.dir().join(PERMISSION)).unwrap()).unwrap();
        assert_eq!(permission["version"], VERSION);
        assert_eq!(permission["origin"], ORIGIN);
        inbox.remove_permission();
        assert!(Inbox::at(dir.path()).is_err());
        assert!(!inbox.heartbeat_fresh(Duration::from_secs(60)));
    }

    #[test]
    fn queued_requests_are_processed_with_stable_ids() {
        let (_dir, inbox) = test_root();
        inbox.touch_heartbeat().unwrap();
        let worker = std::thread::spawn({
            let dir = _dir.path().to_path_buf();
            move || {
                let inbox = Inbox::at(&dir).unwrap();
                let mut seen = Vec::new();
                let deadline = Instant::now() + Duration::from_secs(2);
                while seen.len() < 2 && Instant::now() < deadline {
                    match inbox.service_one(|request| {
                        assert!(offer_id(&request.id));
                        Outcome::Accepted
                    }) {
                        Ok(Some((Some(req), outcome))) => {
                            assert!(outcome.accepted());
                            seen.push(req.filename);
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => panic!("unexpected inbox error: {e}"),
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
                seen
            }
        });
        for name in ["one.bin", "two.bin"] {
            let message = format!(
                r#"{{"version":2,"action":"download","url":"https://example.invalid/{name}","filename":"{name}"}}"#
            );
            let input = framed(message.as_bytes());
            let mut output = Vec::new();
            assert_eq!(
                serve_native(
                    &inbox,
                    &args(),
                    &mut input.as_slice(),
                    &mut output,
                    fast_timing()
                )
                .unwrap(),
                Outcome::Accepted
            );
        }
        let mut names = worker.join().unwrap();
        names.sort();
        assert_eq!(names, ["one.bin", "two.bin"]);
        assert!(!inbox.has_requests().unwrap());
    }
}
