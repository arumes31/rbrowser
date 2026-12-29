//! GitHub Releases auto-updater (modeled on noxa's updater flow): checks the
//! latest release, validates URLs and redirects, verifies SHA-256 against
//! `checksums.txt` and PE64 headers, atomically replaces the running executable,
//! and cleans up stale `.old` / `.new` files on the next startup.

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

pub const CURRENT_VERSION: &str = env!("RBROWSER_VERSION");
pub const UPDATE_REPO: &str = env!("RBROWSER_UPDATE_REPO");
pub const ASSET_NAME: &str = "rbrowser-windows-x64.exe";
pub const CHECKSUMS_NAME: &str = "checksums.txt";
pub const DEFAULT_API_BASE: &str = "https://api.github.com";

const METADATA_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(8);
const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 3600);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const MAX_REDIRECTS: usize = 10;
const MAX_METADATA_BYTES: u64 = 1 << 20;
const MAX_CHECKSUMS_BYTES: u64 = 64 << 10;
const MAX_ASSET_BYTES: u64 = 512 << 20;
const STAGED_PREFIX: &str = ".rbrowser-update-";
const STAGED_SUFFIX: &str = ".new";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub html_url: String,
    pub asset_url: String,
    pub checksums_url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate,
    Available(ReleaseInfo),
}

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        version: String,
        downloaded: u64,
        total: u64,
        bytes_per_sec: f64,
    },
    Verifying {
        version: String,
    },
    ReadyToRestart {
        version: String,
    },
    Error(String),
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: bool,
}

fn parse_semver(raw: &str) -> Option<Semver> {
    let s = raw.trim().strip_prefix('v').or_else(|| raw.trim().strip_prefix('V')).unwrap_or(raw.trim());
    let s = s.split('+').next()?;
    let (core, prerelease) = match s.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, true),
        Some(_) => return None,
        None => (s, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Semver { major, minor, patch, prerelease })
}

pub fn is_newer(remote_tag: &str, current: &str) -> bool {
    let (Some(remote), Some(cur)) = (parse_semver(remote_tag), parse_semver(current)) else {
        return false;
    };
    match (remote.major, remote.minor, remote.patch).cmp(&(cur.major, cur.minor, cur.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => cur.prerelease && !remote.prerelease,
    }
}

fn normalized_host(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('.').to_ascii_lowercase();
    let unbracketed = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(&trimmed);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return ip.to_string();
    }
    trimmed
}

