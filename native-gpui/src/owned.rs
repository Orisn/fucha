//! Owns one local companion process through inherited pipes; never searches installed MDM.
use crate::{
    connection::Issue,
    ipc::{describe, parse_snapshot},
    model::{Command, List},
};
#[path = "../../standalone-engine/protocol/owned.rs"]
mod wire;

use std::{
    fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command as Process, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

type Reply = mpsc::SyncSender<wire::Reply>;
enum Job {
    Call(wire::Command, Reply),
    Stop(mpsc::SyncSender<bool>),
}

#[derive(Clone, Copy)]
enum Launch {
    Owned,
    #[cfg(feature = "standalone-distribution")]
    UpdateProbe,
    #[cfg(feature = "owned-acceptance")]
    Fixture(u16),
}
impl Launch {
    fn args(self, process: &mut Process) {
        match self {
            Self::Owned => {
                process.arg("--fucha-owned-stdio-dev");
            }
            #[cfg(feature = "standalone-distribution")]
            Self::UpdateProbe => {
                process.arg("--fucha-owned-stdio-update-probe");
            }
            #[cfg(feature = "owned-acceptance")]
            Self::Fixture(port) => {
                process
                    .arg("--fucha-owned-stdio-fixture")
                    .arg(port.to_string());
            }
        }
    }
    fn profile(self) -> &'static str {
        match self {
            Self::Owned => "dev",
            #[cfg(feature = "standalone-distribution")]
            Self::UpdateProbe => "update-probe",
            #[cfg(feature = "owned-acceptance")]
            Self::Fixture(_) => "fixture",
        }
    }
}

pub struct Owned {
    work: Mutex<mpsc::SyncSender<Job>>,
}

impl Owned {
    pub fn background() -> Arc<Self> {
        Self::background_with(Launch::Owned)
    }
    fn background_with(mode: Launch) -> Arc<Self> {
        Arc::new(Self {
            work: Mutex::new(Self::start_worker(mode)),
        })
    }
    fn start_worker(mode: Launch) -> mpsc::SyncSender<Job> {
        let (tx, jobs) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = std::env::current_exe()
                .map_err(Into::into)
                .and_then(|launcher| {
                    #[cfg(feature = "standalone-distribution")]
                    let build = option_env!("FUCHA_STANDALONE_SOURCE");
                    #[cfg(not(feature = "standalone-distribution"))]
                    let build = None;
                    launch_at_mode(&launcher, jobs, mode, build)
                });
        });
        tx
    }
    #[cfg(feature = "standalone-distribution")]
    pub fn restart_after_clean_shutdown(&self) {
        // Only called by the installer after an acknowledged EOF/exit and failed activation.
        let mut slot = self.work.lock().unwrap_or_else(|error| error.into_inner());
        *slot = Self::start_worker(Launch::Owned);
    }
    fn exchange(&self, command: wire::Command) -> Result<serde_json::Value, Issue> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.work
            .lock()
            .map_err(|_| Issue::OwnedUnavailable)?
            .try_send(Job::Call(command, tx))
            .map_err(|_| Issue::OwnedUnavailable)?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(reply) if reply.version == wire::VERSION => Ok(reply.body),
            _ => Err(Issue::OwnedUnavailable),
        }
    }
    pub fn shutdown(&self) -> bool {
        let (tx, rx) = mpsc::sync_channel(1);
        // Closing is ordered with any command already accepted by the core. Continue to retry
        // backpressure briefly rather than racing an in-flight mutation.
        let start = Instant::now();
        let mut job = Job::Stop(tx);
        loop {
            let send = match self.work.lock() {
                Ok(work) => work.try_send(job),
                Err(_) => return false,
            };
            match send {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(again))
                    if start.elapsed() < Duration::from_secs(4) =>
                {
                    job = again;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return false,
            }
        }
        rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
    }
    #[cfg(feature = "owned-acceptance")]
    pub fn fixture(port: u16) -> Arc<Self> {
        Self::background_with(Launch::Fixture(port))
    }
    #[cfg(feature = "standalone-distribution")]
    pub fn validate_sibling_for_update(gui: &Path, expected_build: &str) -> io::Result<()> {
        let (work, jobs) = mpsc::sync_channel(1);
        drop(work);
        launch_at_mode(gui, jobs, Launch::UpdateProbe, Some(expected_build))
            .map_err(|e| io::Error::other(e.to_string()))
    }

    pub fn snapshot(&self) -> Result<List, Issue> {
        let reply = self.exchange(wire::Command::Snapshot)?;
        parse_snapshot(&reply.to_string()).map_err(|_| Issue::OwnedUnavailable)
    }
    pub fn send(&self, cmd: &Command) -> Result<String, String> {
        use wire::Command as Wire;
        let request = match cmd {
            Command::Add(a) if a.dir.is_empty() => Wire::Add(wire::Add {
                url: a.url.clone(),
                name: Some(a.name.clone()),
                category: a.category.clone(),
                later: a.later,
            }),
            Command::Add(_) => return Err("内置核心开发模式只保存到浮槎专用目录".into()),
            Command::Act(action, ids) => Wire::Act(wire::Act {
                verb: match action {
                    crate::model::Action::Start => "start",
                    crate::model::Action::Pause => "pause",
                    crate::model::Action::Remove => "remove",
                    crate::model::Action::Delete => return Err("此开发模式暂不删除磁盘文件".into()),
                }
                .into(),
                ids: ids.clone(),
            }),
            Command::Queue { start, name } => Wire::Queue(wire::Queue {
                name: name.clone(),
                start: *start,
            }),
        };
        let value = self.exchange(request).map_err(|e| e.title().to_owned())?;
        if let Some(code) = value.get("code").and_then(|v| v.as_str()) {
            let text = match code {
                "state-not-saved" => "无法保存浮槎的任务清单，请检查目录权限或磁盘空间",
                "destination-exists" | "duplicate-path" => {
                    "保存位置已有同名任务或文件，请换一个名称"
                }
                "could-not-start" => "没有开始下载，请检查任务状态或已有的续传文件",
                "unsupported-url" => "此版本不支持这个下载链接",
                "unsafe-name" => "文件名不可用，请换一个名称",
                "list-limit" => "任务清单已满，请先清理部分记录",
                _ => "内置核心没有执行这项操作",
            };
            return Err(text.to_owned());
        }
        let line = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        describe(cmd, &line)
    }
}

