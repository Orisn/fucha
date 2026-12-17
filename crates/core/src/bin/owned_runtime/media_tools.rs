//! Owned media tool preparation. Provisioning is explicit and never starts a media job.
use super::{Core, Profile, wire::MediaTool};
use mdm_engine::verify::{Algo, digest};
use mdm_tools::owned_install::{self, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, TryRecvError},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u32,
    generation: String,
    tool_version: String,
    sha256: Vec<u8>,
}
pub(super) fn direct_route(core: &Core) -> bool {
    matches!(core.settings.proxy(), mdm_engine::Proxy::None) && core.route.is_any()
}
fn local_options(core: &Core) -> Option<mdm_engine::Options> {
    direct_route(core).then(|| mdm_engine::Options {
        proxy: mdm_engine::Proxy::None,
        route: core.route.clone(),
        dns: core.settings.dns(),
        global: Some(core.global.clone()),
        ..Default::default()
    })
}
fn key(tool: MediaTool) -> &'static str {
    match tool {
        MediaTool::Video => "yt-dlp",
        MediaTool::Gallery => "gallery-dl",
        MediaTool::Ffmpeg => "ffmpeg",
    }
}
fn native_tool(tool: MediaTool) -> Tool {
    match tool {
        MediaTool::Video => Tool::Video,
        MediaTool::Gallery => Tool::Gallery,
        MediaTool::Ffmpeg => Tool::Ffmpeg,
    }
}
fn safe_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}
fn safe_generation(s: &str) -> bool {
    s.strip_prefix("stage-").is_some_and(|part| {
        !part.is_empty() && part.len() <= 32 && part.bytes().all(|b| b.is_ascii_digit())
    })
}
fn receipt_name(tool: MediaTool) -> String {
    format!("{}-verified-v1.json", key(tool))
}
fn read_receipt(root: &Path, tool: MediaTool) -> Option<Receipt> {
    use std::io::Read as _;
    let path = root.join(receipt_name(tool));
    if super::profile::regular_or_missing(&path)
        .ok()
        .flatten()?
        .len()
        > 1024
    {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(1025)
        .read_to_end(&mut bytes)
        .ok()?;
    let receipt: Receipt = serde_json::from_slice(&bytes).ok()?;
    if receipt.version != 1
        || !safe_generation(&receipt.generation)
        || !safe_version(&receipt.tool_version)
        || receipt.sha256.len() != 32
    {
        return None;
    }
    let prog = receipt_exe(root, tool, &receipt);
    if prog.canonicalize().ok().as_ref() != Some(&prog)
        || super::profile::regular_or_missing(&prog)
            .ok()
            .flatten()?
            .len()
            == 0
    {
        return None;
    }
    Some(receipt)
}

fn receipt_exe(root: &Path, tool: MediaTool, receipt: &Receipt) -> PathBuf {
    root.join(&receipt.generation)
        .join(key(tool))
        .join(&receipt.tool_version)
        .join(format!("{}.exe", key(tool)))
}
pub(super) fn verified_exe(data: &Path, tool: MediaTool) -> Option<PathBuf> {
    let root = super::profile::existing_dir(data, "media-tools-v1").ok()?;
    let receipt = read_receipt(&root, tool)?;
    let path = receipt_exe(&root, tool, &receipt);
    (digest(&path, Algo::Sha256).ok()? == receipt.sha256).then_some(path)
}

enum Notice {
    Installed(Receipt),
    Stopped,
    Failed,
}
struct Pending {
    tool: MediaTool,
    stop: Option<oneshot::Sender<()>>,
    done: mpsc::Receiver<Notice>,
}
pub(super) struct MediaTools {
    private_data: PathBuf,
    working: Option<Pending>,
    outcome: Option<(MediaTool, &'static str)>,
}
impl MediaTools {
    pub(super) fn new(profile: &Profile) -> Self {
        Self {
            private_data: profile.data.clone(),
            working: None,
            outcome: None,
        }
    }
    pub(super) fn status(&self) -> Value {
        // Reads receipt metadata only, never invokes binaries or accesses the network.
        let candidate = self.private_data.join("media-tools-v1");
        let root = super::profile::existing_dir(&self.private_data, "media-tools-v1").ok();
        let items: Vec<Value> = [MediaTool::Video, MediaTool::Gallery, MediaTool::Ffmpeg]
            .into_iter().map(|tool| {
                let receipt = root.as_deref().filter(|p| *p == candidate).and_then(|p| read_receipt(p, tool));
                let busy = self.working.as_ref().is_some_and(|p| p.tool == tool);
                let outcome = self.outcome.filter(|(k,_)| *k == tool).map(|(_, detail)| detail);
                json!({"tool":tool,"busy":busy,"version":receipt.map(|v| v.tool_version),"notice":outcome})
            }).collect();
        json!({"available":cfg!(windows), "busy":self.working.is_some(), "items":items})
    }
    pub(super) fn install(&mut self, tool: MediaTool, core: &Core) -> Value {
        if !cfg!(windows) {
            return super::fail("owned-media-windows-only");
        }
        if self.working.is_some() {
            return super::fail("owned-media-busy");
        }
        let Some(opts) = local_options(core) else {
            return super::fail("owned-media-direct-only");
        };
        let Ok(root) = super::profile::own_dir(&self.private_data, "media-tools-v1") else {
            return super::fail("owned-media-dir");
        };
        if fs::read_dir(&root).map_or(true, |r| r.take(13).count() >= 12) {
            return super::fail("owned-media-dir");
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos());
        let Some(now) = now else {
            return super::fail("owned-media-dir");
        };
        let generation = format!("stage-{now}");
        let stage = root.join(&generation);
        // Never adopt or clear an existing stage. Failed stages remain inert/private.
        if fs::create_dir(&stage).is_err() || stage.canonicalize().ok().as_ref() != Some(&stage) {
            return super::fail("owned-media-dir");
        }
        let (stop, mut cancel) = oneshot::channel();
        let (reply, done) = mpsc::sync_channel(1);
        core.rt.spawn(async move {
            let result = tokio::select! {
                biased;
                _ = &mut cancel => Notice::Stopped,
                result = owned_install::install_windows_stage(&stage, native_tool(tool), &opts) => {
                    if let Ok(installed) = result {
                        if let Ok(sha256) = digest(&installed.exe, Algo::Sha256) {
                            Notice::Installed(Receipt {
                                version:1, generation, tool_version:installed.version, sha256,
                            })
                        } else { Notice::Failed }
                    } else { Notice::Failed }
                }
            };
            let _ = reply.send(result);
        });
        self.working = Some(Pending {
            tool,
            stop: Some(stop),
            done,
        });
        self.outcome = None;
        json!({"state":"preparing"})
    }
    pub(super) fn stop(&mut self) {
        if let Some(job) = &mut self.working {
            if let Some(stop) = job.stop.take() {
                let _ = stop.send(());
            }
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.working.is_some()
    }
    pub(super) fn tick(&mut self) {
        let Some(job) = &self.working else {
            return;
        };
        let result = job.done.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return;
        }
        let tool = job.tool;
        // A completion racing an explicit stop does not become the current generation.
        let cancelled = job.stop.is_none();
        self.working = None;
        let message = match result {
            Ok(Notice::Installed(v)) if !cancelled => {
                let root = super::profile::existing_dir(&self.private_data, "media-tools-v1");
                let write = root.and_then(|d| {
                    let path = d.join(receipt_name(tool));
                    super::profile::regular_or_missing(&path)?;
                    let bytes = serde_json::to_vec(&v).map_err(io::Error::other)?;
                    mdm_ipc::private_write(&path, &bytes)
                });
                if write.is_ok() {
                    "verified"
                } else {
                    "receipt-failed"
                }
            }
            Ok(Notice::Stopped | Notice::Installed(_)) => "cancelled",
            Ok(Notice::Failed) | Err(_) => "failed",
        };
        self.outcome = Some((tool, message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_no_helper_or_external_location_when_profile_is_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let profile = Profile::test_owned(&root).unwrap();
        let root = profile.data.clone();
        let svc = MediaTools::new(&profile);
        let summary = svc.status();
        assert_eq!(summary["items"].as_array().unwrap().len(), 3);
        assert!(summary["items"][0]["version"].is_null());
        assert!(!root.join("media-tools-v1").exists());
    }
    #[test]
    fn cancelling_keeps_a_racing_receipt_inert() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let profile = Profile::test_owned(&root).unwrap();
        let root = profile.data.clone();
        let mut svc = MediaTools::new(&profile);
        let (stop, _rx) = oneshot::channel();
        let (send, done) = mpsc::sync_channel(1);
        svc.working = Some(Pending {
            tool: MediaTool::Video,
            stop: Some(stop),
            done,
        });
        let fake = Receipt {
            version: 1,
            generation: "stage-123".into(),
            tool_version: "1.2".into(),
            sha256: vec![0; 32],
        };
        send.send(Notice::Installed(fake)).ok().unwrap();
        svc.stop();
        svc.tick();
        assert!(!svc.busy());
        assert!(!root.join("media-tools-v1").exists());
        assert_eq!(svc.status()["items"][0]["notice"], "cancelled");
    }
}