fn is_permitted_github_host(host: &str) -> bool {
    host == "github.com"
        || host.ends_with(".github.com")
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

fn is_configured_loopback_origin(target: &Url, api_base: &str) -> bool {
    let Ok(base) = Url::parse(api_base) else { return false };
    if !matches!(base.scheme(), "http" | "https")
        || !base.username().is_empty()
        || base.password().is_some()
        || base.scheme() != target.scheme()
    {
        return false;
    }
    let Some(base_host_raw) = base.host_str() else { return false };
    let Some(target_host_raw) = target.host_str() else { return false };
    let base_host = normalized_host(base_host_raw);
    let target_host = normalized_host(target_host_raw);
    let is_loopback = base_host == "localhost" || base_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    is_loopback && base_host == target_host && base.port_or_known_default() == target.port_or_known_default()
}

pub fn validate_update_url(raw: &str, api_base: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|e| format!("invalid update URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none_or(str::is_empty)
    {
        return Err("invalid update URL".into());
    }
    let host = normalized_host(url.host_str().unwrap_or_default());
    if is_permitted_github_host(&host) {
        if url.scheme() == "https" {
            return Ok(url);
        }
        return Err("update URL must use HTTPS".into());
    }
    if is_configured_loopback_origin(&url, api_base) {
        return Ok(url);
    }
    Err(format!("update URL host {host:?} is not permitted"))
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part.len() <= 100
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn parse_checksum(checksums_text: &str, expected_tag: &str, asset_name: &str) -> Result<String, String> {
    let mut lines = checksums_text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().ok_or_else(|| "empty checksums.txt".to_string())?;
    if let Some(version) = first.strip_prefix("# rbrowser-version:") {
        if version.trim() != expected_tag {
            return Err(format!(
                "checksums version mismatch: got {}, want {expected_tag}",
                version.trim()
            ));
        }
    }
    for line in std::iter::once(first).chain(lines) {
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(hex), Some(name), None) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if name == asset_name && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(hex.to_ascii_lowercase());
        }
    }
    Err(format!("no valid SHA-256 checksum found for {asset_name}"))
}

pub fn validate_windows_amd64_pe(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("open update binary: {e}"))?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos).map_err(|_| "file too short for PE header".to_string())?;
    if &dos[0..2] != b"MZ" {
        return Err("missing MZ signature".into());
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]);
    file.seek(SeekFrom::Start(u64::from(e_lfanew)))
        .map_err(|_| "invalid PE header offset".to_string())?;
    let mut pe = [0u8; 6];
    file.read_exact(&mut pe).map_err(|_| "truncated PE header".to_string())?;
    if &pe[0..4] != b"PE\0\0" {
        return Err("missing PE signature".into());
    }
    let machine = u16::from_le_bytes([pe[4], pe[5]]);
    if machine != 0x8664 {
        return Err(format!("unexpected PE machine 0x{machine:04x} (expected 0x8664)"));
    }
    Ok(())
}

fn build_client(api_base: &str, timeout: Duration) -> Result<reqwest::Client, String> {
    let base = api_base.to_string();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many update redirects");
        }
        match validate_update_url(attempt.url().as_str(), &base) {
            Ok(_) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(policy)
        .build()
        .map_err(|e| format!("build update client: {e}"))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("create async runtime: {e}"))
}