struct Guard(Child);
impl Guard {
    fn wait_clean(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.0.try_wait() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
        false
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.wait_clean();
    }
}
fn fixed_sibling(launcher: &Path) -> io::Result<PathBuf> {
    let launcher = launcher.canonicalize()?;
    let parent = launcher
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let bin = parent.join(if cfg!(windows) {
        "fucha-owned-runtime.exe"
    } else {
        "fucha-owned-runtime"
    });
    let meta = fs::symlink_metadata(&bin)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if !meta.file_type().is_file() || bin.canonicalize()? != bin {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(bin)
}

#[cfg(test)]
fn launch_at(launcher: &Path, jobs: mpsc::Receiver<Job>) -> Result<(), Box<dyn std::error::Error>> {
    launch_at_mode(launcher, jobs, Launch::Owned, None)
}
fn launch_at_mode(
    launcher: &Path,
    jobs: mpsc::Receiver<Job>,
    mode: Launch,
    build: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bin = fixed_sibling(launcher)?;
    let parent = bin
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let mut process = Process::new(&bin);
    process.env_clear();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Only the GPUI window is visible; the companion's standard pipes remain inherited.
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(v) = std::env::var_os(key) {
                process.env(key, v);
            }
        }
    }
    #[cfg(unix)]
    if let Some(dir) = dirs::data_local_dir().filter(|p| p.is_absolute()) {
        process.env("XDG_DATA_HOME", dir);
    }
    mode.args(&mut process);
    let mut child = Guard(
        process
            .current_dir(parent)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut to_child = child
        .0
        .stdin
        .take()
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
    let mut from_child = BufReader::new(
        child
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?,
    );
    let (tx, replies) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        while let Ok(Some(reply)) = wire::read::<wire::Reply>(&mut from_child, wire::REPLY_LIMIT) {
            if tx.send(reply).is_err() {
                break;
            }
        }
    });
    let (send_to_child, outbound) = mpsc::sync_channel::<wire::Request>(1);
    std::thread::spawn(move || {
        while let Ok(request) = outbound.recv() {
            if wire::write(&mut to_child, &request, wire::REQUEST_LIMIT).is_err() {
                break;
            }
        }
    });
    let call = |cmd| -> io::Result<wire::Reply> {
        // A named pipe write may block if a companion stalls. Keep the supervisor
        // on a deadline independently of either I/O thread so it can reap the child.
        send_to_child
            .try_send(wire::Request {
                version: wire::VERSION,
                command: cmd,
            })
            .map_err(io::Error::other)?;
        let reply = replies
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)?;
        if reply.version != wire::VERSION {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(reply)
    };
    let hello = call(wire::Command::Hello)?;
    let expected = if let Some(build) = build {
        serde_json::json!({"owned":true,"profile":mode.profile(),"build":build})
    } else {
        serde_json::json!({"owned":true,"profile":mode.profile()})
    };
    if hello.version != wire::VERSION || hello.body != expected {
        return Err("owned service handshake refused".into());
    }
    let acknowledge = loop {
        match jobs.recv() {
            Ok(Job::Call(cmd, received)) => {
                let reply = call(cmd)?;
                let _ = received.send(reply);
            }
            Ok(Job::Stop(received)) => break Some(received),
            Err(_) => break None,
        }
    };
    // EOF is a graceful Core shutdown; the child must finish the queue and flush the manifest.
    drop(send_to_child);
    let clean = child.wait_clean();
    if let Some(ack) = acknowledge {
        let _ = ack.send(clean);
    }
    if !clean {
        return Err("owned core didn't exit cleanly".into());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sibling_gate_never_uses_path_search_or_parent_data() {
        let temp = tempfile::tempdir().unwrap();
        let launcher = temp.path().join("gui");
        fs::write(&launcher, "").unwrap();
        assert!(fixed_sibling(&launcher).is_err());
        let bin = temp.path().join(if cfg!(windows) {
            "fucha-owned-runtime.exe"
        } else {
            "fucha-owned-runtime"
        });
        fs::write(&bin, "inert only").unwrap();
        assert_eq!(
            fixed_sibling(&launcher).unwrap(),
            bin.canonicalize().unwrap()
        );
    }
    #[cfg(unix)]
    #[test]
    fn controlled_sibling_process_passes_real_pipes_and_exits_on_parent_eof() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let launcher = temp.path().join("gui");
        fs::write(&launcher, "").unwrap();
        let child = temp.path().join("fucha-owned-runtime");
        fs::write(
            &child,
            r#"#!/bin/sh
[ "$1" = "--fucha-owned-stdio-dev" ] || exit 7
IFS= read -r hello || exit 2
case "$hello" in *'"op":"hello"'*) ;; *) exit 3 ;; esac
printf '%s\n' '{"version":2,"body":{"owned":true,"profile":"dev"}}'
IFS= read -r snapshot || exit 4
case "$snapshot" in *'"op":"snapshot"'*) ;; *) exit 5 ;; esac
printf '%s\n' '{"version":2,"body":{"downloads":[],"speed":0,"free":null}}'
IFS= read -r rest && exit 6
printf 'owned fixture exited' > fixture-exit
exit 0
"#,
        )
        .unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        let (work, jobs) = mpsc::sync_channel(1);
        let task = std::thread::spawn(move || launch_at(&launcher, jobs).is_ok());
        let owned = Owned {
            work: Mutex::new(work),
        };
        assert!(owned.snapshot().unwrap().downloads.is_empty());
        assert!(owned.shutdown());
        drop(owned);
        assert!(task.join().unwrap());
        assert_eq!(
            fs::read_to_string(temp.path().join("fixture-exit")).unwrap(),
            "owned fixture exited"
        );
    }
    #[test]
    fn wire_rejects_unknown_and_oversize_fields_without_spawning() {
        let accept = br#"{"version":2,"command":{"op":"snapshot"}}"#;
        let mut good = accept.to_vec();
        good.push(b'\n');
        assert!(matches!(
            wire::read::<wire::Request>(&mut good.as_slice(), wire::REQUEST_LIMIT)
                .unwrap()
                .unwrap()
                .command,
            wire::Command::Snapshot
        ));
        let bad = b"{\"version\":2,\"command\":{\"op\":\"add\",\"args\":{\"url\":\"fixture\",\"later\":true,\"cookies\":\"blocked\"}}}\n";
        assert!(wire::read::<wire::Request>(&mut bad.as_slice(), wire::REQUEST_LIMIT).is_err());
        assert!(wire::read::<wire::Request>(&mut good.as_slice(), 4).is_err());
    }
}
