//! Owns one local companion process through inherited pipes; never searches installed MDM.
use crate::{
    connection::Issue,
    ipc::{describe, parse_snapshot},
    model::{Command, List},
};
#[path = "../../standalone-engine/protocol/owned.rs"]
mod wire;
pub(crate) use wire::{
    ArchiveState, DownloadLocation, DownloadSettings, LocationTarget, MediaAdd, MediaKind,
    MediaTool, MediaToolsStatus, ProxyMode, QueueMove, QueuePlan, RssRule, RssState, TorrentAdd,
    TorrentPreview, TorrentSelection, TransferSettings,
};

pub(crate) const OWNED_FIRST_NON_FILE: u64 = wire::TORRENT_FIRST;

pub(crate) fn archive_error(code: Option<&str>) -> &'static str {
    match code {
        Some("archive-busy") => "另一个解压任务正在运行",
        Some("archive-owned-file") => "只能解压仍存在且完整的浮槎下载",
        Some("archive-password") => "该压缩包需要密码；本入口只解压未加密文件",
        Some("archive-limit") => "压缩包超出安全容量、文件数量或目录深度",
        Some("archive-format") => "不支持或无法识别此压缩格式",
        Some("archive-stopped") => "已停止解压，原档保留",
        Some("archive-free-space") => "无法确认解压磁盘有足够空间",
        _ => "无法解压；原档未删除",
    }
}
pub(crate) enum MagnetReview {
    Waiting,
    Cancelled,
    Ready(TorrentPreview),
}

