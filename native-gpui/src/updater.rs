//! Self-update for the Windows x64 preview.
//!
//! Release metadata comes from GitHub's HTTPS API. The selected ZIP must be
//! covered by GitHub's asset digest or the release's SHA256SUMS.txt, and the
//! extracted program must be a Windows AMD64 GUI executable. Installation is
//! deliberately two-step: downloads are staged first, then an explicit user
//! action swaps the files and starts the new copy.

use roxmltree::Document;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as FmtWrite,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};
use zip::ZipArchive;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_URL: &str = "https://api.github.com/repos/Orisn/fucha/releases?per_page=100";
const RELEASES_FEED: &str = "https://github.com/Orisn/fucha/releases.atom";
const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";
const MAX_RELEASE_RESPONSE: u64 = 4 * 1024 * 1024;
const MAX_FEED_RESPONSE: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUMS_RESPONSE: u64 = 256 * 1024;
const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STAGED_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STAGED_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const OLD_SUFFIX: &str = ".fucha-old";
const RESTART_PROBE: Duration = Duration::from_secs(2);
const OLD_FILE_CLEANUP_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: Option<u64>,
    pub digest: Option<String>,
    pub checksums_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release),
    Staged(Release, PathBuf),
    Applying(Release),
    Error(String),
}

impl UpdateState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading(_) | Self::Applying(_)
        )
    }
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug)]
struct Swap {
    target: PathBuf,
    backup: Option<PathBuf>,
    installed: bool,
}

pub fn current_version() -> Version {
    Version::parse(CURRENT_VERSION).expect("Cargo package version must be valid semver")
}

pub fn is_supported() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

pub fn check_latest() -> Result<Option<Release>, String> {
    if !is_supported() {
        return Err("自动更新目前仅支持 Windows x64 预览版".into());
    }
    check_for(&current_version())
}

fn check_for(current: &Version) -> Result<Option<Release>, String> {
    let client = http_client(Duration::from_secs(25))?;
    match check_from_url(&client, RELEASES_URL, current) {
        Ok(release) => Ok(release),
        Err(api_error) => check_from_feed(&client, RELEASES_FEED, current)
            .map_err(|feed_error| format!("{api_error}；备用更新源也失败：{feed_error}")),
    }
}

fn http_client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .https_only(true)
        .user_agent(format!("fucha-gpui/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()
        .map_err(|error| format!("无法初始化更新请求：{error}"))
}

fn check_from_url(
    client: &reqwest::blocking::Client,
    url: &str,
    current: &Version,
) -> Result<Option<Release>, String> {
    let mut response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(network_error)?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        return Err(match code {
            403 | 429 => format!("GitHub 请求受限（HTTP {code}），请稍后重试"),
            _ => format!("GitHub 返回错误（HTTP {code}）"),
        });
    }
    let body = read_bounded(&mut response, MAX_RELEASE_RESPONSE)
        .map_err(|error| format!("读取更新信息失败：{error}"))?;
    let releases: Vec<GitHubRelease> =
        serde_json::from_slice(&body).map_err(|_| "GitHub 返回了无法识别的更新信息".to_owned())?;
    Ok(select_update(&releases, current))
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "连接 GitHub 超时，请稍后重试".into()
    } else if error.is_connect() {
        "无法连接 GitHub，请检查网络或代理".into()
    } else {
        format!("网络请求失败：{error}")
    }
}
fn select_update(releases: &[GitHubRelease], current: &Version) -> Option<Release> {
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = parse_release_version(&release.tag_name)?;
            if &version <= current {
                return None;
            }
            let expected_name = format!("Fucha-GPUI-Preview-{version}-windows-x64.zip");
            let asset = release.assets.iter().find(|asset| {
                asset.name == expected_name && !asset.browser_download_url.is_empty()
            })?;
            if asset.size == 0 || asset.size > MAX_UPDATE_BYTES {
                return None;
            }
            let digest = asset.digest.as_deref().and_then(normalize_digest);
            let checksums_url = release
                .assets
                .iter()
                .find(|asset| asset.name == CHECKSUMS_ASSET)
                .map(|asset| asset.browser_download_url.clone())
                .filter(|url| !url.is_empty());
            if digest.is_none() && checksums_url.is_none() {
                return None;
            }
            Some(Release {
                version,
                tag: release.tag_name.clone(),
                asset_name: asset.name.clone(),
                asset_url: asset.browser_download_url.clone(),
                asset_size: Some(asset.size),
                digest,
                checksums_url,
            })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

fn check_from_feed(
    client: &reqwest::blocking::Client,
    url: &str,
    current: &Version,
) -> Result<Option<Release>, String> {
    let mut response = client
        .get(url)
        .header("Accept", "application/atom+xml, application/xml;q=0.9")
        .send()
        .map_err(network_error)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("备用更新源返回错误（HTTP {}）", status.as_u16()));
    }
    let body = read_bounded(&mut response, MAX_FEED_RESPONSE)
        .map_err(|error| format!("读取备用更新源失败：{error}"))?;
    let text = std::str::from_utf8(&body).map_err(|_| "备用更新源不是 UTF-8 文本")?;
    select_update_from_feed(text, current)
}

