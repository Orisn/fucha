//! Read-only diagnostics. The browser stamp and IPC endpoint use one data directory.
use crate::{
    ipc::Endpoint,
    model::{Command, List},
    owned::Owned,
};
use std::{io, path::Path, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    NoEndpoint,
    InvalidEndpoint,
    Disconnected,
    ApiOff,
    NoAnswer,
    OwnedUnavailable,
}
impl Issue {
    pub fn title(self) -> &'static str {
        match self {
            Self::NoEndpoint => "没有找到本机 MDM",
            Self::InvalidEndpoint => "MDM 连接信息无效",
            Self::Disconnected => "连不上本机 MDM",
            Self::ApiOff => "MDM 自动化 API 未开启",
            Self::NoAnswer => "MDM 暂未返回下载列表",
            Self::OwnedUnavailable => "浮槎内置核心未连通",
        }
    }
    pub fn guidance(self) -> &'static str {
        match self {
            Self::NoEndpoint => {
                "先启动 MDM。使用自定义数据目录时，让浮槎与 MDM 使用同一个 MDM_DATA_DIR。"
            }
            Self::InvalidEndpoint => "请确认浮槎使用的是正在运行的 MDM 数据目录，然后重试。",
            Self::Disconnected => "请确认 MDM 仍在运行，然后重试。",
            Self::ApiOff => "在 MDM 设置里手动开启 Automation API，浮槎不会代你开启。",
            Self::NoAnswer => "请确认 MDM 没有卡住，再重试读取列表。",
            Self::OwnedUnavailable => {
                "检查开发版：同目录需要匹配的内置核心，请重启；不会转接已安装的 MDM。"
            }
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeHistory {
    #[default]
    Unchecked,
    Seen,
    NotSeen,
    Unavailable,
}
impl EdgeHistory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unchecked => "尚未检查",
            Self::Seen => "有联络记录",
            Self::NotSeen => "暂无联络记录",
            Self::Unavailable => "无法读取联络记录",
        }
    }
}

#[derive(Default, PartialEq, Eq)]
pub struct BrowserHistory {
    pub edge: EdgeHistory,
    pub browsers: Vec<String>,
}

impl BrowserHistory {
    fn in_directory(dir: &Path) -> Self {
        match crate::ipc::limited_file(&dir.join("extension-seen"), 65536) {
            Ok(bytes) => Self::parse(&bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self {
                edge: EdgeHistory::NotSeen,
                ..Self::default()
            },
            Err(_) => Self {
                edge: EdgeHistory::Unavailable,
                ..Self::default()
            },
        }
    }
    fn parse(bytes: &[u8]) -> Self {
        let Ok(lines) = std::str::from_utf8(bytes) else {
            return Self {
                edge: EdgeHistory::Unavailable,
                ..Self::default()
            };
        };
        let mut history = Self {
            edge: EdgeHistory::NotSeen,
            ..Self::default()
        };
        for line in lines.lines() {
            let (browser, version) = line.split_once('\t').unwrap_or((line, ""));
            let browser = browser.trim();
            let version = version.trim();
            if browser.eq_ignore_ascii_case("Microsoft Edge") {
                history.edge = EdgeHistory::Seen;
            }
            if !browser.is_empty() && history.browsers.len() < 10 {
                let pretty = format!("{browser} {version}");
                history.browsers.push(
                    pretty
                        .trim_end()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(80)
                        .collect(),
                );
            }
        }
        history
    }
}

pub enum Control {
    External(Endpoint),
    Owned(Arc<Owned>),
}
impl PartialEq for Control {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::External(a), Self::External(b)) => a == b,
            (Self::Owned(a), Self::Owned(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for Control {}
impl Control {
    pub fn send(&self, cmd: &Command) -> Result<String, String> {
        match self {
            Self::External(endpoint) => endpoint.send(cmd),
            Self::Owned(child) => child.send(cmd),
        }
    }
}

pub struct Probe {
    pub result: Result<(Control, List), Issue>,
    pub history: BrowserHistory,
}

impl Probe {
    pub fn owned(client: Arc<Owned>) -> Self {
        let result = client.snapshot().map(|list| (Control::Owned(client), list));
        Self {
            result,
            history: BrowserHistory::default(),
        }
    }
    pub fn check() -> Self {
        match crate::ipc::data_dir() {
            Ok(dir) => Self::in_directory(&dir, Endpoint::snapshot),
            Err(issue) => Self {
                result: Err(issue),
                history: BrowserHistory::default(),
            },
        }
    }

    fn in_directory(dir: &Path, snapshot: impl FnOnce(&Endpoint) -> Result<List, Issue>) -> Self {
        let result = Endpoint::read_in(dir).and_then(|endpoint| {
            snapshot(&endpoint).map(|list| (Control::External(endpoint), list))
        });
        Self {
            result,
            history: BrowserHistory::in_directory(dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn edge_history_belongs_to_probed_directory_and_accepts_old_format() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::write(
            a.path().join("ipc.json"),
            r#"{"port":4321,"token":"fake-a"}"#,
        )
        .unwrap();
        fs::write(
            b.path().join("ipc.json"),
            r#"{"port":4321,"token":"fake-b"}"#,
        )
        .unwrap();
        fs::write(
            a.path().join("extension-seen"),
            "Chrome\t1\nMicrosoft Edge\n",
        )
        .unwrap();
        fs::write(
            b.path().join("extension-seen"),
            "Not Microsoft Edge\t1\nChrome\t15\n",
        )
        .unwrap();

        let first = Probe::in_directory(a.path(), |_| Ok(List::default()));
        assert!(first.result.is_ok());
        assert_eq!(first.history.edge, EdgeHistory::Seen);
        let second = Probe::in_directory(b.path(), |_| Err(Issue::ApiOff));
        assert!(matches!(second.result, Err(Issue::ApiOff)));
        assert_eq!(second.history.edge, EdgeHistory::NotSeen);
    }
    #[test]
    fn offline_and_bad_history_have_distinct_states() {
        let dir = tempfile::tempdir().unwrap();
        let result =
            Probe::in_directory(dir.path(), |_| panic!("missing endpoint must not connect"));
        assert!(matches!(result.result, Err(Issue::NoEndpoint)));
        assert_eq!(result.history.edge, EdgeHistory::NotSeen);
        fs::write(dir.path().join("ipc.json"), b"{").unwrap();
        fs::write(dir.path().join("extension-seen"), [255]).unwrap();
        let result =
            Probe::in_directory(dir.path(), |_| panic!("invalid endpoint must not connect"));
        assert!(matches!(result.result, Err(Issue::InvalidEndpoint)));
        assert_eq!(result.history.edge, EdgeHistory::Unavailable);
    }
}
