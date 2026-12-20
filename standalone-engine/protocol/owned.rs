//! Fucha owned service wire format. Only inherited process pipes, no discovery/auth toggles.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

// Do not handshake with the earlier volatile-profile development companion.
pub const VERSION: u32 = 2;
pub const REQUEST_LIMIT: usize = 8192;
// BitTorrent occupies a disjoint range; legacy file queue v1 never writes these IDs.
pub const TORRENT_FIRST: u64 = 1 << 48;
pub const TORRENT_END: u64 = TORRENT_FIRST + (1 << 32);
pub const MEDIA_FIRST: u64 = 1 << 49;
pub const MEDIA_END: u64 = MEDIA_FIRST + (1 << 32);
pub const REPLY_LIMIT: usize = 4 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub command: Command,
}
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Command {
    Hello,
    Snapshot,
    Add(Add),
    Act(Act),
    Queue(Queue),
    QueueEdit(QueueEdit),
    QueuePlanRead(String),
    QueuePlanSave(QueuePlanSave),
    TransferSettings,
    SaveTransferSettings(TransferSettings),
    DownloadSettings,
    SaveDownloadSettings(DownloadSettings),
    ResolveDownload(ResolveDownload),
    TorrentInspect(String),
    TorrentAdd(TorrentAdd),
    TorrentMagnetStart(MagnetRequest),
    TorrentRemoteStart(MagnetRequest),
    TorrentMagnetStatus(u64),
    TorrentMagnetCancel(u64),
    TorrentMagnetSave(MagnetSelection),
    MediaToolsStatus,
    MediaToolPrepare(MediaTool),
    MediaToolCancel,
    MediaAdd(MediaAdd),
    RssSnapshot,
    RssSubscribe(String),
    RssRefresh(u64),
    RssRemove(u64),
    RssCancel,
    RssSaveRule(RssRuleSave),
    RssAutomation(RssAutomation),
    ArchiveStart(u64),
    ArchiveStatus,
    ArchiveCancel(u64),
    Exit,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub url: String,
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    pub category: Option<String>,
    pub later: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Act {
    pub verb: String,
    pub ids: Vec<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadSettings {
    pub default_dir: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationTarget {
    Open,
    Reveal,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveDownload {
    pub id: u64,
    pub target: LocationTarget,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadLocation {
    pub path: String,
    pub directory: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queue {
    pub name: String,
    pub start: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueMove {
    Append,
    Detach,
    Earlier,
    Later,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueEdit {
    pub id: u64,
    pub name: String,
    pub change: QueueMove,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuePlan {
    pub start: Option<u16>,
    pub stop: Option<u16>,
    pub days: [bool; 7],
    pub retries: Option<u8>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuePlanSave {
    pub name: String,
    pub plan: QueuePlan,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaTool {
    Video,
    Gallery,
    Ffmpeg,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Gallery,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaAdd {
    pub kind: MediaKind,
    pub url: String,
    pub limit: u8,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaToolInfo {
    pub tool: MediaTool,
    pub busy: bool,
    pub version: Option<String>,
    pub notice: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaToolsStatus {
    pub available: bool,
    pub busy: bool,
    pub items: Vec<MediaToolInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RssRule {
    pub include: String,
    pub exclude: String,
    pub episodes: String,
    pub regex: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RssRuleSave {
    pub feed: u64,
    pub rule: RssRule,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RssAutomation {
    pub feed: u64,
    pub minutes: Option<u16>,
    #[serde(default)]
    pub auto_queue: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RssArticle {
    pub title: String,
    pub date: String,
    pub link: String,
    pub matches: bool,
    #[serde(default)]
    pub unread_match: bool,
    #[serde(default)]
    pub automatically_queued: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RssFeed {
    pub id: u64,
    pub name: String,
    pub host: String,
    pub fetched: bool,
    #[serde(default)]
    pub minutes: Option<u16>,
    #[serde(default)]
    pub auto_queue: bool,
    pub error: Option<String>,
    pub rule: RssRule,
    pub articles: Vec<RssArticle>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArchiveState {
    pub id: Option<u64>,
    pub state: String,
    pub code: Option<String>,
    pub folder: Option<String>,
    pub files: Option<u64>,
    pub skipped: Option<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RssState {
    pub busy: Option<u64>,
    pub feeds: Vec<RssFeed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorrentFile {
    pub index: u32,
    pub name: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorrentPreview {
    pub name: String,
    pub hash: String,
    pub sha256: String,
    pub files: Vec<TorrentFile>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorrentAdd {
    pub path: String,
    pub sha256: String,
    pub selected: Vec<u32>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TorrentSelection {
    pub sha256: String,
    pub selected: Vec<u32>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MagnetRequest {
    pub nonce: u64,
    pub link: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MagnetSelection {
    pub nonce: u64,
    pub selected: TorrentSelection,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferSettings {
    pub connections: u32,
    pub queue_parallel: u32,
    pub total_kib: Option<u32>,
    pub proxy: ProxyMode,
    pub ftp_passive: bool,
}
impl Default for TransferSettings {
    fn default() -> Self {
        Self {
            connections: 8,
            queue_parallel: 4,
            total_kib: None,
            proxy: ProxyMode::Direct,
            ftp_passive: true,
        }
    }
}
impl TransferSettings {
    pub fn numbers_valid(&self) -> bool {
        (1..=32).contains(&self.connections)
            && (1..=16).contains(&self.queue_parallel)
            && self.total_kib.is_none_or(|n| (1..=1_048_576).contains(&n))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    content = "url",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ProxyMode {
    Direct,
    System,
    Manual(String),
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub version: u32,
    pub body: Value,
}
pub fn read<T: serde::de::DeserializeOwned>(
    src: &mut impl BufRead,
    cap: usize,
) -> io::Result<Option<T>> {
    let mut bytes = Vec::new();
    src.take((cap + 1) as u64).read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > cap || bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}
pub fn write<T: Serialize>(dest: &mut impl Write, frame: &T, cap: usize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if bytes.len() >= cap {
        return Err(io::ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    dest.write_all(&bytes)?;
    dest.flush()
}