fn select_update_from_feed(xml: &str, current: &Version) -> Result<Option<Release>, String> {
    let document =
        Document::parse(xml).map_err(|_| "备用更新源返回了无法识别的更新信息".to_owned())?;
    Ok(document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "entry")
        .filter_map(|entry| {
            let href = entry
                .children()
                .find(|node| {
                    node.is_element()
                        && node.tag_name().name() == "link"
                        && node.attribute("rel") == Some("alternate")
                })?
                .attribute("href")?;
            let tag = href
                .strip_prefix("https://github.com/Orisn/fucha/releases/tag/")?
                .trim_end_matches('/');
            let version = parse_release_version(tag)?;
            if &version <= current {
                return None;
            }
            let asset_name = format!("Fucha-GPUI-Preview-{version}-windows-x64.zip");
            let base = format!("https://github.com/Orisn/fucha/releases/download/{tag}");
            Some(Release {
                version,
                tag: tag.to_owned(),
                asset_url: format!("{base}/{asset_name}"),
                asset_name,
                asset_size: None,
                digest: None,
                checksums_url: Some(format!("{base}/{CHECKSUMS_ASSET}")),
            })
        })
        .max_by(|a, b| a.version.cmp(&b.version)))
}

fn parse_release_version(tag: &str) -> Option<Version> {
    for prefix in ["gpui-preview-", "gpui-v", "fucha-v", "v"] {
        if let Some(rest) = tag.strip_prefix(prefix) {
            return Version::parse(rest.strip_prefix('v').unwrap_or(rest)).ok();
        }
    }
    None
}

fn normalize_digest(raw: &str) -> Option<String> {
    let value = raw.trim();
    let digest = value
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("sha256:"))
        .map(|_| &value[7..])
        .unwrap_or(value);
    is_sha256_hex(digest).then(|| digest.to_ascii_lowercase())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == asset_name && is_sha256_hex(hash) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn updates_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("fucha-gpui").join("updates"))
}

pub fn download_and_stage(release: &Release) -> Result<PathBuf, String> {
    if !is_supported() {
        return Err("自动更新目前仅支持 Windows x64 预览版".into());
    }
    let root = updates_root().ok_or("找不到本地应用数据目录")?;
    let client = http_client(Duration::from_secs(600))?;
    download_and_stage_with(&client, release, &root)
}

fn download_and_stage_with(
    client: &reqwest::blocking::Client,
    release: &Release,
    root: &Path,
) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|error| format!("无法创建更新目录：{error}"))?;
    reject_symlink(root)?;
    let version_dir = root.join(release.version.to_string());
    if fs::symlink_metadata(&version_dir).is_ok() {
        remove_path(&version_dir).map_err(|error| format!("无法清理旧更新缓存：{error}"))?;
    }
    fs::create_dir_all(&version_dir).map_err(|error| format!("无法创建更新缓存：{error}"))?;
    let result = stage_into(client, release, root, &version_dir);
    if result.is_err() {
        let _ = remove_path(&version_dir);
    }
    result
}

