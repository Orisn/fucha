//! Wire shapes from crates/ipc/src/{lib,api}.rs. This client has no authority to
//! change MDM settings, start a daemon, enable the API, or request remote control.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Demo,
    Offline,
    Live,
    Owned,
}

impl Mode {
    pub fn parse(flags: &[String]) -> Result<Self, &'static str> {
        match flags {
            [] if cfg!(feature = "standalone") => Ok(Self::Owned),
            [] => Ok(Self::Demo),
            [flag] if flag == "--mock" => Ok(Self::Demo),
            [flag] if flag == "--offline" => Ok(Self::Offline),
            [flag] if flag == "--live" && !cfg!(feature = "standalone") => Ok(Self::Live),
            [flag] if flag == "--owned-dev" => Ok(Self::Owned),
            _ if cfg!(feature = "standalone") => {
                Err("用法：fucha-gpui [--mock | --offline | --owned-dev]")
            }
            _ => Err("用法：fucha-gpui [--mock | --offline | --live | --owned-dev]"),
        }
    }
}

#[derive(Default, Deserialize, PartialEq, Eq)]
pub struct List {
    pub downloads: Vec<Download>,
    pub speed: u64,
    pub free: Option<u64>,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub queues: Vec<Queue>,
    #[serde(default)]
    pub default_dir: String,
}

#[derive(Deserialize, PartialEq, Eq)]
pub struct Category {
    pub key: String,
    pub name: String,
}

impl Category {
    pub fn label(&self) -> &str {
        if self.name != self.key {
            return &self.name;
        }
        match self.key.as_str() {
            "General" => "常规",
            "Video" => "视频",
            "Music" => "音乐",
            "Documents" => "文档",
            "Compressed" => "压缩包",
            "Programs" => "程序",
            "Torrents" => "种子",
            _ => &self.name,
        }
    }
}

#[derive(Deserialize, PartialEq, Eq)]
pub struct Queue {
    pub name: String,
    pub running: bool,
    pub ids: Vec<u64>,
}

impl Queue {
    pub fn label(&self) -> &str {
        match self.name.as_str() {
            "Main download queue" => "主下载队列",
            "Synchronization queue" => "同步队列",
            _ => &self.name,
        }
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Queued,
    Downloading,
    Stopped,
    Complete,
    Error,
    #[serde(other)]
    Unknown,
}

impl Status {
    pub const ALL: [Self; 5] = [
        Self::Downloading,
        Self::Queued,
        Self::Stopped,
        Self::Complete,
        Self::Error,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "等待中",
            Self::Downloading => "下载中",
            Self::Stopped => "已暂停",
            Self::Complete => "已完成",
            Self::Error => "失败",
            Self::Unknown => "未知状态",
        }
    }
    pub fn action(self) -> Option<Action> {
        match self {
            Self::Downloading => Some(Action::Pause),
            Self::Queued | Self::Stopped | Self::Error => Some(Action::Start),
            _ => None,
        }
    }
}
#[derive(Deserialize, Clone, PartialEq, Eq)]
pub struct Download {
    pub id: u64,
    pub file: String,
    pub url: String,
    pub path: String,
    pub status: Status,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub added: Option<String>,
    pub speed: u64,
    #[serde(default)]
    pub category: String,
    pub error: Option<String>,
}

impl Download {
    pub fn progress(&self) -> Option<f32> {
        if self.status == Status::Complete {
            return Some(1.0);
        }
        self.size
            .filter(|n| *n > 0)
            .map(|n| (self.downloaded as f32 / n as f32).min(1.0))
    }
    pub fn source(&self) -> String {
        Url::parse(&self.url)
            .ok()
            .and_then(|url| {
                if url.scheme() == "magnet" {
                    Some("磁力链接".into())
                } else {
                    url.host_str().map(String::from)
                }
            })
            .unwrap_or_else(|| "未知来源".into())
    }
}

/// IDs that first appeared after the initial snapshot of the same core.
#[derive(Default)]
pub struct Arrivals(BTreeSet<u64>);
impl Arrivals {
    pub fn observe(&mut self, previous: &List, next: &List, same_core: bool) {
        if !same_core {
            self.0.clear();
            return;
        }
        let previous = previous
            .downloads
            .iter()
            .map(|d| d.id)
            .collect::<BTreeSet<_>>();
        let next = next.downloads.iter().map(|d| d.id).collect::<BTreeSet<_>>();
        self.0.retain(|id| next.contains(id));
        self.0.extend(next.difference(&previous).copied());
    }
    pub fn count(&self) -> usize {
        self.0.len()
    }
}

/// Sidebar and summary counts in a single traversal, including custom categories.
#[derive(Default)]
pub struct Counts<'a> {
    by_status: HashMap<Status, usize>,
    by_category: HashMap<&'a str, usize>,
}
impl<'a> Counts<'a> {
    pub fn of(list: &'a List) -> Self {
        let mut counts = Self::default();
        for item in &list.downloads {
            *counts.by_status.entry(item.status).or_default() += 1;
            *counts.by_category.entry(&item.category).or_default() += 1;
        }
        counts
    }
    pub fn status(&self, s: Status) -> usize {
        self.by_status.get(&s).copied().unwrap_or(0)
    }
    pub fn category(&self, c: &str) -> usize {
        self.by_category.get(c).copied().unwrap_or(0)
    }
}