fn file_error_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "state-not-saved" => "无法保存浮槎的任务清单，请检查目录权限或磁盘空间",
        "destination-exists" | "duplicate-path" => "保存位置已有同名任务或文件，请换一个名称",
        "destination-unavailable" => "保存目录不存在或当前不可用",
        "unsafe-path" => "保存目录或文件路径不安全，已拒绝操作并保留原文件",
        "file-changed" => "文件已被替换或修改，已拒绝操作并保留原文件",
        "file-missing" => "已完成文件不在原位置",
        "file-unverified" => "无法确认文件或续传数据归属，已保留原文件",
        "download-not-complete" => "任务尚未完成",
        "could-not-start" => "没有开始下载，请检查任务状态或已有的续传文件",
        "task-not-found" => "任务已不在列表中",
        "unsupported-location" => "该类型的任务暂不支持打开或定位",
        "download-settings-not-saved" => "无法保存默认下载目录，原设置未改变",
        _ => return None,
    })
}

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
        }
    }
    fn profile(self) -> &'static str {
        match self {
            Self::Owned => "dev",
            #[cfg(feature = "standalone-distribution")]
            Self::UpdateProbe => "update-probe",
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
    pub fn transfer_settings(
        &self,
        changed: Option<TransferSettings>,
    ) -> Result<TransferSettings, String> {
        let request = changed.map_or(
            wire::Command::TransferSettings,
            wire::Command::SaveTransferSettings,
        );
        let value = self.exchange(request).map_err(|e| e.title().to_owned())?;
        if let Some(code) = value.get("code").and_then(|v| v.as_str()) {
            return Err(match code {
                "invalid-transfer-settings" => "传输设置不合法；代理只能填写 HTTP(S) 或 SOCKS5(SOCKS5H) 地址，不能带密码、路径或参数",
                "transfer-settings-not-saved" => "无法保存浮槎的传输设置，旧设置未改变",
                _ => "暂时无法读取内置核心的传输设置",
            }.into());
        }
        serde_json::from_value(value).map_err(|_| "内置核心返回的传输设置无效".into())
    }
    pub fn save_download_settings(&self, default_dir: String) -> Result<DownloadSettings, String> {
        let value = self
            .exchange(wire::Command::SaveDownloadSettings(
                wire::DownloadSettings { default_dir },
            ))
            .map_err(|e| e.title().to_owned())?;
        if let Some(code) = value.get("code").and_then(|v| v.as_str()) {
            return Err(file_error_message(code)
                .unwrap_or("无法保存默认下载目录")
                .into());
        }
        serde_json::from_value(value).map_err(|_| "内置核心返回的默认目录无效".into())
    }
    pub fn resolve_download(
        &self,
        id: u64,
        target: LocationTarget,
    ) -> Result<DownloadLocation, String> {
        let value = self
            .exchange(wire::Command::ResolveDownload(wire::ResolveDownload {
                id,
                target,
            }))
            .map_err(|e| e.title().to_owned())?;
        if let Some(code) = value.get("code").and_then(|v| v.as_str()) {
            return Err(file_error_message(code)
                .unwrap_or("内置核心没有验证该文件位置")
                .into());
        }
        serde_json::from_value(value).map_err(|_| "内置核心返回的文件位置无效".into())
    }
    pub fn inspect_torrent(&self, path: String) -> Result<TorrentPreview, String> {
        let value = self
            .exchange(wire::Command::TorrentInspect(path))
            .map_err(|e| e.title().to_owned())?;
        if let Some(code) = value.get("code").and_then(|x| x.as_str()) {
            return Err(if code == "torrent-ledger-unavailable" {
                "浮槎的独立 BT 清单暂不可用，普通下载不受影响"
            } else {
                "无法读取此本地种子文件，或文件数量超过 256"
            }
            .into());
        }
        serde_json::from_value(value).map_err(|_| "内置核心返回的种子清单无效".into())
    }
    pub fn begin_magnet(&self, nonce: u64, link: String) -> Result<(), String> {
        let remote = link.starts_with("https://");
        let req = wire::MagnetRequest { nonce, link };
        let command = if remote {
            wire::Command::TorrentRemoteStart(req)
        } else {
            wire::Command::TorrentMagnetStart(req)
        };
        let reply = self.exchange(command).map_err(|e| e.title().to_owned())?;
        match reply.get("code").and_then(|v| v.as_str()) {
            None if reply["state"] == "pending" => Ok(()),
            Some("magnet-invalid") => Err("磁链不合法或没有可用的 BT v1 信息哈希".into()),
            Some("torrent-busy") => Err("请先暂停种子任务，或等当前磁链解析结束".into()),
            Some("torrent-proxy") => Err("BT 不能使用当前代理。请显式切换至直连或 SOCKS5".into()),
            Some("torrent-remote-direct") => {
                Err("读取在线种子目前需要显式直连，不会绕过代理设置".into())
            }
            Some("torrent-remote-address") => Err("请提供公开的 HTTPS .torrent 地址".into()),
            _ => Err("无法开始读取种子文件清单".into()),
        }
    }
    pub fn review_magnet(&self, nonce: u64) -> Result<MagnetReview, String> {
        let reply = self
            .exchange(wire::Command::TorrentMagnetStatus(nonce))
            .map_err(|e| e.title().to_owned())?;
        match reply.get("state").and_then(|v| v.as_str()) {
            Some("pending") => Ok(MagnetReview::Waiting),
            Some("idle") => Ok(MagnetReview::Cancelled),
            Some("ready") => serde_json::from_value(reply["preview"].clone())
                .map(MagnetReview::Ready)
                .map_err(|_| "磁链文件清单无效".into()),
            _ => Err("暂未获取磁链文件清单，可能没有合适的来源或解析已过期".into()),
        }
    }
    pub fn cancel_magnet(&self, nonce: u64) {
        let _ = self.exchange(wire::Command::TorrentMagnetCancel(nonce));
    }
    pub fn save_magnet(&self, nonce: u64, selected: TorrentSelection) -> Result<String, String> {
        self.save_torrent_command(wire::Command::TorrentMagnetSave(wire::MagnetSelection {
            nonce,
            selected,
        }))
    }
    pub fn add_torrent(&self, request: TorrentAdd) -> Result<String, String> {
        self.save_torrent_command(wire::Command::TorrentAdd(request))
    }
    fn save_torrent_command(&self, command: wire::Command) -> Result<String, String> {
        let value = self.exchange(command).map_err(|e| e.title().to_owned())?;
        if value
            .get("id")
            .and_then(|x| x.as_u64())
            .is_some_and(|id| (wire::TORRENT_FIRST..wire::TORRENT_END).contains(&id))
        {
            return Ok("已保存种子任务。请在列表确认开始；尚未连接 BT 网络。".into());
        }
        Err(match value.get("code").and_then(|x| x.as_str()) {
            Some("torrent-duplicate") => "这份种子已有任务",
            Some("torrent-input-changed") => "种子内容或所选文件已改变，请重新预览",
            Some("magnet-expired") => "磁链预览已过期，请重新解析",
            Some("torrent-metadata-conflict") => "已有不同来源的同标识种子副本，未覆盖",
            Some("torrent-list-limit") => "已达 64 个种子任务上限",
            _ => "没有保存种子任务",
        }
        .into())
    }
    pub fn add_media(&self, request: MediaAdd) -> Result<String, String> {
        let result = self
            .exchange(wire::Command::MediaAdd(request))
            .map_err(|e| e.title().to_owned())?;
        if result
            .get("id")
            .and_then(|x| x.as_u64())
            .is_some_and(|id| (wire::MEDIA_FIRST..wire::MEDIA_END).contains(&id))
        {
            return Ok("已保存媒体任务。直到在列表点开始，浮槎才联系站点。".into());
        }
        Err(match result.get("code").and_then(|x| x.as_str()) {
            Some("owned-media-windows-only") => "独立媒体任务目前只支持 Windows",
            Some("media-public-https") => "请输入无需登录的公开 HTTPS 页面链接",
            Some("media-duplicate") => "同一链接和设置已有任务",
            Some("media-limit") => "最多保留 64 个媒体任务",
            _ => "未能保存媒体任务",
        }
        .into())
    }
    pub fn edit_queue(&self, id: u64, name: String, change: QueueMove) -> Result<(), String> {
        let reply = self
            .exchange(wire::Command::QueueEdit(wire::QueueEdit {
                id,
                name,
                change,
            }))
            .map_err(|e| e.title().to_owned())?;
        if reply["saved"] == true {
            return Ok(());
        }
        Err(match reply["code"].as_str() {
            Some("queue-running") => "请先停止任务或队列，再调整顺序",
            Some("queue-at-edge") => "已经在队列边缘",
            Some("queue-complete") => "此文件已下载完成",
            Some("queue-not-saved") => "队列调整未保存，原顺序保留",
            _ => "无法调整此任务",
        }
        .into())
    }
    pub fn queue_plan(&self, name: String) -> Result<QueuePlan, String> {
        let body = self
            .exchange(wire::Command::QueuePlanRead(name))
            .map_err(|e| e.title().to_owned())?;
        serde_json::from_value(body["plan"].clone()).map_err(|_| "队列计划暂不可用".into())
    }
    pub fn save_queue_plan(&self, name: String, plan: QueuePlan) -> Result<(), String> {
        let body = self
            .exchange(wire::Command::QueuePlanSave(wire::QueuePlanSave {
                name,
                plan,
            }))
            .map_err(|e| e.title().to_owned())?;
        if body["saved"] == true {
            return Ok(());
        }
        Err(match body["code"].as_str() {
            Some("queue-running") => "请先停止队列再修改时间",
            Some("queue-plan-invalid") => "结束时间须晚于开始；启用时至少选择一天",
            _ => "队列计划未保存",
        }
        .into())
    }
    pub fn rss_automation(
        &self,
        feed: u64,
        minutes: Option<u16>,
        auto_queue: bool,
    ) -> Result<(), String> {
        self.rss(wire::Command::RssAutomation(wire::RssAutomation {
            feed,
            minutes,
            auto_queue,
        }))
        .map(|_| ())
    }
    pub fn rss_snapshot(&self) -> Result<RssState, String> {
        let body = self.rss(wire::Command::RssSnapshot)?;
        serde_json::from_value(body).map_err(|_| "RSS 书签暂不可用".into())
    }
    pub fn rss_subscribe(&self, url: String) -> Result<(), String> {
        self.rss(wire::Command::RssSubscribe(url)).map(|_| ())
    }
    pub fn rss_remove(&self, id: u64) -> Result<(), String> {
        self.rss(wire::Command::RssRemove(id)).map(|_| ())
    }
    pub fn rss_rule(&self, feed: u64, rule: RssRule) -> Result<(), String> {
        self.rss(wire::Command::RssSaveRule(wire::RssRuleSave { feed, rule }))
            .map(|_| ())
    }
    pub fn rss_refresh(&self, id: u64) -> Result<(), String> {
        self.rss(wire::Command::RssRefresh(id)).map(|_| ())
    }
    pub fn rss_cancel(&self) -> Result<(), String> {
        self.rss(wire::Command::RssCancel).map(|_| ())
    }
    fn rss(&self, cmd: wire::Command) -> Result<serde_json::Value, String> {
        let reply = self.exchange(cmd).map_err(|e| e.title().to_owned())?;
        if reply.get("error").is_some() {
            return Err(match reply["code"].as_str() {
                Some("rss-url") => "请填公开的 HTTPS 订阅地址",
                Some("rss-duplicate") => "已保存这条订阅",
                Some("rss-store") => "RSS 存储不可用；普通下载不受影响",
                Some("rss-rule") => "表达式或集数不可用，请核对规则",
                Some("rss-direct") => "刷新需要显式直连，不会绕过代理",
                Some("rss-auto-rule") => "先开启定时刷新，并保存一个标题包含或集数规则",
                Some("rss-busy") => "请先等当前刷新完成或取消",
                Some("rss-limit") => "已达 16 条订阅上限",
                _ => "暂时无法更新 RSS",
            }
            .into());
        }
        Ok(reply)
    }
    fn archive_response(&self, cmd: wire::Command) -> Result<ArchiveState, String> {
        let body = self.exchange(cmd).map_err(|e| e.title().to_owned())?;
        if body.get("error").is_some() {
            return Err(archive_error(body["code"].as_str()).into());
        }
        serde_json::from_value(body).map_err(|_| "解压状态暂不可读".into())
    }
    pub fn archive_begin(&self, id: u64) -> Result<ArchiveState, String> {
        self.archive_response(wire::Command::ArchiveStart(id))
    }
    pub fn archive_cancel(&self, id: u64) -> Result<ArchiveState, String> {
        self.archive_response(wire::Command::ArchiveCancel(id))
    }
    pub fn archive_status(&self) -> Result<ArchiveState, String> {
        self.archive_response(wire::Command::ArchiveStatus)
    }
    pub fn media_tools_status(&self) -> Result<MediaToolsStatus, String> {
        let reply = self
            .exchange(wire::Command::MediaToolsStatus)
            .map_err(|e| e.title().to_owned())?;
        serde_json::from_value(reply).map_err(|_| "暂时无法读取媒体组件状态".into())
    }
    pub fn prepare_media_tool(&self, tool: MediaTool) -> Result<(), String> {
        let reply = self
            .exchange(wire::Command::MediaToolPrepare(tool))
            .map_err(|e| e.title().to_owned())?;
        if reply["state"] == "preparing" {
            return Ok(());
        }
        Err(match reply["code"].as_str() {
            Some("owned-media-direct-only") => "准备媒体组件需要你明确选择直连，未绕过已选代理",
            Some("owned-media-windows-only") => "此独立媒体组件仅支持 Windows",
            Some("owned-media-busy") => "已有媒体组件正在准备",
            _ => "无法开始准备媒体组件",
        }
        .into())
    }
    pub fn cancel_media_tool(&self) {
        let _ = self.exchange(wire::Command::MediaToolCancel);
    }
    pub fn send(&self, cmd: &Command) -> Result<String, String> {
        use wire::Command as Wire;
        let request = match cmd {
            Command::Add(a) => Wire::Add(wire::Add {
                url: a.url.clone(),
                name: Some(a.name.clone()),
                dir: a.dir.clone(),
                category: a.category.clone(),
                later: a.later,
            }),
            Command::Act(action, ids) => Wire::Act(wire::Act {
                verb: match action {
                    crate::model::Action::Start => "start",
                    crate::model::Action::Pause => "pause",
                    crate::model::Action::Remove => "remove",
                    crate::model::Action::Delete => "delete",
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
            let text = file_error_message(code).unwrap_or_else(|| match code {
                "ftp-requires-direct" => "浮槎的 FTP/FTPS 目前仅支持直连，未尝试绕过已选代理",
                "unsupported-url" => "此版本不支持这个下载链接",
                "unsafe-name" => "文件名不可用，请换一个名称",
                "list-limit" => "任务清单已满，请先清理部分记录",
                _ => "内置核心没有执行这项操作",
            });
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