pub fn check_latest(api_base: &str, repo: &str, current_version: &str) -> Result<UpdateCheck, String> {
    let (owner, name) = repo.split_once('/').ok_or_else(|| "invalid update repository".to_string())?;
    if !valid_repo_part(owner) || !valid_repo_part(name) {
        return Err("invalid update repository".into());
    }
    let mut url = validate_update_url(api_base, api_base)?;
    {
        let mut path = url.path().trim_end_matches('/').to_string();
        path.push_str(&format!("/repos/{owner}/{name}/releases/latest"));
        url.set_path(&path);
    }
    url.set_query(None);
    url.set_fragment(None);

    let rt = runtime()?;
    let rel: GithubRelease = rt.block_on(async {
        let client = build_client(api_base, METADATA_TIMEOUT)?;
        let resp = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", format!("rbrowser/{current_version}"))
            .send()
            .await
            .map_err(|e| format!("checking for updates: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("update check failed: HTTP {}", resp.status()));
        }
        let mut resp = resp;
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| format!("reading release info: {e}"))? {
            if body.len() as u64 + chunk.len() as u64 > MAX_METADATA_BYTES {
                return Err("release metadata exceeds limit".into());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|e| format!("parsing release info: {e}"))
    })?;

    if !is_newer(&rel.tag_name, current_version) {
        return Ok(UpdateCheck::UpToDate);
    }
    let asset = rel
        .assets
        .iter()
        .find(|a| a.name == ASSET_NAME)
        .ok_or_else(|| format!("release {} has no {ASSET_NAME} asset", rel.tag_name))?;
    let checksums = rel
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_NAME)
        .ok_or_else(|| format!("release {} has no {CHECKSUMS_NAME} asset", rel.tag_name))?;
    if asset.size == 0 || asset.size > MAX_ASSET_BYTES {
        return Err(format!("release {} has invalid asset size {}", rel.tag_name, asset.size));
    }
    validate_update_url(&asset.browser_download_url, api_base)?;
    validate_update_url(&checksums.browser_download_url, api_base)?;

    let version = rel.tag_name.trim_start_matches('v').to_string();
    Ok(UpdateCheck::Available(ReleaseInfo {
        tag: rel.tag_name,
        version,
        html_url: rel.html_url,
        asset_url: asset.browser_download_url.clone(),
        checksums_url: checksums.browser_download_url.clone(),
        size: asset.size,
    }))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn backup_path(target_exe: &Path) -> PathBuf {
    let mut name: OsString = target_exe.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

fn staged_path(target_exe: &Path) -> Result<PathBuf, String> {
    let dir = target_exe.parent().ok_or_else(|| "executable has no parent directory".to_string())?;
    Ok(dir.join(format!("{STAGED_PREFIX}{}{STAGED_SUFFIX}", std::process::id())))
}

fn commit_binary(staged: &Path, target_exe: &Path) -> Result<(), String> {
    let backup = backup_path(target_exe);
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    let mut last_err = None;
    for attempt in 0..20 {
        match fs::rename(target_exe, &backup) {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(err) => {
                let sharing_violation = cfg!(windows) && err.raw_os_error() == Some(32);
                last_err = Some(err);
                if !sharing_violation || attempt == 19 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    if let Some(err) = last_err {
        return Err(format!("backup current executable failed: {err}"));
    }
    if let Err(err) = fs::rename(staged, target_exe) {
        let _ = fs::rename(&backup, target_exe);
        return Err(format!("replace executable failed: {err}"));
    }
    Ok(())
}

pub fn download_and_apply_to(
    info: &ReleaseInfo,
    api_base: &str,
    target_exe: &Path,
    mut on_progress: impl FnMut(u64, u64, f64),
) -> Result<(), String> {
    validate_update_url(&info.checksums_url, api_base)?;
    validate_update_url(&info.asset_url, api_base)?;
    let staged = staged_path(target_exe)?;
    let _ = fs::remove_file(&staged);

    let result = (|| -> Result<(), String> {
        let rt = runtime()?;
        let checksums_text = rt.block_on(async {
            let client = build_client(api_base, METADATA_TIMEOUT)?;
            let mut resp = client
                .get(&info.checksums_url)
                .header("User-Agent", format!("rbrowser/{CURRENT_VERSION}"))
                .send()
                .await
                .map_err(|e| format!("download checksums: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("checksums download failed: HTTP {}", resp.status()));
            }
            let mut body = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read checksums: {e}"))? {
                if body.len() as u64 + chunk.len() as u64 > MAX_CHECKSUMS_BYTES {
                    return Err("checksums file exceeds limit".into());
                }
                body.extend_from_slice(&chunk);
            }
            String::from_utf8(body).map_err(|_| "checksums.txt is not valid UTF-8".to_string())
        })?;
        let expected_sha = parse_checksum(&checksums_text, &info.tag, ASSET_NAME)?;

        let actual_sha = rt.block_on(async {
            let client = build_client(api_base, DOWNLOAD_TIMEOUT)?;
            let mut resp = client
                .get(&info.asset_url)
                .header("User-Agent", format!("rbrowser/{CURRENT_VERSION}"))
                .send()
                .await
                .map_err(|e| format!("download update: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("update download failed: HTTP {}", resp.status()));
            }
            if resp.content_length().is_some_and(|len| len > MAX_ASSET_BYTES) {
                return Err("update asset exceeds size limit".into());
            }
            let total = resp.content_length().unwrap_or(info.size);
            let mut file = File::create(&staged).map_err(|e| format!("create staged update: {e}"))?;
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;
            let mut last_report = Instant::now();
            let mut last_bytes: u64 = 0;
            while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read update stream: {e}"))? {
                if written.saturating_add(chunk.len() as u64) > MAX_ASSET_BYTES {
                    return Err("update asset exceeds size limit".into());
                }
                file.write_all(&chunk).map_err(|e| format!("write staged update: {e}"))?;
                hasher.update(&chunk);
                written += chunk.len() as u64;
                let elapsed = last_report.elapsed();
                if elapsed >= PROGRESS_INTERVAL {
                    let rate = (written - last_bytes) as f64 / elapsed.as_secs_f64().max(0.001);
                    on_progress(written, total, rate);
                    last_report = Instant::now();
                    last_bytes = written;
                }
            }
            let elapsed = last_report.elapsed();
            let rate = if elapsed.as_secs_f64() > 0.0 && written >= last_bytes {
                (written - last_bytes) as f64 / elapsed.as_secs_f64()
            } else {
                0.0
            };
            on_progress(written, total.max(written), rate);
            file.flush().map_err(|e| format!("flush staged update: {e}"))?;
            file.sync_all().map_err(|e| format!("sync staged update: {e}"))?;
            Ok::<String, String>(hex_lower(&hasher.finalize()))
        })?;

        if actual_sha != expected_sha {
            return Err(format!("SHA-256 mismatch: got {actual_sha}, want {expected_sha}"));
        }
        validate_windows_amd64_pe(&staged)?;
        commit_binary(&staged, target_exe)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_old_binary_at(&exe);
    }
}

pub fn cleanup_old_binary_at(exe_path: &Path) {
    let _ = fs::remove_file(backup_path(exe_path));
    let Some(dir) = exe_path.parent() else { return };
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s.starts_with(STAGED_PREFIX) && s.ends_with(STAGED_SUFFIX) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn relaunch_updated() -> Result<(), String> {
    obscura_cdp::save_shared_profile();
    let exe = std::env::current_exe().map_err(|e| format!("locate executable: {e}"))?;
    let mut cmd = Command::new(&exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(DETACHED_PROCESS);
    }
    cmd.spawn().map_err(|e| format!("relaunch executable: {e}"))?;
    Ok(())
}

pub struct UpdateManager {
    state: Arc<Mutex<UpdateState>>,
    last_info: Arc<Mutex<Option<ReleaseInfo>>>,
    started: AtomicBool,
}

impl Default for UpdateManager {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateState::Idle)),
            last_info: Arc::new(Mutex::new(None)),
            started: AtomicBool::new(false),
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().map(|s| s.clone()).unwrap_or(UpdateState::Idle)
    }

    pub fn last_info(&self) -> Option<ReleaseInfo> {
        self.last_info.lock().ok().and_then(|g| g.clone())
    }

    pub fn start_background_checks(&self, ctx: egui::Context) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = self.state.clone();
        let last_info = self.last_info.clone();
        std::thread::spawn(move || {
            std::thread::sleep(INITIAL_CHECK_DELAY);
            loop {
                let busy = matches!(
                    state.lock().ok().as_deref(),
                    Some(
                        UpdateState::Downloading { .. }
                            | UpdateState::Verifying { .. }
                            | UpdateState::ReadyToRestart { .. }
                    )
                );
                if !busy {
                    if let Ok(UpdateCheck::Available(info)) = check_latest(DEFAULT_API_BASE, UPDATE_REPO, CURRENT_VERSION) {
                        if let Ok(mut g) = last_info.lock() {
                            *g = Some(info.clone());
                        }
                        if let Ok(mut s) = state.lock() {
                            *s = UpdateState::Available(info);
                        }
                        ctx.request_repaint();
                    }
                }
                std::thread::sleep(CHECK_INTERVAL);
            }
        });
    }

    pub fn check_now(&self, ctx: egui::Context) {
        if let Ok(mut s) = self.state.lock() {
            if matches!(*s, UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Verifying { .. }) {
                return;
            }
            *s = UpdateState::Checking;
        }
        ctx.request_repaint();
        let state = self.state.clone();
        let last_info = self.last_info.clone();
        std::thread::spawn(move || {
            let next = match check_latest(DEFAULT_API_BASE, UPDATE_REPO, CURRENT_VERSION) {
                Ok(UpdateCheck::UpToDate) => UpdateState::UpToDate,
                Ok(UpdateCheck::Available(info)) => {
                    if let Ok(mut g) = last_info.lock() {
                        *g = Some(info.clone());
                    }
                    UpdateState::Available(info)
                }
                Err(err) => UpdateState::Error(err),
            };
            if let Ok(mut s) = state.lock() {
                *s = next;
            }
            ctx.request_repaint();
        });
    }

    pub fn install_update(&self, ctx: egui::Context, info: ReleaseInfo) {
        if let Ok(mut s) = self.state.lock() {
            if matches!(*s, UpdateState::Downloading { .. } | UpdateState::Verifying { .. }) {
                return;
            }
            *s = UpdateState::Downloading {
                version: info.version.clone(),
                downloaded: 0,
                total: info.size,
                bytes_per_sec: 0.0,
            };
        }
        if let Ok(mut g) = self.last_info.lock() {
            *g = Some(info.clone());
        }
        ctx.request_repaint();
        let state = self.state.clone();
        std::thread::spawn(move || {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(err) => {
                    if let Ok(mut s) = state.lock() {
                        *s = UpdateState::Error(format!("locate executable: {err}"));
                    }
                    ctx.request_repaint();
                    return;
                }
            };
            let version = info.version.clone();
            let res = download_and_apply_to(&info, DEFAULT_API_BASE, &exe, |downloaded, total, bytes_per_sec| {
                if let Ok(mut s) = state.lock() {
                    *s = if total > 0 && downloaded >= total {
                        UpdateState::Verifying { version: version.clone() }
                    } else {
                        UpdateState::Downloading {
                            version: version.clone(),
                            downloaded,
                            total,
                            bytes_per_sec,
                        }
                    };
                }
                ctx.request_repaint();
            });
            let next = match res {
                Ok(()) => UpdateState::ReadyToRestart { version },
                Err(err) => UpdateState::Error(err),
            };
            if let Ok(mut s) = state.lock() {
                *s = next;
            }
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;

    fn fake_pe64(marker: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x80 + marker.len()];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        buf[0x40..0x44].copy_from_slice(b"PE\0\0");
        buf[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        buf[0x80..].copy_from_slice(marker);
        buf
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hex_lower(&hasher.finalize())
    }

    #[test]
    fn semver_comparison_handles_tags_and_prereleases() {
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("v0.2.0", "v0.1.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("v0.1.0", "0.1.0-alpha.1"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0-rc.1", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        assert!(!is_newer("invalid", "0.1.0"));
    }

    #[test]
    fn url_validation_enforces_github_https_and_exact_loopback_origin() {
        assert!(validate_update_url("https://api.github.com/repos/arumes31/rbrowser/releases/latest", DEFAULT_API_BASE).is_ok());
        assert!(validate_update_url("https://objects.githubusercontent.com/abc", DEFAULT_API_BASE).is_ok());
        assert!(validate_update_url("http://github.com/arumes31/rbrowser", DEFAULT_API_BASE).is_err());
        assert!(validate_update_url("https://evil.example.com/rbrowser.exe", DEFAULT_API_BASE).is_err());
        assert!(validate_update_url("https://user:pass@github.com/x", DEFAULT_API_BASE).is_err());
        assert!(validate_update_url("http://127.0.0.1:9999/file", DEFAULT_API_BASE).is_err());
        assert!(validate_update_url("http://127.0.0.1:9999/file", "http://127.0.0.1:9999").is_ok());
        assert!(validate_update_url("http://127.0.0.1:10000/file", "http://127.0.0.1:9999").is_err());
    }

    #[test]
    fn checksum_parser_checks_version_header_and_asset() {
        let h = "a".repeat(64);
        let text = format!("# rbrowser-version: v0.1.2\n{h}  {ASSET_NAME}\n");
        assert_eq!(parse_checksum(&text, "v0.1.2", ASSET_NAME).unwrap(), h);
        assert!(parse_checksum(&text, "v0.1.3", ASSET_NAME).is_err());
        assert!(parse_checksum(&text, "v0.1.2", "other.exe").is_err());
        assert!(parse_checksum("not-hex  rbrowser-windows-x64.exe\n", "v0.1.2", ASSET_NAME).is_err());
    }

    #[test]
    fn pe64_validator_accepts_amd64_and_rejects_invalid_headers() {
        let dir = std::env::temp_dir().join(format!("rbrowser-pe-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.exe");
        let bad_arch = dir.join("x86.exe");
        let bad_sig = dir.join("bad.exe");
        fs::write(&good, fake_pe64(b"ok")).unwrap();
        let mut x86 = fake_pe64(b"x86");
        x86[0x44..0x46].copy_from_slice(&0x014cu16.to_le_bytes());
        fs::write(&bad_arch, x86).unwrap();
        fs::write(&bad_sig, b"not a pe file at all").unwrap();
        assert!(validate_windows_amd64_pe(&good).is_ok());
        assert!(validate_windows_amd64_pe(&bad_arch).is_err());
        assert!(validate_windows_amd64_pe(&bad_sig).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_end_to_end_check_download_verify_replace_and_reject_corrupt() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let new_bytes = fake_pe64(b"new-version");
        let good_sha = sha256_hex(&new_bytes);
        let sums = format!("# rbrowser-version: v0.2.0\n{good_sha}  {ASSET_NAME}\n");
        let release_json = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": format!("{base}/releases/v0.2.0"),
            "assets": [
                { "name": ASSET_NAME, "browser_download_url": format!("{base}/dl/{ASSET_NAME}"), "size": new_bytes.len() },
                { "name": CHECKSUMS_NAME, "browser_download_url": format!("{base}/dl/{CHECKSUMS_NAME}"), "size": sums.len() }
            ]
        })
        .to_string();

        let bad_bytes = fake_pe64(b"corrupted!!");
        let server_exe = new_bytes.clone();
        let server_sums = sums.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let path = line.split_whitespace().nth(1).unwrap_or("/");
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                        break;
                    }
                }
                let (ct, body): (&str, &[u8]) = match path {
                    "/repos/arumes31/rbrowser/releases/latest" => ("application/json", release_json.as_bytes()),
                    "/dl/checksums.txt" => ("text/plain", server_sums.as_bytes()),
                    "/dl/rbrowser-windows-x64.exe" => ("application/octet-stream", &server_exe),
                    "/dl/corrupt.exe" => ("application/octet-stream", &bad_bytes),
                    _ => ("text/plain", b"not found"),
                };
                let status = if ct == "text/plain" && body == b"not found" { "404 Not Found" } else { "200 OK" };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let UpdateCheck::Available(info) = check_latest(&base, "arumes31/rbrowser", "0.1.0").unwrap() else {
            panic!("expected update available");
        };
        let dir = std::env::temp_dir().join(format!("rbrowser-upd-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("rbrowser.exe");
        let old_bytes = fake_pe64(b"old-version");
        fs::write(&target, &old_bytes).unwrap();

        let mut bad_info = info.clone();
        bad_info.asset_url = format!("{base}/dl/corrupt.exe");
        assert!(download_and_apply_to(&bad_info, &base, &target, |_, _, _| {}).is_err());
        assert_eq!(fs::read(&target).unwrap(), old_bytes, "corrupt download must not replace binary");

        let mut saw_progress = false;
        download_and_apply_to(&info, &base, &target, |done, total, _| {
            if done == total && total > 0 {
                saw_progress = true;
            }
        })
        .unwrap();
        assert!(saw_progress);
        assert_eq!(fs::read(&target).unwrap(), new_bytes);
        assert!(backup_path(&target).exists());
        cleanup_old_binary_at(&target);
        assert!(!backup_path(&target).exists());

        let _ = fs::remove_dir_all(&dir);
        let _ = server.join();
    }
}