#[derive(Clone, Default, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Recent,
    Status(Status),
    Category(String),
}
impl Filter {
    pub fn matches(&self, d: &Download, arrivals: &Arrivals) -> bool {
        match self {
            Self::All => true,
            Self::Recent => arrivals.0.contains(&d.id),
            Self::Status(s) => d.status == *s,
            Self::Category(k) => d.category == *k,
        }
    }
    pub fn label<'a>(&'a self, list: &'a List) -> &'a str {
        match self {
            Self::All => "全部下载",
            Self::Recent => "本次新增",
            Self::Status(s) => s.label(),
            Self::Category(k) => list
                .categories
                .iter()
                .find(|c| c.key == *k)
                .map(Category::label)
                .unwrap_or(k),
        }
    }
    pub fn indices(&self, list: &List, search: &str, arrivals: &Arrivals) -> Vec<usize> {
        let query = search.trim().to_lowercase();
        let mut indices = list
            .downloads
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                self.matches(d, arrivals)
                    && (query.is_empty()
                        || d.file.to_lowercase().contains(&query)
                        || d.url.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if *self == Self::Recent {
            indices.sort_by_key(|&i| std::cmp::Reverse(list.downloads[i].id));
        }
        indices
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Start,
    Remove,
    Delete,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pause => "暂停",
            Self::Start => "继续",
            Self::Remove => "移除记录",
            Self::Delete => "删除文件",
        }
    }
    pub fn available(self, status: Status) -> bool {
        match self {
            Self::Pause | Self::Start => status.action() == Some(self),
            Self::Remove | Self::Delete => !matches!(status, Status::Downloading | Status::Unknown),
        }
    }
}

#[derive(Clone, Serialize, Default)]
pub struct Add {
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub later: bool,
}
impl Add {
    pub fn validate(&self) -> Result<Url, String> {
        let url = Url::parse(&self.url).map_err(|_| "请输入完整的下载地址")?;
        if self.url.chars().any(char::is_control)
            || !(match url.scheme() {
                "http" | "https" | "ftp" => url.host_str().is_some(),
                "magnet" => url.query_pairs().any(|(k, v)| k == "xt" && !v.is_empty()),
                _ => false,
            })
        {
            return Err("仅支持 HTTP、HTTPS、FTP 或有效的磁力链接".into());
        }
        if self.name.contains(['/', '\\'])
            || self.name == "."
            || self.name == ".."
            || self.name.chars().any(char::is_control)
        {
            return Err("文件名不能包含路径，请单独选择保存目录".into());
        }
        check_dir(&self.dir)?;
        Ok(url)
    }
}

pub fn check_dir(dir: &str) -> Result<(), String> {
    if !dir.is_empty()
        && (!std::path::Path::new(dir).is_absolute() || dir.chars().any(char::is_control))
    {
        return Err("请选择绝对路径，或留空以使用核心默认目录".into());
    }
    Ok(())
}

#[derive(Clone)]
pub enum Command {
    Add(Add),
    Act(Action, Vec<u64>),
    Queue { start: bool, name: String },
}
impl Command {
    pub fn payload(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Add(add) => {
                let mut v = json!(add);
                v["silent"] = json!(true);
                v
            }
            Self::Act(action, ids) => json!({"action":action,"ids":ids}),
            Self::Queue { start, name } => {
                json!({"action": if *start {"start_queue"}else{"stop_queue"}, "queue": name })
            }
        }
    }
}
#[derive(Default, Deserialize)]
pub struct Done {
    pub done: Vec<u64>,
    pub skipped: Vec<Skipped>,
}
#[derive(Deserialize)]
pub struct Skipped {
    pub id: u64,
    pub why: String,
}
impl Done {
    pub fn describe(&self) -> String {
        if let Some(item) = self.skipped.first() {
            let why = match item.why.as_str() {
                "state-not-saved" => "无法保存任务清单，未执行删除",
                "destination-unavailable" => "保存目录当前不可用，文件保持原样",
                "unsafe-path" => "路径或文件类型不安全，已拒绝操作并保留文件",
                "file-changed" => "文件已被替换或修改，已拒绝操作并保留文件",
                "file-missing" => "找不到已完成的文件",
                "file-unverified" => "无法确认文件或续传数据归属，已保留",
                "download-not-complete" => "任务尚未完成",
                other => other,
            };
            format!(
                "已处理 {} 项，跳过 {} 项 · #{} {}",
                self.done.len(),
                self.skipped.len(),
                item.id,
                why
            )
        } else {
            format!("已处理 {} 项", self.done.len())
        }
    }
}
pub fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB", "PB", "EB"] {
        if value < 1024. {
            return if unit == "B" || value >= 100. {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}
pub fn speed(n: u64) -> String {
    if n == 0 {
        "—".into()
    } else {
        format!("{}/s", bytes(n))
    }
}
