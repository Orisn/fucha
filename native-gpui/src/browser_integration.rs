//! Explicit opt-in integration for the standalone Windows edition only.
//!
//! Registration writes Fucha's own native-messaging host entries under HKCU for Microsoft Edge
//! and Google Chrome, plus a private permission file and a materialized unpacked extension. It
//! never edits MDM's host, MDM's extension or any browser profile/login data.
use crate::{
    edge_inbox::{self, HOST, Inbox, ORIGIN},
    win_registry::{Registry, SystemRegistry},
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const UNINSTALL_FLAG: &str = "--fucha-uninstall-cleanup";
pub const HANDOFF_DIR: &str = "browser-handoff-v1";
pub const EXTENSION_DIR: &str = "browser-extension-v1";
pub const MANIFEST_FILE: &str = "host-manifest.json";
pub const PERMISSION_FILE: &str = "permission.json";
pub const EDGE_HOST_KEY: &str =
    r"Software\Microsoft\Edge\NativeMessagingHosts\com.fucha.download_link";
pub const CHROME_HOST_KEY: &str =
    r"Software\Google\Chrome\NativeMessagingHosts\com.fucha.download_link";
pub const BROWSER_KEYS: [(&str, &str); 2] = [
    ("Microsoft Edge", EDGE_HOST_KEY),
    ("Google Chrome", CHROME_HOST_KEY),
];
#[cfg(test)]
pub const EXTENSION_KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAu6wI3MCvig5Z1ACO7Dh3RSi7pQ/jKK3UkCTNvl3mh8PdF9Gmw6rWtOjdQkPM0BHIXt48xo4FrZ8UAKTZnIdx1CPRtCJL7wSnG3ixxDlV7dNSvjvJCUkFMSi7JaHY7zyx/vdi8OIFpaHqdpnRBPOEtduFRmtqQSMsZgOtljmv9EjtQMT8mFI45Rc8ultK+7Chwybl7Yjeay8Tz4HBuwfE6bntXV7uxbziaWxsNuHEro7hfMFN1IKs4rQbIflqCNSAp5bQO06ncfTjZslq/JK5speWzvKCyZzPgSY/PG6Wh4pTfuwizXlp2+TNe2AAKs9sCa9cOf40Uo3xKIImjZnGXQIDAQAB";
pub const EXTENSION_MANIFEST: &str = include_str!("../edge-handoff/manifest.json");
pub const EXTENSION_BACKGROUND: &str = include_str!("../edge-handoff/background.js");

#[derive(Clone, Debug)]
pub struct Paths {
    pub local_data: PathBuf,
    pub host_exe: PathBuf,
    pub manifest: PathBuf,
    pub permission: PathBuf,
    pub extension: PathBuf,
}

impl Paths {
    pub fn new(local_data: &Path, host_exe: &Path) -> Self {
        let fucha = local_data.join("Fucha");
        let handoff = fucha.join(HANDOFF_DIR);
        Self {
            local_data: local_data.to_path_buf(),
            host_exe: host_exe.to_path_buf(),
            manifest: handoff.join(MANIFEST_FILE),
            permission: handoff.join(PERMISSION_FILE),
            extension: fucha.join(EXTENSION_DIR),
        }
    }

    pub fn runtime() -> Result<Self, String> {
        let local = dirs::data_local_dir()
            .ok_or("找不到当前用户的本地数据目录")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let current = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        #[cfg(feature = "standalone-distribution")]
        let host = {
            let _install = crate::pair_updates::Install::locate(&current)
                .map_err(|e| format!("无法定位独立版稳定宿主入口：{e}"))?;
            // A pre-cold-wake bootstrap handles native stdin itself, before selecting updates.
            // Bind to the current verified pair; ordinary launches refresh this owned manifest.
            current.clone()
        };
        #[cfg(not(feature = "standalone-distribution"))]
        let host = {
            let _ = current;
            return Err("仅 Windows 独立发布版可以注册浏览器接管宿主".into());
        };
        Ok(Self::new(&local, &host))
    }

    pub fn extension_display_path() -> String {
        dirs::data_local_dir()
            .map(|local| plain_path(&local.join("Fucha").join(EXTENSION_DIR)))
            .unwrap_or_default()
    }
}

fn plain_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    // Avoid a verbatim prefix in native messaging manifests and registry command lines.
    let trimmed = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"));
    if let Some(rest) = trimmed {
        return rest;
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn same_path_text(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.strip_prefix(r"\\?\").unwrap_or(s);
        s.replace('/', "\\").trim_end_matches('\\').to_owned()
    };
    let (a, b) = (norm(a), norm(b));
    a.eq_ignore_ascii_case(&b)
}

fn safe_host(exe: &Path) -> Result<PathBuf, String> {
    let exe = exe
        .canonicalize()
        .map_err(|e| format!("找不到浮槎稳定宿主程序：{e}"))?;
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case("fucha-gpui.exe") {
        return Err("浏览器原生宿主必须指向稳定入口 fucha-gpui.exe".into());
    }
    let meta = fs::symlink_metadata(&exe).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("拒绝使用重解析点作为浏览器原生宿主".into());
        }
    }
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("浏览器原生宿主不是普通文件".into());
    }
    Ok(exe)
}

