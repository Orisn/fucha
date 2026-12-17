//! Explicit, opt-in Edge link mailbox. No network client, browser data, or external MDM.
#![allow(dead_code)] // Built from both the host and the GUI, which use opposite sides.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub const HOST: &str = "com.fucha.download_link";
pub const CAP: usize = 8192;
const MAIL: &str = "pending-link.json";
const CONFIG: &str = "allowed-origin.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permission {
    version: u32,
    origin: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    version: u32,
    action: String,
    url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intake {
    Accepted,
    Occupied,
    Refused,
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
fn check_dir(parent: &Path, leaf: &str) -> io::Result<PathBuf> {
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
fn check_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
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
fn edge_origin(value: &str) -> bool {
    value
        .strip_prefix("chrome-extension://")
        .and_then(|v| v.strip_suffix('/'))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|ch| (b'a'..=b'p').contains(&ch)))
}

fn offer_id(id: &str) -> bool {
    (6..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn acceptable_link(value: &str) -> Option<String> {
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
pub struct Inbox {
    dir: PathBuf,
}
impl Inbox {
    pub fn user() -> io::Result<Self> {
        Self::at(&dirs::data_local_dir().ok_or(io::ErrorKind::NotFound)?)
    }
    fn at(local: &Path) -> io::Result<Self> {
        let base = local.canonicalize()?;
        let dir = check_dir(&check_dir(&base, "Fucha")?, "edge-handoff-v1")?;
        let _ = Self::enabled(&dir)?;
        Ok(Self { dir })
    }
    fn enabled(dir: &Path) -> io::Result<Permission> {
        let config: Permission = read_json(&dir.join(CONFIG))?.ok_or(io::ErrorKind::NotFound)?;
        if config.version != 1 || !edge_origin(&config.origin) {
            return Err(invalid());
        }
        Ok(config)
    }
    fn lock(&self) -> io::Result<File> {
        if self.dir.canonicalize()? != self.dir {
            return Err(invalid());
        }
        let path = self.dir.join("inbox.lock");
        check_file(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(io::Error::from)?;
        let _ = Self::enabled(&self.dir)?;
        Ok(file)
    }
    pub fn peek(&self) -> io::Result<Option<Offer>> {
        let _lock = self.lock()?;
        let offer: Option<Offer> = read_json(&self.dir.join(MAIL))?;
        if offer.as_ref().is_some_and(|m| {
            !offer_id(&m.id) || acceptable_link(&m.url).as_deref() != Some(m.url.as_str())
        }) {
            return Err(invalid());
        }
        Ok(offer)
    }
    pub fn consume(&self, expected: &Offer) -> io::Result<bool> {
        let _lock = self.lock()?;
        let path = self.dir.join(MAIL);
        let stored: Option<Offer> = read_json(&path)?;
        if stored.as_ref() != Some(expected) {
            return Ok(false);
        }
        fs::remove_file(path).map(|_| true)
    }
    fn deposit(&self, origin: &str, incoming: Message) -> io::Result<Intake> {
        if incoming.version != 1 || incoming.action != "send_link" || !edge_origin(origin) {
            return Ok(Intake::Refused);
        }
        let Some(url) = acceptable_link(&incoming.url) else {
            return Ok(Intake::Refused);
        };
        let _lock = self.lock()?;
        if Self::enabled(&self.dir)?.origin != origin {
            return Ok(Intake::Refused);
        }
        let path = self.dir.join(MAIL);
        if check_file(&path)?.is_some() {
            return Ok(Intake::Occupied);
        }
        let mut scratch = tempfile::Builder::new()
            .prefix("incoming-")
            .tempfile_in(&self.dir)?;
        let id = scratch
            .path()
            .file_name()
            .and_then(|x| x.to_str())
            .and_then(|name| name.strip_prefix("incoming-"))
            .filter(|s| offer_id(s))
            .ok_or_else(invalid)?
            .to_owned();
        serde_json::to_writer(scratch.as_file_mut(), &Offer { id, url })
            .map_err(io::Error::other)?;
        scratch.as_file().sync_all()?;
        scratch.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(Intake::Accepted)
    }
}

fn frame(input: &mut impl Read) -> io::Result<Message> {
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
pub fn serve(
    inbox: &Inbox,
    origin: &str,
    input: &mut impl Read,
    output: &mut impl Write,
) -> io::Result<()> {
    let result = frame(input).and_then(|message| inbox.deposit(origin, message));
    let code = match result {
        Ok(Intake::Accepted) => "accepted",
        Ok(Intake::Occupied) => "pending",
        Ok(Intake::Refused) | Err(_) => "refused",
    };
    // Never send the received address, any path or a secret back to the page/console.
    let payload = serde_json::to_vec(&serde_json::json!({"version":1,"result":code}))
        .map_err(io::Error::other)?;
    output.write_all(&(payload.len() as u32).to_le_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    const EXT: &str = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
    fn test_root() -> (tempfile::TempDir, Inbox) {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            dir.path().join("Fucha"),
            dir.path().join("Fucha/edge-handoff-v1"),
        ] {
            let mut setup = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                setup.mode(0o700);
            }
            setup.create(path).unwrap();
        }
        fs::write(
            dir.path().join("Fucha/edge-handoff-v1").join(CONFIG),
            format!(r#"{{"version":1,"origin":"{EXT}"}}"#),
        )
        .unwrap();
        let inbox = Inbox::at(dir.path()).unwrap();
        (dir, inbox)
    }
    fn call(inbox: &Inbox, origin: &str, json: &[u8]) -> String {
        let mut msg = (json.len() as u32).to_le_bytes().to_vec();
        msg.extend_from_slice(json);
        let mut response = vec![];
        serve(inbox, origin, &mut msg.as_slice(), &mut response).unwrap();
        String::from_utf8(response[4..].to_vec()).unwrap()
    }
    #[test]
    fn explicit_delivery_review_and_ack_are_one_slot_without_network() {
        let (_dir, inbox) = test_root();
        let url = b"{\"version\":1,\"action\":\"send_link\",\"url\":\"https://example.invalid/file#ref\"}";
        assert!(call(&inbox, EXT, url).contains("accepted"));
        assert!(call(&inbox, EXT, url).contains("pending"));
        let got = inbox.peek().unwrap().unwrap();
        assert_eq!(got.url, "https://example.invalid/file");
        assert_eq!(inbox.peek().unwrap(), Some(got.clone()));
        assert!(
            !inbox
                .consume(&Offer {
                    id: got.id.clone(),
                    url: "https://example.invalid/else".into()
                })
                .unwrap()
        );
        assert!(inbox.consume(&got).unwrap());
        assert!(inbox.peek().unwrap().is_none());
    }
    #[test]
    fn refuses_wrong_origin_credentials_and_extra_fields() {
        let (_dir, inbox) = test_root();
        let direct =
            b"{\"version\":1,\"action\":\"send_link\",\"url\":\"https://example.invalid/file\"}";
        assert!(
            call(
                &inbox,
                "chrome-extension://bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb/",
                direct
            )
            .contains("refused")
        );
        for bad in [br#"{"version":1,"action":"send_link","url":"https://user:pass@example.invalid/file"}"#.as_slice(),
                    br#"{"version":1,"action":"send_link","url":"file:///private"}"#,
                    br#"{"version":1,"action":"send_link","url":"https://example.invalid/","cookies":"refuse"}"#] {
            assert!(call(&inbox, EXT, bad).contains("refused"));
        }
        let mut output = vec![];
        serve(
            &inbox,
            EXT,
            &mut u32::MAX.to_le_bytes().as_slice(),
            &mut output,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&output).contains("refused"));
        assert!(inbox.peek().unwrap().is_none());
    }
}
