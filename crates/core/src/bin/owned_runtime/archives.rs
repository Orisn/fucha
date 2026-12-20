//! Explicit in-process extraction for completed owned file tasks. No shell/7-Zip,
//! password prompts, network, source removal, automatic opening, or background rules.
use super::{Core, Profile, fail, files, profile, wire};
use mdm_core::model::Status;
use mdm_extract::{Error, Format, Limits, Report, Subfolder};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

const ROOT: &str = "extracted-v1";
const MAX_SOURCE: u64 = 2 << 30;
const MAX_OUTPUT: u64 = 8 << 30;
pub(super) struct Archives {
    downloads: PathBuf,
    active: Option<Work>,
    outcome: Value,
}
struct Work {
    id: u64,
    stop: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<Report, Error>>,
}

fn safe_source(downloads: &Path, name: &str, dest: &Path, size: Option<u64>) -> io::Result<u64> {
    let p = files::task_path(downloads, name).ok_or(io::ErrorKind::InvalidInput)?;
    if p != dest || p.canonicalize()? != p {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let bytes = profile::regular_or_missing(&p)?
        .ok_or(io::ErrorKind::NotFound)?
        .len();
    if bytes == 0 || bytes > MAX_SOURCE || size.is_some_and(|s| s != bytes) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}
fn new_output(downloads: &Path, id: u64) -> io::Result<PathBuf> {
    let root = profile::own_dir(downloads, ROOT)?;
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let name = format!("archive-{id}-{epoch}");
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        dir.mode(0o700);
    }
    dir.create(root.join(&name))?;
    profile::existing_dir(&root, &name)
}
fn limits(meta: u64, free: u64) -> Option<Limits> {
    let total = meta
        .saturating_mul(200)
        .max(32 << 20)
        .min(MAX_OUTPUT)
        .min(free.saturating_sub(mdm_engine::disk::MARGIN));
    (total > 0).then_some(Limits {
        total,
        entries: 10_000,
        depth: 24,
    })
}
fn extract_local(
    archive: &Path,
    dest: PathBuf,
    limits: Limits,
    stop: &AtomicBool,
    site: &str,
) -> Result<Report, Error> {
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    match Format::detect(archive)? {
        Some(
            Format::Zip | Format::Tar | Format::TarGz | Format::TarXz | Format::Gz | Format::Xz,
        ) => {}
        _ => return Err(Error::Unsupported),
    }
    let mut on_file = |p: &Path| mdm_platform::mark_downloaded(p, site, None);
    let mut policy = mdm_extract::Policy {
        dest,
        subfolder: Subfolder::Never,
        password: None,
        limits,
        tool: None,
        cancel: Some(stop),
        on_file: &mut on_file,
    };
    mdm_extract::extract(archive, &mut policy)
}
fn result_code(error: &Error) -> &'static str {
    match error {
        Error::NeedsPassword | Error::WrongPassword => "archive-password",
        Error::TooBig { .. } | Error::TooMany => "archive-limit",
        Error::Unsupported | Error::NoTool => "archive-format",
        Error::Cancelled => "archive-stopped",
        _ => "archive-failed",
    }
}
impl Archives {
    pub(super) fn new(p: &Profile) -> Self {
        Self {
            downloads: p.downloads.clone(),
            active: None,
            outcome: json!({"state":"idle"}),
        }
    }
    pub(super) fn start(&mut self, id: u64, core: &Core) -> Value {
        if self.active.is_some() {
            return fail("archive-busy");
        }
        if !(1..wire::TORRENT_FIRST).contains(&id) {
            return fail("archive-owned-file");
        }
        let Some(item) = core
            .items
            .iter()
            .find(|i| i.id == id && i.status == Status::Complete && i.live.is_none())
        else {
            return fail("archive-owned-file");
        };
        let Ok(meta) = safe_source(&self.downloads, &item.file_name, &item.dest, item.size) else {
            return fail("archive-owned-file");
        };
        let Some(free) = mdm_engine::disk::volume_of(&self.downloads).map(|v| v.free) else {
            return fail("archive-free-space");
        };
        let Some(limit) = limits(meta, free) else {
            return fail("archive-free-space");
        };
        let Ok(output) = new_output(&self.downloads, id) else {
            return fail("archive-failed");
        };
        // Keep the Mark-of-the-Web context without credentials or query/path fragments.
        let site = item.url.origin().ascii_serialization();
        let name = item.file_name.clone();
        let downloads = self.downloads.clone();
        let source = item.dest.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (send, reply) = mpsc::sync_channel(1);
        let start = std::thread::Builder::new()
            .name("fucha-owned-extract".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    safe_source(&downloads, &name, &source, Some(meta))?;
                    extract_local(&source, output, limit, &stop, &site)
                }))
                .unwrap_or(Err(Error::Unsupported));
                let _ = send.send(result);
            });
        if start.is_err() {
            return fail("archive-failed");
        }
        self.active = Some(Work {
            id,
            stop: cancel,
            reply,
        });
        self.outcome = json!({"id":id,"state":"working"});
        self.status()
    }
    pub(super) fn status(&self) -> Value {
        self.outcome.clone()
    }
    pub(super) fn stop(&mut self) {
        if let Some(w) = &self.active {
            w.stop.store(true, Ordering::Relaxed);
        }
    }
    pub(super) fn cancel(&mut self, id: u64) -> Value {
        if self.active.as_ref().is_some_and(|w| w.id == id) {
            self.stop();
        }
        self.status()
    }
    pub(super) fn busy(&self) -> bool {
        self.active.is_some()
    }
    pub(super) fn tick(&mut self) {
        let Some(w) = &self.active else {
            return;
        };
        let id = w.id;
        let result = match w.reply.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(Error::Unsupported),
        };
        self.outcome = match result {
            Ok(r) => {
                json!({"id":id,"state":"done","folder":r.folder,"files":r.files,"skipped":r.skipped.len()})
            }
            Err(e) => json!({"id":id,"state":"failed","code":result_code(&e)}),
        };
        self.active = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_fit_available_space_and_never_turn_into_unbounded_expansion() {
        assert!(limits(10, 0).is_none());
        assert_eq!(limits(MAX_SOURCE, u64::MAX).unwrap().total, MAX_OUTPUT);
        assert_eq!(limits(12, mdm_engine::disk::MARGIN + 9).unwrap().total, 9);
    }
    #[test]
    fn only_the_expected_owned_file_passes_preflight() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("report.gz");
        fs::write(&file, b"placeholder").unwrap();
        assert_eq!(
            safe_source(&root, "report.gz", &file, Some(11)).unwrap(),
            11
        );
        assert!(safe_source(&root, "report.gz", &file, Some(50)).is_err());
        assert!(safe_source(&root, "another.gz", &file, None).is_err());
        assert!(safe_source(&root, "missing.gz", &root.join("missing.gz"), None).is_err());
    }
    #[test]
    fn known_single_gzip_yields_a_file_and_never_removes_the_original() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let path = base.join("hello.txt.gz");
        // python gzip.compress(b"hello Fucha", mtime=0), plain deterministic data.
        let gz = [
            31, 139, 8, 0, 0, 0, 0, 0, 2, 3, 203, 72, 205, 201, 201, 87, 112, 43, 77, 206, 72, 4,
            0, 132, 207, 77, 167, 11, 0, 0, 0,
        ];
        fs::write(&path, gz).unwrap();
        let dest = new_output(&base, 1).unwrap();
        let report = extract_local(
            &path,
            dest.clone(),
            limits(50, u64::MAX).unwrap(),
            &AtomicBool::new(false),
            "https://files.example.org",
        )
        .unwrap();
        assert_eq!(report.files, 1);
        assert_eq!(fs::read(dest.join("hello.txt")).unwrap(), b"hello Fucha");
        assert_eq!(fs::read(&path).unwrap(), gz);
    }
}