fn ensure_product_dir(local: &Path) -> Result<PathBuf, String> {
    let base = local
        .canonicalize()
        .map_err(|e| format!("当前用户本地数据目录不可用：{e}"))?;
    edge_inbox::own_dir(&base, "Fucha").map_err(|e| format!("无法创建浮槎数据目录：{e}"))
}

fn write_owned_file(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(_) = edge_inbox::check_file(path)? {
        if fs::read(path).ok().as_deref() == Some(bytes) {
            return Ok(());
        }
        fs::remove_file(path)?;
    }
    let mut scratch = tempfile::Builder::new().prefix("write-").tempfile_in(dir)?;
    scratch.as_file_mut().write_all(bytes)?;
    scratch.as_file_mut().flush()?;
    scratch.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

fn host_manifest(host: &Path) -> Result<Vec<u8>, String> {
    let value = serde_json::json!({
        "name": HOST,
        "description": "Fucha standalone explicit download handoff",
        "path": plain_path(host),
        "type": "stdio",
        "allowed_origins": [ORIGIN],
    });
    serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())
}

fn check_manifest_file(path: &Path) -> Result<(), String> {
    if edge_inbox::check_file(path)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(());
    }
    let value: serde_json::Value = serde_json::from_slice(
        &fs::read(path).map_err(|e| format!("无法读取现有原生宿主清单：{e}"))?,
    )
    .map_err(|_| "现有原生宿主清单格式损坏；未覆盖".to_owned())?;
    if value.get("name").and_then(|v| v.as_str()) != Some(HOST) {
        return Err("现有清单不属于浮槎独立浏览器接管；未覆盖".into());
    }
    Ok(())
}

fn write_manifest(paths: &Paths) -> Result<(), String> {
    let handoff = paths.manifest.parent().ok_or("找不到浏览器交接目录")?;
    let expected = host_manifest(&paths.host_exe)?;
    check_manifest_file(&paths.manifest)?;
    write_owned_file(handoff, &paths.manifest, &expected)
        .map_err(|e| format!("无法写入浮槎浏览器宿主清单：{e}"))
}

pub fn materialize_extension(local_data: &Path) -> Result<PathBuf, String> {
    let product = ensure_product_dir(local_data)?;
    let dir = edge_inbox::own_dir(&product, EXTENSION_DIR)
        .map_err(|e| format!("无法创建独立浏览器扩展目录：{e}"))?;
    write_owned_file(
        &dir,
        &dir.join("manifest.json"),
        EXTENSION_MANIFEST.as_bytes(),
    )
    .map_err(|e| format!("无法写入浏览器扩展清单：{e}"))?;
    write_owned_file(
        &dir,
        &dir.join("background.js"),
        EXTENSION_BACKGROUND.as_bytes(),
    )
    .map_err(|e| format!("无法写入浏览器扩展脚本：{e}"))?;
    Ok(dir)
}