fn stage_into(
    client: &reqwest::blocking::Client,
    release: &Release,
    root: &Path,
    version_dir: &Path,
) -> Result<PathBuf, String> {
    let expected = expected_digest(client, release)?;
    let mut archive = tempfile::NamedTempFile::new_in(root)
        .map_err(|error| format!("无法创建更新缓存文件：{error}"))?;
    let (size, actual) = download_asset(client, release, archive.as_file_mut())?;
    if release.asset_size.is_some_and(|expected| size != expected) {
        return Err("更新包大小与发布信息不一致".into());
    }
    if actual != expected {
        return Err("更新包校验失败：SHA-256 不匹配".into());
    }
    extract_archive(archive.path(), version_dir)?;
    let package = package_root(version_dir).ok_or("更新包中缺少 fucha-gpui.exe")?;
    validate_windows_exe(&package.join("fucha-gpui.exe"))?;
    Ok(package)
}

fn expected_digest(
    client: &reqwest::blocking::Client,
    release: &Release,
) -> Result<String, String> {
    if let Some(digest) = &release.digest {
        if !is_sha256_hex(digest) {
            return Err("发布信息中的 SHA-256 摘要无效".into());
        }
        return Ok(digest.to_ascii_lowercase());
    }
    let url = release
        .checksums_url
        .as_deref()
        .ok_or("发布包缺少可用的 SHA-256 校验信息")?;
    let mut response = client.get(url).send().map_err(network_error)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("下载校验和失败（HTTP {}）", status.as_u16()));
    }
    let body = read_bounded(&mut response, MAX_CHECKSUMS_RESPONSE)
        .map_err(|error| format!("读取校验和失败：{error}"))?;
    let text = std::str::from_utf8(&body).map_err(|_| "校验和文件不是 UTF-8 文本")?;
    parse_sha256sums(text, &release.asset_name)
        .ok_or_else(|| "校验和文件中没有当前更新包的记录".to_owned())
}
fn download_asset(
    client: &reqwest::blocking::Client,
    release: &Release,
    file: &mut File,
) -> Result<(u64, String), String> {
    let mut response = client
        .get(&release.asset_url)
        .send()
        .map_err(network_error)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("下载更新失败（HTTP {}）", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_UPDATE_BYTES)
    {
        return Err("更新包超过安全大小限制".into());
    }
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| format!("下载更新失败：{error}"))?;
        if read == 0 {
            break;
        }
        total = total.checked_add(read as u64).ok_or("更新包大小溢出")?;
        if total > MAX_UPDATE_BYTES {
            return Err("更新包超过安全大小限制".into());
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| format!("写入更新缓存失败：{error}"))?;
    }
    file.flush()
        .map_err(|error| format!("写入更新缓存失败：{error}"))?;
    file.sync_all()
        .map_err(|error| format!("同步更新缓存失败：{error}"))?;
    Ok((total, hex(hasher.finalize())))
}

fn read_bounded(reader: &mut impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "响应内容过大"));
    }
    Ok(body)
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    let mut output = String::with_capacity(bytes.as_ref().len() * 2);
    for byte in bytes.as_ref() {
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn reject_symlink(path: &Path) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("无法检查更新目录：{error}"))?;
    if metadata.file_type().is_symlink() {
        return Err("更新目录不能是符号链接".into());
    }
    Ok(())
}

fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn extract_archive(archive_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|error| format!("无法打开更新包：{error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("更新包不是有效 ZIP：{error}"))?;
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("无法读取更新包：{error}"))?;
        if entry.is_symlink() {
            return Err("更新包包含符号链接，已拒绝".into());
        }
        let relative = entry.enclosed_name().ok_or("更新包包含不安全的路径")?;
        if !safe_relative(&relative) {
            return Err("更新包包含不安全的路径".into());
        }
        if entry.is_dir() {
            fs::create_dir_all(dest.join(&relative))
                .map_err(|error| format!("无法解压更新包：{error}"))?;
            continue;
        }
        let size = entry.size();
        if size > MAX_STAGED_FILE_BYTES
            || total
                .checked_add(size)
                .is_none_or(|sum| sum > MAX_STAGED_TOTAL_BYTES)
        {
            return Err("更新包解压后超过安全大小限制".into());
        }
        total += size;
        let out = dest.join(&relative);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("无法解压更新包：{error}"))?;
        }
        let mut output =
            File::create(&out).map_err(|error| format!("无法写入更新文件：{error}"))?;
        let written = io::copy(
            &mut entry.by_ref().take(size.saturating_add(1)),
            &mut output,
        )
        .map_err(|error| format!("无法解压更新包：{error}"))?;
        if written != size {
            return Err("更新包条目大小不一致".into());
        }
    }
    Ok(())
}

