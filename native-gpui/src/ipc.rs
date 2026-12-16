//! Client for the existing single-line, authenticated loopback protocol.
//! No listener, app launch, setting changes in the core, or implicit retry of writes.
use crate::model::{Command, Done, List};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_REQUEST: usize = 1 << 20;
const MAX_RESPONSE: u64 = 32 << 20;
const UNCERTAIN: &str = "未收到完整回复。请核对任务列表后再操作，避免重复提交。";

#[derive(Deserialize, PartialEq, Eq)]
pub struct Endpoint {
    port: u16,
    token: String,
}
fn data_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("MDM_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("data")))
        .filter(|p| p.is_dir())
    {
        return Ok(dir);
    }
    dirs::data_dir()
        .map(|dir| dir.join("misterdownloadmanager"))
        .ok_or_else(|| "找不到本机数据目录".into())
}

fn limited_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(limit + 1).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 <= limit).then_some(buf)
}
pub fn browsers() -> Vec<String> {
    let Some(raw) = data_dir()
        .ok()
        .and_then(|dir| limited_file(&dir.join("extension-seen"), 65536))
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&raw)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(10)
        .map(|s| s.replace('\t', " "))
        .collect()
}
impl Endpoint {
    pub fn read() -> Result<Self, String> {
        let data = limited_file(&data_dir()?.join("ipc.json"), 8192)
            .ok_or("请先启动本机浮槎下载核心或 MDM")?;
        serde_json::from_slice::<Self>(&data)
            .ok()
            .filter(|ep| ep.port != 0 && !ep.token.is_empty())
            .ok_or_else(|| "本机连接信息无效，请重启下载核心".into())
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }

    fn encode(&self, mut payload: Value) -> Result<Vec<u8>, String> {
        payload["token"] = json!(&self.token);
        let mut bytes = serde_json::to_vec(&payload).map_err(|_| "请求格式不正确")?;
        bytes.push(b'\n');
        if bytes.len() > MAX_REQUEST {
            return Err("请求过长，请减少任务数量".into());
        }
        Ok(bytes)
    }

    fn exchange(&self, payload: Value) -> Result<String, String> {
        let bytes = self.encode(payload)?;
        let mut stream = TcpStream::connect_timeout(&self.addr(), Duration::from_millis(500))
            .map_err(|_| "无法连接本机下载核心")?;
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(|_| "连接异常")?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|_| "连接异常")?;
        stream.write_all(&bytes).map_err(|_| UNCERTAIN)?;
        read_reply(stream)
    }

    pub fn snapshot(&self) -> Result<List, String> {
        parse(&self.exchange(json!({"query":"list"}))?)
    }

    pub fn send(&self, command: &Command) -> Result<String, String> {
        if Self::read()? != *self {
            return Err("下载核心已切换，请刷新后重新选择任务".into());
        }
        describe(command, &self.exchange(command.payload())?)
    }
}

fn read_reply(stream: impl Read) -> Result<String, String> {
    let mut line = String::new();
    BufReader::new(stream.take(MAX_RESPONSE))
        .read_line(&mut line)
        .map_err(|_| UNCERTAIN)?;
    if !line.ends_with('\n') {
        return Err(UNCERTAIN.into());
    }
    Ok(line.trim_end().to_owned())
}

fn parse<T: serde::de::DeserializeOwned>(line: &str) -> Result<T, String> {
    // Do not include wire bytes, addresses, tokens or signed URLs in errors.
    match line {
        "denied" => return Err("本机授权已失效，请刷新".into()),
        "timeout" => return Err(UNCERTAIN.into()),
        "gone" => return Err("本机核心正在关闭".into()),
        "too-large" => return Err("任务过多，请分批操作".into()),
        _ => {}
    }
    #[derive(Deserialize)]
    struct Failure {
        #[serde(rename = "error")]
        _error: String,
        code: Option<String>,
    }
    if let Ok(err) = serde_json::from_str::<Failure>(line) {
        return Err(match err.code.as_deref() {
            Some("api-off") => "本地自动化 API 未开启。请在下载核心中手动开启后重试。",
            Some("unknown-queue") => "队列已不存在，请刷新",
            _ => "下载核心拒绝了请求，请检查输入或刷新任务列表",
        }
        .into());
    }
    serde_json::from_str(line).map_err(|_| UNCERTAIN.into())
}
fn describe(cmd: &Command, line: &str) -> Result<String, String> {
    match cmd {
        // A plain add is accepted for processing before the engine validates it.
        Command::Add(_) if line == "ok" => Ok("请求已送达，请在列表中确认是否成功添加".into()),
        Command::Add(_) => parse::<serde::de::IgnoredAny>(line).and(Err(UNCERTAIN.into())),
        Command::Act(..) => Ok(parse::<Done>(line)?.describe()),
        Command::Queue { start, .. } => {
            let reply = parse::<Done>(line)?;
            if reply.skipped.is_empty() {
                Ok(if *start {
                    "队列已启动"
                } else {
                    "队列已停止"
                }
                .into())
            } else {
                Ok(reply.describe())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Add, Status};

    #[test]
    fn fake_exchange_is_flat_private_and_loopback_only() {
        let ep: Endpoint = serde_json::from_value(
            json!({"port":1234,"host":"example.invalid","token":"test-only"}),
        )
        .unwrap();
        assert_eq!(ep.addr().ip(), Ipv4Addr::LOCALHOST);
        let line = ep
            .encode(Command::Act(Action::Pause, vec![1, 2]).payload())
            .unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(
            serde_json::from_slice::<Value>(&line).unwrap(),
            json!({"token":"test-only","action":"pause","ids":[1,2]})
        );
        let reply=read_reply(concat!(r#"{"downloads":[{"id":3,"file":"foo","url":"https://example.invalid/?sig=secret","path":"foo","status":"Downloading","downloaded":7,"speed":10}],"speed":10}"#,"\n").as_bytes()).unwrap();
        let list = parse::<List>(&reply).unwrap();
        assert_eq!(list.downloads[0].status, Status::Downloading);
        assert_eq!(list.downloads[0].source(), "example.invalid");
        assert_eq!(list.downloads[0].progress(), None);
    }

    #[test]
    fn no_false_success_or_leaked_reply() {
        let cmd = Command::Add(Add {
            url: "https://example.invalid/a".into(),
            ..Add::default()
        });
        assert_eq!(
            cmd.payload(),
            json!({"url":"https://example.invalid/a","silent":true,"later":false})
        );
        assert!(describe(&cmd, "ok").unwrap().contains("确认"));
        for line in [
            "timeout",
            "denied",
            "not-json",
            r#"{"error":"secret","code":"api-off"}"#,
        ] {
            assert!(!describe(&cmd, line).unwrap_err().contains("secret"));
        }
        assert!(
            parse::<List>(r#"{"error":"blocked","code":"api-off"}"#)
                .err()
                .unwrap()
                .contains("未开启")
        );
        assert!(read_reply(&b"ok"[..]).is_err());
        let reply = describe(
            &Command::Act(Action::Remove, vec![7, 8]),
            r#"{"done":[7],"skipped":[{"id":8,"why":"not running"}]}"#,
        )
        .unwrap();
        assert!(reply.contains("跳过 1 项"));
    }
}