fn legacy_owned_manifest(paths: &Paths, candidate: &str) -> bool {
    let legacy = paths
        .local_data
        .join("Fucha")
        .join("edge-handoff-v1")
        .join("host-manifest.json");
    if !same_path_text(candidate, &plain_path(&legacy)) {
        return false;
    }
    let Ok(bytes) = fs::read(&legacy) else {
        // The registry still points into Fucha's own legacy directory; it is safe to replace.
        return true;
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_owned))
        .is_some_and(|name| name == HOST)
}

fn is_our_manifest_value(paths: &Paths, value: &str) -> bool {
    same_path_text(value, &plain_path(&paths.manifest))
}

fn restore_keys(registry: &dyn Registry, old: &[(String, Option<String>)]) {
    for (key, value) in old.iter().rev() {
        match value {
            Some(value) => {
                let _ = registry.set(key, "", value);
            }
            None => {
                let _ = registry.delete_tree(key);
            }
        }
    }
}

fn refresh_owned_at(paths: &Paths, registry: &dyn Registry) -> Result<(), String> {
    let _inbox =
        Inbox::at(&paths.local_data).map_err(|_| "未发现有效的接管授权，请在设置中重新确认")?;
    let mut ours = false;
    for (_, key) in BROWSER_KEYS {
        match registry.get(key, "").map_err(|e| e.to_string())? {
            Some(value) if is_our_manifest_value(paths, &value) => ours = true,
            Some(_) => return Err("宿主登记不属于此安装；未更改".into()),
            None => {}
        }
    }
    if !ours {
        return Err("浏览器宿主未登记；请在设置中重新确认".into());
    }
    materialize_extension(&paths.local_data)?;
    write_manifest(paths)
}

#[cfg(all(windows, feature = "standalone-distribution"))]
pub fn refresh_owned_installation() -> Result<(), String> {
    refresh_owned_at(&Paths::runtime()?, &SystemRegistry)
}

pub fn enable_at(paths: &Paths, registry: &dyn Registry) -> Result<(), String> {
    let base = paths
        .local_data
        .canonicalize()
        .map_err(|e| format!("无法定位当前用户本地数据目录：{e}"))?;
    let host = safe_host(&paths.host_exe)?;
    let paths = Paths::new(&base, &host);
    let mut previous = Vec::new();
    for (browser, key) in BROWSER_KEYS {
        let current = registry
            .get(key, "")
            .map_err(|e| format!("无法检查 {browser} 的现有浏览器宿主登记：{e}"))?;
        if let Some(value) = &current
            && !is_our_manifest_value(&paths, value)
            && !legacy_owned_manifest(&paths, value)
        {
            return Err(format!(
                "{browser} 的 {HOST} 已被其他程序登记；未修改任何设置或原 MDM 集成"
            ));
        }
        previous.push((key.to_owned(), current));
    }

    let inbox = Inbox::create_at(&base).map_err(|e| format!("无法准备浮槎浏览器交接目录：{e}"))?;
    let extension = materialize_extension(&base)?;
    if extension != paths.extension {
        return Err("浏览器扩展目录与浮槎独立目录不一致".into());
    }
    write_manifest(&paths)?;
    inbox
        .write_permission()
        .map_err(|e| format!("无法写入浏览器交接启用标记：{e}"))?;
    if let Err(e) = inbox.clear_pending() {
        inbox.remove_permission();
        let _ = fs::remove_file(&paths.manifest);
        return Err(format!("无法清理旧的浏览器交接请求：{e}"));
    }

    for (index, (browser, key)) in BROWSER_KEYS.iter().enumerate() {
        if let Err(e) = registry.set(key, "", &plain_path(&paths.manifest)) {
            restore_keys(registry, &previous[..=index]);
            inbox.remove_permission();
            let _ = fs::remove_file(&paths.manifest);
            return Err(format!("无法为 {browser} 注册浮槎原生宿主：{e}"));
        }
    }
    Ok(())
}