fn safe_relative(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

fn package_root(version_dir: &Path) -> Option<PathBuf> {
    if version_dir.join("fucha-gpui.exe").is_file() {
        return Some(version_dir.to_owned());
    }
    let entries = fs::read_dir(version_dir)
        .ok()?
        .flatten()
        .collect::<Vec<_>>();
    match entries.as_slice() {
        [only] if only.file_type().ok()?.is_dir() => {
            let directory = only.path();
            directory
                .join("fucha-gpui.exe")
                .is_file()
                .then_some(directory)
        }
        _ => None,
    }
}

fn validate_windows_exe(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|error| format!("无法读取更新程序：{error}"))?;
    let length = file
        .metadata()
        .map_err(|error| format!("无法读取更新程序：{error}"))?
        .len();
    if length < 128 {
        return Err("更新程序文件过小".into());
    }
    let mut dos = [0_u8; 64];
    read_at(&mut file, 0, &mut dos)?;
    if &dos[..2] != b"MZ" {
        return Err("更新程序不是有效的 Windows 可执行文件".into());
    }
    let pe = u32::from_le_bytes(dos[0x3c..0x40].try_into().expect("four-byte PE offset")) as u64;
    if pe.checked_add(24 + 70).is_none_or(|end| end > length) {
        return Err("更新程序 PE 头不完整".into());
    }
    if read_u32_at(&mut file, pe)? != 0x0000_4550 {
        return Err("更新程序缺少 PE 签名".into());
    }
    if read_u16_at(&mut file, pe + 4)? != 0x8664 {
        return Err("更新程序不是 Windows x64 版本".into());
    }
    if read_u16_at(&mut file, pe + 24)? != 0x20b {
        return Err("更新程序不是 64 位 PE".into());
    }
    if read_u16_at(&mut file, pe + 24 + 68)? != 2 {
        return Err("更新程序不是 Windows GUI 程序".into());
    }
    Ok(())
}

fn read_at(file: &mut File, offset: u64, buffer: &mut [u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("无法读取更新程序：{error}"))?;
    file.read_exact(buffer)
        .map_err(|error| format!("无法读取更新程序：{error}"))
}