fn unregister_keys(paths: &Paths, registry: &dyn Registry) -> Vec<String> {
    let mut errors = Vec::new();
    for (browser, key) in BROWSER_KEYS {
        match registry.get(key, "") {
            Ok(Some(value))
                if is_our_manifest_value(paths, &value) || legacy_owned_manifest(paths, &value) =>
            {
                if let Err(e) = registry.delete_tree(key) {
                    errors.push(format!("无法注销 {browser} 的浮槎宿主：{e}"));
                }
            }
            Ok(_) => {}
            Err(e) => errors.push(format!("无法读取 {browser} 的浮槎宿主登记：{e}")),
        }
    }
    errors
}

fn cleanup_handoff(root: &Path) -> io::Result<()> {
    for leaf in ["requests", "responses"] {
        if let Ok(dir) = edge_inbox::check_dir(root, leaf) {
            for item in fs::read_dir(&dir)? {
                let item = item?;
                let path = item.path();
                if edge_inbox::check_file(&path)?.is_some() {
                    let _ = fs::remove_file(path);
                }
            }
            let _ = fs::remove_dir(dir);
        }
    }
    for leaf in [
        "worker.heartbeat",
        "wake.lock",
        "inbox.lock",
        PERMISSION_FILE,
        MANIFEST_FILE,
    ] {
        let path = root.join(leaf);
        if edge_inbox::check_file(&path).ok().flatten().is_some() {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(root);
    Ok(())
}

fn cleanup_extension(local_data: &Path) -> io::Result<()> {
    let product = match edge_inbox::check_dir(local_data, "Fucha") {
        Ok(product) => product,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let dir = match edge_inbox::check_dir(&product, EXTENSION_DIR) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for (name, expected) in [
        ("manifest.json", EXTENSION_MANIFEST.as_bytes()),
        ("background.js", EXTENSION_BACKGROUND.as_bytes()),
    ] {
        let path = dir.join(name);
        if edge_inbox::check_file(&path)?.is_some()
            && fs::read(&path).ok().as_deref() == Some(expected)
        {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

pub fn disable_at(
    paths: &Paths,
    registry: &dyn Registry,
    remove_extension: bool,
) -> Result<(), String> {
    let base = paths
        .local_data
        .canonicalize()
        .map_err(|e| format!("无法定位当前用户本地数据目录：{e}"))?;
    let paths = Paths::new(&base, &paths.host_exe);
    let mut errors = Vec::new();

    // Clear pending requests while permission is still valid so a later re-enable cannot replay
    // an old browser download. Then removing permission disables the host immediately.
    if let Ok(inbox) = Inbox::at(&base) {
        if let Err(e) = inbox.clear_pending() {
            errors.push(format!("无法清理待处理的浏览器交接：{e}"));
        }
    }
    if edge_inbox::check_file(&paths.permission)
        .ok()
        .flatten()
        .is_some()
    {
        if let Err(e) = fs::remove_file(&paths.permission) {
            errors.push(format!("无法关闭浏览器交接标记：{e}"));
        }
    }
    if edge_inbox::check_file(&paths.manifest)
        .ok()
        .flatten()
        .is_some()
    {
        let owned = fs::read(&paths.manifest)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_owned))
            .is_some_and(|name| name == HOST);
        if owned {
            if let Err(e) = fs::remove_file(&paths.manifest) {
                errors.push(format!("无法移除浏览器宿主清单：{e}"));
            }
        }
    }
    errors.extend(unregister_keys(&paths, registry));
    if remove_extension {
        if let Ok(product) = edge_inbox::check_dir(&base, "Fucha") {
            if let Ok(handoff) = edge_inbox::check_dir(&product, HANDOFF_DIR) {
                if let Err(e) = cleanup_handoff(&handoff) {
                    errors.push(format!("无法清理浏览器交接目录：{e}"));
                }
            }
        }
        if let Err(e) = cleanup_extension(&base) {
            errors.push(format!("无法清理浏览器扩展文件：{e}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}

pub fn disable(paths: &Paths) -> Result<(), String> {
    disable_at(paths, &SystemRegistry, false)
}

pub fn enable(paths: &Paths) -> Result<(), String> {
    enable_at(paths, &SystemRegistry)
}

pub fn uninstall_cleanup_at(paths: &Paths, registry: &dyn Registry) -> Result<(), String> {
    disable_at(paths, registry, true)
}

pub fn uninstall_cleanup() -> Result<(), String> {
    let paths = Paths::runtime()?;
    uninstall_cleanup_at(&paths, &SystemRegistry)
}

pub fn open_extension_folder() -> Result<(), String> {
    let local = dirs::data_local_dir().ok_or("找不到当前用户的本地数据目录")?;
    let dir = materialize_extension(&local)?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开浏览器扩展目录：{e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dir;
        Err("仅 Windows 独立版支持打开扩展目录".into())
    }
}

/// Only claim files that appear directly accessible without the browser session. Use the
/// owned downloader's configured route, never browser cookies, authorization or referrers.
/// HEAD-unsupported, redirected, unclassified, auth-gated or slow responses stay in Edge.
pub(crate) fn public_file_metadata(url: &str, proxy: &crate::owned::ProxyMode) -> bool {
    use reqwest::{blocking::Client, header, redirect};
    use std::time::Duration;
    let mut builder = Client::builder()
        .timeout(Duration::from_millis(1500))
        .redirect(redirect::Policy::none())
        .referer(false);
    builder = match proxy {
        crate::owned::ProxyMode::Direct => builder.no_proxy(),
        crate::owned::ProxyMode::System => builder,
        crate::owned::ProxyMode::Manual(url) => match reqwest::Proxy::all(url) {
            Ok(value) => builder.no_proxy().proxy(value),
            Err(_) => return false,
        },
    };
    let Ok(response) = builder.build().and_then(|client| client.head(url).send()) else {
        return false;
    };
    if response.status() != reqwest::StatusCode::OK
        || response.headers().contains_key(header::WWW_AUTHENTICATE)
    {
        return false;
    }
    let mime = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
        return false;
    }
    !mime.is_empty()
        || response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| {
                h.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("attachment")
            })
}
/// Build the download request handed to the owned core. The empty directory keeps the core's
/// existing default-directory behavior unchanged.
pub fn browser_add(request: &edge_inbox::Request) -> Result<crate::model::Add, String> {
    let add = crate::model::Add {
        url: request.url.clone(),
        name: request.filename.clone(),
        dir: String::new(),
        category: None,
        later: false,
    };
    add.validate()?;
    Ok(add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge_inbox::{EXTENSION_ID, VERSION};
    use crate::win_registry::MemoryRegistry;
    use sha2::{Digest, Sha256};

    #[test]
    fn anonymous_metadata_requires_real_public_file_and_never_follows_login() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        for (status, extra, ok) in [
            ("200 OK", "Content-Type: application/octet-stream\r\n", true),
            (
                "200 OK",
                "Content-Disposition: attachment; filename=x\r\n",
                true,
            ),
            (
                "200 OK",
                "Content-Type: text/html; charset=utf-8\r\n",
                false,
            ),
            (
                "200 OK",
                "Content-Type: text/plain\r\nWWW-Authenticate: Basic\r\n",
                false,
            ),
            ("401 Unauthorized", "Content-Type: text/plain\r\n", false),
            ("302 Found", "Location: http://127.0.0.1:1/login\r\n", false),
            ("405 Method Not Allowed", "", false),
        ] {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = l.local_addr().unwrap();
            let thread = std::thread::spawn(move || {
                let (mut stream, _) = l.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim(), "HEAD /public HTTP/1.1");
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    assert!(
                        !["cookie:", "authorization:", "referer:"]
                            .iter()
                            .any(|s| lower.starts_with(s))
                    );
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: 4\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            assert_eq!(
                public_file_metadata(
                    &format!("http://{addr}/public"),
                    &crate::owned::ProxyMode::Direct
                ),
                ok
            );
            thread.join().unwrap();
        }
    }

    const MDM_KEY: &str =
        r"Software\Google\Chrome\NativeMessagingHosts\com.misterdownloadmanager.host";
    const MDM_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn fixture() -> (tempfile::TempDir, Paths) {
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("local");
        fs::create_dir(&local).unwrap();
        let host = temp.path().join("fucha-gpui.exe");
        fs::write(&host, b"fixture").unwrap();
        let paths = Paths::new(&local, &host);
        (temp, paths)
    }

    fn decode_b64(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buffer = 0u32;
        let mut bits = 0u32;
        for byte in text.bytes() {
            if byte == b'=' {
                break;
            }
            let value = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => continue,
            } as u32;
            buffer = (buffer << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn embedded_extension_has_fixed_id_and_never_requests_login_data() {
        let manifest: serde_json::Value = serde_json::from_str(EXTENSION_MANIFEST).unwrap();
        assert_eq!(manifest["key"], EXTENSION_KEY);
        let permissions: Vec<&str> = manifest["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(
            permissions,
            ["downloads", "nativeMessaging", "contextMenus"]
        );
        assert!(manifest.get("host_permissions").is_none());
        assert!(!EXTENSION_BACKGROUND.contains("chrome.cookies"));
        assert!(!EXTENSION_BACKGROUND.contains("browser.cookies"));
        assert!(!EXTENSION_BACKGROUND.contains("Cookie"));
        let digest = Sha256::digest(decode_b64(EXTENSION_KEY));
        let alphabet = b"abcdefghijklmnop";
        let mut id = String::new();
        for byte in &digest[..16] {
            id.push(alphabet[(byte >> 4) as usize] as char);
            id.push(alphabet[(byte & 15) as usize] as char);
        }
        assert_eq!(id, EXTENSION_ID);
    }

    #[test]
    fn enable_writes_only_fucha_host_and_is_isolated_from_mdm() {
        let (_temp, paths) = fixture();
        let registry = MemoryRegistry::new();
        registry
            .set(
                "Software\\MisterDownloadManager",
                "InstallLanguage",
                "zh-CN",
            )
            .unwrap();
        registry.set(MDM_KEY, "", r"C:\MDM\nm-host.json").unwrap();
        registry
            .set(
                MDM_RUN,
                "MisterDownloadManager",
                r#""C:\MDM\misterdownloadmanager.exe" /startup"#,
            )
            .unwrap();

        enable_at(&paths, &registry).unwrap();
        let manifest_path = plain_path(&paths.manifest);
        assert_eq!(
            registry.get(EDGE_HOST_KEY, "").unwrap().as_deref(),
            Some(manifest_path.as_str())
        );
        assert_eq!(
            registry.get(CHROME_HOST_KEY, "").unwrap().as_deref(),
            Some(manifest_path.as_str())
        );
        assert_eq!(
            registry.get(MDM_KEY, "").unwrap().as_deref(),
            Some(r"C:\MDM\nm-host.json")
        );
        assert_eq!(
            registry
                .get(MDM_RUN, "MisterDownloadManager")
                .unwrap()
                .as_deref(),
            Some(r#""C:\MDM\misterdownloadmanager.exe" /startup"#)
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&paths.manifest).unwrap()).unwrap();
        assert_eq!(manifest["name"], HOST);
        assert_eq!(manifest["type"], "stdio");
        assert_eq!(manifest["allowed_origins"][0], ORIGIN);
        assert_eq!(
            manifest["path"],
            plain_path(&safe_host(&paths.host_exe).unwrap())
        );
        let permission: serde_json::Value =
            serde_json::from_slice(&fs::read(&paths.permission).unwrap()).unwrap();
        assert_eq!(permission["version"], VERSION);
        assert_eq!(permission["origin"], ORIGIN);
        assert_eq!(
            fs::read(paths.extension.join("manifest.json")).unwrap(),
            EXTENSION_MANIFEST.as_bytes()
        );
        assert_eq!(
            fs::read(paths.extension.join("background.js")).unwrap(),
            EXTENSION_BACKGROUND.as_bytes()
        );
        Inbox::at(&paths.local_data).unwrap();
    }

    #[test]
    fn upgrade_refresh_does_not_clear_requests_or_grant_permissions() {
        let (_temp, paths) = fixture();
        let registry = MemoryRegistry::new();
        assert!(refresh_owned_at(&paths, &registry).is_err());
        enable_at(&paths, &registry).unwrap();
        let pending = paths
            .manifest
            .parent()
            .unwrap()
            .join("requests/abc123.json");
        std::fs::write(&pending, b"sentinel").unwrap();
        refresh_owned_at(&paths, &registry).unwrap();
        assert_eq!(std::fs::read(&pending).unwrap(), b"sentinel");
        registry
            .set(EDGE_HOST_KEY, "", r"C:\\AnotherApp\\manifest.json")
            .unwrap();
        assert!(refresh_owned_at(&paths, &registry).is_err());
        assert!(pending.exists());
    }

    #[test]
    fn foreign_host_registration_is_never_overwritten() {
        let (_temp, paths) = fixture();
        let registry = MemoryRegistry::with(EDGE_HOST_KEY, "", r"C:\Other\host.json");
        let before = registry.entries();
        assert!(enable_at(&paths, &registry).is_err());
        assert_eq!(registry.entries(), before);
        assert!(!paths.permission.exists());
        assert!(!paths.manifest.exists());
    }

    #[test]
    fn disable_and_uninstall_remove_only_owned_configuration() {
        let (_temp, paths) = fixture();
        let registry = MemoryRegistry::new();
        registry.set(MDM_KEY, "", r"C:\MDM\nm-host.json").unwrap();
        enable_at(&paths, &registry).unwrap();
        disable_at(&paths, &registry, false).unwrap();
        assert_eq!(registry.get(EDGE_HOST_KEY, "").unwrap(), None);
        assert_eq!(registry.get(CHROME_HOST_KEY, "").unwrap(), None);
        assert_eq!(
            registry.get(MDM_KEY, "").unwrap().as_deref(),
            Some(r"C:\MDM\nm-host.json")
        );
        assert!(!paths.permission.exists());
        assert!(!paths.manifest.exists());
        assert!(paths.extension.join("manifest.json").is_file());

        enable_at(&paths, &registry).unwrap();
        uninstall_cleanup_at(&paths, &registry).unwrap();
        assert!(!paths.extension.join("manifest.json").exists());
        assert!(!paths.extension.join("background.js").exists());
        assert!(!paths.extension.exists());
    }

    #[test]
    fn disable_leaves_a_foreign_replacement_entry_untouched() {
        let (_temp, paths) = fixture();
        let registry = MemoryRegistry::new();
        enable_at(&paths, &registry).unwrap();
        registry
            .set(EDGE_HOST_KEY, "", r"C:\SomeoneElse\manifest.json")
            .unwrap();
        disable_at(&paths, &registry, false).unwrap();
        assert_eq!(
            registry.get(EDGE_HOST_KEY, "").unwrap().as_deref(),
            Some(r"C:\SomeoneElse\manifest.json")
        );
        assert_eq!(registry.get(CHROME_HOST_KEY, "").unwrap(), None);
    }

    #[test]
    fn core_add_keeps_default_directory_and_validates_fields() {
        let request = edge_inbox::Request {
            version: VERSION,
            id: "abcdef123456".into(),
            url: "https://example.invalid/file.bin".into(),
            filename: "file.bin".into(),
        };
        let add = browser_add(&request).unwrap();
        assert!(add.dir.is_empty());
        assert_eq!(add.name, "file.bin");
        assert!(!add.later);
        assert!(add.category.is_none());
        assert!(
            browser_add(&edge_inbox::Request {
                filename: "../bad".into(),
                ..request
            })
            .is_err()
        );
    }
}