fn read_u16_at(file: &mut File, offset: u64) -> Result<u16, String> {
    let mut bytes = [0_u8; 2];
    read_at(file, offset, &mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32_at(file: &mut File, offset: u64) -> Result<u32, String> {
    let mut bytes = [0_u8; 4];
    read_at(file, offset, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}
pub fn apply_staged_and_restart(
    staged: &Path,
    _release: &Release,
    args: &[String],
) -> Result<(), String> {
    if !is_supported() {
        return Err("自动安装更新目前仅支持 Windows x64 预览版".into());
    }
    if cfg!(debug_assertions) {
        return Err("开发构建不会替换程序文件；请使用打包后的预览版验证重启更新".into());
    }
    validate_windows_exe(&staged.join("fucha-gpui.exe"))?;
    let current =
        std::env::current_exe().map_err(|error| format!("找不到当前程序路径：{error}"))?;
    let install_dir = current.parent().ok_or("找不到当前程序所在目录")?;
    let changes = swap_package_files(staged, install_dir)?;
    let mut child = match Command::new(&current).args(args).spawn() {
        Ok(child) => child,
        Err(error) => {
            rollback_changes(&changes);
            return Err(format!("文件已恢复，但无法启动新版本：{error}"));
        }
    };
    std::thread::sleep(RESTART_PROBE);
    match child.try_wait() {
        Ok(Some(status)) => {
            rollback_changes(&changes);
            Err(format!("新版本启动后立即退出（{status}），已恢复旧版本"))
        }
        _ => Ok(()),
    }
}

fn swap_package_files(package: &Path, install_dir: &Path) -> Result<Vec<Swap>, String> {
    let mut files = Vec::new();
    collect_files(package, package, &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    if let Some(index) = files
        .iter()
        .position(|(_, relative)| relative == Path::new("fucha-gpui.exe"))
    {
        let exe = files.remove(index);
        files.push(exe);
    }
    if files.is_empty() {
        return Err("更新包中没有可安装的文件".into());
    }

    let mut changes = Vec::new();
    for (source, relative) in files {
        if !safe_relative(&relative) {
            rollback_changes(&changes);
            return Err("更新包包含不安全的安装路径".into());
        }
        let target = install_dir.join(&relative);
        let backup = backup_path(&target)?;
        let result = (|| -> Result<(), String> {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("无法创建安装目录：{error}"))?;
            }
            let existed = fs::symlink_metadata(&target).is_ok();
            if existed {
                if fs::symlink_metadata(&backup).is_ok() {
                    remove_path(&backup).map_err(|error| format!("无法清理旧备份文件：{error}"))?;
                }
                fs::rename(&target, &backup)
                    .map_err(|error| format!("无法备份旧程序文件：{error}"))?;
            }
            changes.push(Swap {
                target: target.clone(),
                backup: existed.then_some(backup),
                installed: false,
            });
            if fs::rename(&source, &target).is_err() {
                fs::copy(&source, &target)
                    .map_err(|error| format!("无法写入新程序文件：{error}"))?;
            }
            changes.last_mut().expect("just pushed swap").installed = true;
            Ok(())
        })();
        if let Err(error) = result {
            rollback_changes(&changes);
            return Err(error);
        }
    }
    Ok(changes)
}

fn collect_files(
    root: &Path,
    directory: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(directory).map_err(|error| format!("无法读取更新包目录：{error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法读取更新包目录：{error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("无法读取更新包文件：{error}"))?;
        if file_type.is_symlink() {
            return Err("更新包包含符号链接，已拒绝".into());
        }
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "更新包路径异常".to_owned())?
            .to_owned();
        if matches!(relative.components().next(), Some(Component::Normal(name)) if name == "data") {
            continue;
        }
        if file_type.is_dir() {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            out.push((path, relative));
        }
    }
    Ok(())
}

fn backup_path(target: &Path) -> Result<PathBuf, String> {
    let name = target.file_name().ok_or("无效的安装文件路径")?;
    let mut backup = name.to_os_string();
    backup.push(OLD_SUFFIX);
    Ok(target.with_file_name(backup))
}

fn rollback_changes(changes: &[Swap]) {
    for change in changes.iter().rev() {
        if change.installed {
            let _ = fs::remove_file(&change.target);
        }
        if let Some(backup) = &change.backup {
            let _ = fs::rename(backup, &change.target);
        }
    }
}

pub fn cleanup_after_update() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    if let Some(root) = updates_root() {
        let _ = remove_path(&root);
    }
    // Keep the previous executable until the newly spawned process has survived
    // long enough for the old process to detect an immediate startup failure.
    if old_files_pending(exe_dir.as_deref()) {
        std::thread::spawn(move || {
            std::thread::sleep(OLD_FILE_CLEANUP_DELAY);
            for _ in 0..20 {
                if let Some(directory) = exe_dir.as_deref() {
                    let _ = remove_old_files(directory);
                }
                if !old_files_pending(exe_dir.as_deref()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

#[cfg(test)]
fn cleanup_once(exe_dir: Option<&Path>, updates: Option<&Path>) {
    if let Some(directory) = exe_dir {
        let _ = remove_old_files(directory);
    }
    if let Some(root) = updates {
        let _ = remove_path(root);
    }
}

fn old_files_pending(exe_dir: Option<&Path>) -> bool {
    exe_dir.is_some_and(|directory| {
        fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().ends_with(OLD_SUFFIX))
    })
}

fn remove_old_files(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(OLD_SUFFIX) {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            let result = if metadata.is_dir() && !metadata.file_type().is_symlink() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            result?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, net::TcpListener, thread};
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    fn fake_pe() -> Vec<u8> {
        let mut bytes = vec![0_u8; 512];
        bytes[..2].copy_from_slice(b"MZ");
        let pe = 128_u32;
        bytes[0x3c..0x40].copy_from_slice(&pe.to_le_bytes());
        let pe = pe as usize;
        bytes[pe..pe + 4].copy_from_slice(&0x0000_4550_u32.to_le_bytes());
        bytes[pe + 4..pe + 6].copy_from_slice(&0x8664_u16.to_le_bytes());
        bytes[pe + 24..pe + 26].copy_from_slice(&0x20b_u16.to_le_bytes());
        bytes[pe + 24 + 68..pe + 24 + 70].copy_from_slice(&2_u16.to_le_bytes());
        bytes
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn release_for(zip: &[u8], digest: bool, checksums: Option<String>) -> Release {
        let hash = hex(Sha256::digest(zip));
        Release {
            version: Version::new(9, 9, 9),
            tag: "gpui-preview-9.9.9".into(),
            asset_name: "Fucha-GPUI-Preview-9.9.9-windows-x64.zip".into(),
            asset_url: "http://127.0.0.1/update.zip".into(),
            asset_size: Some(zip.len() as u64),
            digest: digest.then_some(hash),
            checksums_url: checksums,
        }
    }

    fn serve_once(body: Vec<u8>, path: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            if request.contains(path) {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        format!("http://{address}")
    }

    #[test]
    fn selects_the_highest_valid_windows_release() {
        let json = serde_json::json!([
            {
                "tag_name": "gpui-preview-0.1.0",
                "draft": false,
                "assets": [{
                    "name": "Fucha-GPUI-Preview-0.1.0-windows-x64.zip",
                    "browser_download_url": "https://example.invalid/old.zip",
                    "size": 100,
                    "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }]
            },
            {
                "tag_name": "gpui-preview-0.2.0",
                "draft": false,
                "assets": [{
                    "name": "Fucha-GPUI-Preview-0.2.0-windows-x64.zip",
                    "browser_download_url": "https://example.invalid/new.zip",
                    "size": 200,
                    "digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }]
            },
            {
                "tag_name": "gpui-preview-0.3.0",
                "draft": true,
                "assets": [{
                    "name": "Fucha-GPUI-Preview-0.3.0-windows-x64.zip",
                    "browser_download_url": "https://example.invalid/draft.zip",
                    "size": 300,
                    "digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                }]
            }
        ]);
        let releases: Vec<GitHubRelease> = serde_json::from_value(json).unwrap();
        let selected = select_update(&releases, &Version::new(0, 1, 0)).unwrap();
        assert_eq!(selected.version, Version::new(0, 2, 0));
        assert_eq!(
            selected.asset_name,
            "Fucha-GPUI-Preview-0.2.0-windows-x64.zip"
        );
        assert!(select_update(&releases, &Version::new(0, 2, 0)).is_none());
    }

    #[test]
    fn atom_feed_fallback_selects_the_highest_preview() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <link rel="alternate" href="https://github.com/Orisn/fucha/releases/tag/gpui-preview-0.1.0"/>
          </entry>
          <entry>
            <link rel="alternate" href="https://github.com/Orisn/fucha/releases/tag/gpui-preview-0.2.0-beta.1"/>
          </entry>
          <entry>
            <link rel="alternate" href="https://github.com/Orisn/fucha/releases/tag/not-a-preview"/>
          </entry>
        </feed>"#;
        let release = select_update_from_feed(xml, &Version::new(0, 1, 0))
            .unwrap()
            .unwrap();
        assert_eq!(release.version, Version::parse("0.2.0-beta.1").unwrap());
        assert_eq!(
            release.asset_url,
            "https://github.com/Orisn/fucha/releases/download/gpui-preview-0.2.0-beta.1/Fucha-GPUI-Preview-0.2.0-beta.1-windows-x64.zip"
        );
        assert!(release.asset_size.is_none());
        assert!(release.digest.is_none());
        assert_eq!(
            release.checksums_url.as_deref(),
            Some(
                "https://github.com/Orisn/fucha/releases/download/gpui-preview-0.2.0-beta.1/SHA256SUMS.txt"
            )
        );
    }

    #[test]
    fn release_tags_are_strict_and_platform_specific() {
        assert_eq!(
            parse_release_version("gpui-preview-0.2.0"),
            Some(Version::new(0, 2, 0))
        );
        assert_eq!(
            parse_release_version("gpui-v0.3.0"),
            Some(Version::new(0, 3, 0))
        );
        assert_eq!(parse_release_version("v0.4.0"), Some(Version::new(0, 4, 0)));
        assert_eq!(parse_release_version("nightly-0.5.0"), None);
        let json = serde_json::json!([{
            "tag_name": "gpui-preview-5.0.0",
            "draft": false,
            "assets": [{
                "name": "Fucha-GPUI-Preview-5.0.0-linux-x64.zip",
                "browser_download_url": "https://example.invalid/linux.zip",
                "size": 100,
                "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            }]
        }]);
        let releases: Vec<GitHubRelease> = serde_json::from_value(json).unwrap();
        assert!(select_update(&releases, &Version::new(0, 1, 0)).is_none());

        let mismatch = serde_json::json!([{
            "tag_name": "gpui-preview-2.0.0",
            "draft": false,
            "assets": [{
                "name": "Fucha-GPUI-Preview-1.9.0-windows-x64.zip",
                "browser_download_url": "https://example.invalid/mismatch.zip",
                "size": 100,
                "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            }]
        }]);
        let releases: Vec<GitHubRelease> = serde_json::from_value(mismatch).unwrap();
        assert!(select_update(&releases, &Version::new(0, 1, 0)).is_none());
    }

    #[test]
    fn digest_prefix_is_case_insensitive_and_non_ascii_is_rejected() {
        let hash = "A".repeat(64);
        assert_eq!(
            normalize_digest(&format!("SHa256:{hash}")),
            Some(hash.to_ascii_lowercase())
        );
        assert_eq!(normalize_digest("ééééééé"), None);
        assert_eq!(normalize_digest("sha256:not-a-digest"), None);
    }

    #[test]
    fn checksum_files_are_matched_by_exact_asset_name() {
        let name = "Fucha-GPUI-Preview-0.2.0-windows-x64.zip";
        let hash = "A".repeat(64);
        let sums = format!(
            "# comment\r\n{}  other.zip\r\n{} *{name}\r\n",
            "0".repeat(64),
            hash
        );
        assert_eq!(
            parse_sha256sums(&sums, name),
            Some(hash.to_ascii_lowercase())
        );
        assert!(parse_sha256sums(&sums, "missing.zip").is_none());
    }

    #[test]
    fn validates_pe_headers_before_replacing_program() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.exe");
        fs::write(&good, fake_pe()).unwrap();
        validate_windows_exe(&good).unwrap();
        let bad = dir.path().join("bad.exe");
        fs::write(&bad, b"not a pe").unwrap();
        assert!(validate_windows_exe(&bad).is_err());
        let mut wrong_arch = fake_pe();
        let pe = 128;
        wrong_arch[pe + 4..pe + 6].copy_from_slice(&0xaa64_u16.to_le_bytes());
        fs::write(&bad, wrong_arch).unwrap();
        assert!(validate_windows_exe(&bad).is_err());
    }

    #[test]
    fn rejects_path_traversal_and_extracts_expected_package() {
        let dir = tempfile::tempdir().unwrap();
        let zip = zip_bytes(&[
            ("fucha-gpui.exe", &fake_pe()),
            ("LICENSE.txt", b"license"),
            ("ThirdParty/DEPENDENCIES.txt", b"deps"),
        ]);
        let archive = dir.path().join("update.zip");
        fs::write(&archive, zip).unwrap();
        let dest = dir.path().join("out");
        extract_archive(&archive, &dest).unwrap();
        let package = package_root(&dest).unwrap();
        validate_windows_exe(&package.join("fucha-gpui.exe")).unwrap();
        assert_eq!(fs::read(package.join("LICENSE.txt")).unwrap(), b"license");

        let evil = zip_bytes(&[("../escape.txt", b"evil")]);
        let evil_archive = dir.path().join("evil.zip");
        fs::write(&evil_archive, evil).unwrap();
        let evil_dest = dir.path().join("evil-out");
        fs::create_dir_all(&evil_dest).unwrap();
        assert!(extract_archive(&evil_archive, &evil_dest).is_err());
        assert!(!dir.path().join("escape.txt").exists());
    }
    #[test]
    fn downloads_verifies_and_stages_update() {
        let zip = zip_bytes(&[("fucha-gpui.exe", &fake_pe()), ("LICENSE.txt", b"license")]);
        let base = serve_once(zip.clone(), "/update.zip");
        let mut release = release_for(&zip, true, None);
        release.asset_url = format!("{base}/update.zip");
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let package = download_and_stage_with(&client, &release, root.path()).unwrap();
        assert!(package.join("fucha-gpui.exe").is_file());

        let tampered_base = serve_once(zip.clone(), "/update.zip");
        let mut tampered = release_for(&zip, true, None);
        tampered.asset_url = format!("{tampered_base}/update.zip");
        tampered.digest = Some("0".repeat(64));
        let error = download_and_stage_with(&client, &tampered, root.path()).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!root.path().join("9.9.9").exists());
    }

    #[test]
    fn uses_checksum_file_when_api_digest_is_absent() {
        let zip = zip_bytes(&[("fucha-gpui.exe", &fake_pe())]);
        let hash = hex(Sha256::digest(&zip));
        let sums = format!("{hash}  Fucha-GPUI-Preview-9.9.9-windows-x64.zip\n");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let zip_for_server = zip.clone();
        thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut request = [0_u8; 2048];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let (path, body) = if request.contains("/SHA256SUMS.txt") {
                    ("/SHA256SUMS.txt", sums.as_bytes().to_vec())
                } else {
                    ("/update.zip", zip_for_server.clone())
                };
                assert!(request.contains(path));
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        let base = format!("http://{address}");
        let mut release = release_for(&zip, false, Some(format!("{base}/SHA256SUMS.txt")));
        release.asset_url = format!("{base}/update.zip");
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let package = download_and_stage_with(&client, &release, root.path()).unwrap();
        assert!(package.join("fucha-gpui.exe").is_file());
    }

    #[test]
    #[ignore = "requires GitHub network access"]
    fn live_github_release_can_be_downloaded_and_validated() {
        if !is_supported() {
            return;
        }
        let release = check_for(&Version::new(0, 0, 1))
            .unwrap()
            .expect("expected a published Windows preview");
        let client = http_client(Duration::from_secs(120)).unwrap();
        let root = tempfile::tempdir().unwrap();
        let package = download_and_stage_with(&client, &release, root.path()).unwrap();
        assert!(package.join("fucha-gpui.exe").is_file());
    }

    #[test]
    fn replaces_package_files_and_can_roll_back() {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("install");
        let package = dir.path().join("package");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&package).unwrap();
        fs::write(install.join("fucha-gpui.exe"), b"old-exe").unwrap();
        fs::write(install.join("LICENSE.txt"), b"old-license").unwrap();
        fs::write(package.join("fucha-gpui.exe"), b"new-exe").unwrap();
        fs::write(package.join("LICENSE.txt"), b"new-license").unwrap();
        let changes = swap_package_files(&package, &install).unwrap();
        assert_eq!(
            fs::read(install.join("fucha-gpui.exe")).unwrap(),
            b"new-exe"
        );
        assert_eq!(
            fs::read(install.join("LICENSE.txt")).unwrap(),
            b"new-license"
        );
        assert!(install.join("fucha-gpui.exe.fucha-old").exists());
        assert!(install.join("LICENSE.txt.fucha-old").exists());
        assert_eq!(changes.len(), 2);
        cleanup_once(Some(&install), None);
        assert!(!install.join("fucha-gpui.exe.fucha-old").exists());
        assert!(!install.join("LICENSE.txt.fucha-old").exists());

        fs::write(install.join("a.txt"), b"old-a").unwrap();
        fs::write(install.join("blocked"), b"old-file").unwrap();
        // Make `blocked/child.txt` impossible to create: `blocked` is a file.
        let package = dir.path().join("broken-package");
        fs::create_dir_all(package.join("blocked")).unwrap();
        fs::write(package.join("a.txt"), b"new-a").unwrap();
        fs::write(package.join("blocked/child.txt"), b"child").unwrap();
        fs::write(package.join("fucha-gpui.exe"), b"new-exe-2").unwrap();
        let old_exe = fs::read(install.join("fucha-gpui.exe")).unwrap();
        assert!(swap_package_files(&package, &install).is_err());
        assert_eq!(fs::read(install.join("a.txt")).unwrap(), b"old-a");
        assert_eq!(fs::read(install.join("blocked")).unwrap(), b"old-file");
        assert_eq!(fs::read(install.join("fucha-gpui.exe")).unwrap(), old_exe);
    }
}
