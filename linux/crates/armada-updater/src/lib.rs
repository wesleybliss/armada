//! Linux self-updater for Armada.
//!
//! Periodically checks GitHub Releases for newer versions, verifies package
//! downloads against the release's `SHA256SUMS`, installs matching system
//! packages (`rpm`, `deb`, `pkg.tar.zst`) via `pkexec` or swaps `AppImage`
//! files atomically, and relaunches the desktop binary cleanly.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Once;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub const REPO: &str = "wesleybliss/armada";
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
pub const MAX_RELEASE_JSON_BYTES: usize = 4 << 20;
pub const MAX_CHECKSUMS_BYTES: usize = 1 << 20;
pub const MAX_PACKAGE_BYTES: u64 = 512 << 20;
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const NO_UPDATE_ENV: &str = "ARMADA_NO_UPDATE";

const GITHUB_DOWNLOAD_PREFIX: &str = "https://github.com/";

pub type HttpClient = reqwest::Client;

static INIT_CRYPTO_PROVIDER: Once = Once::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    Rpm,
    Deb,
    Arch,
    AppImage,
}

impl InstallKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rpm => "RPM package",
            Self::Deb => "Debian package",
            Self::Arch => "Arch Linux package",
            Self::AppImage => "AppImage",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub kind: InstallKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPackage {
    pub version: String,
    pub package: ReleaseAsset,
    pub sums_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Available,
    Downloading,
    Installing,
    Failed,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateState {
    pub phase: UpdatePhase,
    pub version: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckResult {
    Found,
    Current,
    Failed,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Download(String),
    NoPackage,
    NoChecksums,
    Checksum,
    Write(String),
    NoPkexec,
    Cancelled,
    InstallFailed(String),
}

impl UpdateError {
    pub fn user_message(&self) -> &'static str {
        match self {
            Self::Download(_) => "Could not download the update",
            Self::NoPackage => "No package for this install",
            Self::NoChecksums => "Release is missing checksums",
            Self::Checksum => "The download did not match its checksum",
            Self::Write(_) => "Could not save the update here",
            Self::NoPkexec => "pkexec is needed to install the update",
            Self::Cancelled => "Install cancelled",
            Self::InstallFailed(_) => "The package manager failed",
        }
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Download(detail) => write!(f, "{}: {detail}", self.user_message()),
            Self::Write(detail) => write!(f, "{}: {detail}", self.user_message()),
            Self::InstallFailed(detail) => write!(f, "{}: {detail}", self.user_message()),
            _ => write!(f, "{}", self.user_message()),
        }
    }
}

impl std::error::Error for UpdateError {}

pub fn is_disabled_env_value(val: Option<&str>) -> bool {
    match val {
        Some(v) => {
            let trimmed = v.trim();
            !trimmed.is_empty() && trimmed != "0"
        }
        None => false,
    }
}

pub fn updates_disabled_by_env() -> bool {
    is_disabled_env_value(std::env::var(NO_UPDATE_ENV).ok().as_deref())
}

/// A binary replaced while running reads back from `/proc/self/exe` with ` (deleted)`.
pub fn strip_deleted(path: &str) -> &str {
    path.strip_suffix(" (deleted)").unwrap_or(path)
}

/// Parses `vX.Y.Z` or `X.Y.Z` into `(major, minor, patch)`, rejecting pre-release/build suffixes.
pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim();
    let raw = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut parts = raw.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if [major, minor, patch]
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((
        major.parse().ok()?,
        minor.parse().ok()?,
        patch.parse().ok()?,
    ))
}

/// Returns true if `tag` (`v1.2.3` or `1.2.3`) is strictly newer than `current`.
pub fn is_newer(tag: &str, current: &str) -> bool {
    match (parse_semver(tag), parse_semver(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

pub fn find_asset<'a>(assets: &'a [ReleaseAsset], name: &str) -> Option<&'a ReleaseAsset> {
    assets.iter().find(|a| a.name == name)
}

/// Selects the matching release asset for `kind` and `arch`, skipping suspicious names or URLs.
pub fn pick_asset<'a>(
    kind: InstallKind,
    arch: &str,
    assets: &'a [ReleaseAsset],
) -> Option<&'a ReleaseAsset> {
    let ext = match kind {
        InstallKind::Rpm => ".rpm",
        InstallKind::Deb => ".deb",
        InstallKind::Arch => ".pkg.tar.zst",
        InstallKind::AppImage => ".AppImage",
    };
    let token = match arch {
        "x86_64" => {
            if kind == InstallKind::Deb {
                "amd64"
            } else {
                "x86_64"
            }
        }
        "aarch64" => {
            if kind == InstallKind::Deb {
                "arm64"
            } else {
                "aarch64"
            }
        }
        _ => return None,
    };

    assets.iter().find(|a| {
        a.name.ends_with(ext)
            && a.name.contains(token)
            && !a.name.contains('/')
            && !a.name.contains('\\')
            && !a.name.starts_with('.')
            && a.browser_download_url.starts_with(GITHUB_DOWNLOAD_PREFIX)
    })
}

/// Extracts the 64-char SHA-256 hex digest for `name` from a `sha256sum` manifest.
pub fn checksum_for<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    for line in sums.lines() {
        let Some((hash, rest)) = line.split_once(' ') else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file = rest.trim_start_matches([' ', '*']);
        if file == name {
            return Some(hash);
        }
    }
    None
}

pub fn evaluate_release(
    release: &GitHubRelease,
    kind: InstallKind,
    arch: &str,
    current_version: &str,
) -> Result<Option<FoundPackage>, UpdateError> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    if !is_newer(&release.tag_name, current_version) {
        return Ok(None);
    }
    let package = pick_asset(kind, arch, &release.assets)
        .cloned()
        .ok_or(UpdateError::NoPackage)?;
    let sums = find_asset(&release.assets, "SHA256SUMS")
        .filter(|a| a.browser_download_url.starts_with(GITHUB_DOWNLOAD_PREFIX))
        .ok_or(UpdateError::NoChecksums)?;

    let version = release
        .tag_name
        .trim()
        .trim_start_matches('v')
        .to_string();
    Ok(Some(FoundPackage {
        version,
        package,
        sums_url: sums.browser_download_url.clone(),
    }))
}

pub fn update_check_toast(result: UpdateCheckResult, version: Option<&str>) -> String {
    match result {
        UpdateCheckResult::Found => version
            .filter(|v| !v.is_empty())
            .map(|v| format!("Armada v{v} is available"))
            .unwrap_or_else(|| "An update is available".to_string()),
        UpdateCheckResult::Current => "Armada is up to date".to_string(),
        UpdateCheckResult::Failed => "Could not check for updates".to_string(),
        UpdateCheckResult::Unsupported => {
            "This install of Armada does not update itself".to_string()
        }
    }
}

#[allow(deprecated)]
fn ensure_crypto_provider() {
    INIT_CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn build_http_client(current_version: &str) -> Result<reqwest::Client, UpdateError> {
    ensure_crypto_provider();
    reqwest::Client::builder()
        .https_only(true)
        .user_agent(format!("armada/{current_version}"))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| UpdateError::Download(e.to_string()))
}

async fn owns(cmd: &str, args: &[&str]) -> bool {
    let mut command = tokio::process::Command::new(cmd);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), command.status()).await {
        Ok(Ok(status)) => status.success(),
        _ => false,
    }
}

pub async fn detect_install() -> Option<Install> {
    #[cfg(not(target_os = "linux"))]
    {
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("FLATPAK_ID").is_some_and(|v| !v.is_empty()) {
            return None;
        }
        if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
            return Some(Install {
                kind: InstallKind::AppImage,
                path: PathBuf::from(appimage),
            });
        }
        let exe_link = tokio::fs::read_link("/proc/self/exe").await.ok()?;
        let exe_lossy = exe_link.to_string_lossy();
        let exe = strip_deleted(&exe_lossy).to_string();
        if owns("rpm", &["-qf", &exe]).await {
            return Some(Install {
                kind: InstallKind::Rpm,
                path: PathBuf::from(exe),
            });
        }
        if owns("dpkg", &["-S", &exe]).await {
            return Some(Install {
                kind: InstallKind::Deb,
                path: PathBuf::from(exe),
            });
        }
        if owns("pacman", &["-Qo", &exe]).await {
            return Some(Install {
                kind: InstallKind::Arch,
                path: PathBuf::from(exe),
            });
        }
        None
    }
}

async fn fetch_bounded_text(
    client: &reqwest::Client,
    url: &str,
    accept: &str,
    max_bytes: usize,
) -> Result<String, UpdateError> {
    let mut resp = client
        .get(url)
        .header(reqwest::header::ACCEPT, accept)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;

    if !resp.status().is_success() {
        return Err(UpdateError::Download(format!("HTTP {}", resp.status())));
    }

    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(UpdateError::Download("response exceeded size limit".into()));
        }
    }

    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(UpdateError::Download("response exceeded size limit".into()));
        }
        buf.extend_from_slice(&chunk);
    }

    String::from_utf8(buf).map_err(|e| UpdateError::Download(e.to_string()))
}

pub async fn check_latest_release(
    client: &reqwest::Client,
    kind: InstallKind,
    current_version: &str,
) -> Result<Option<FoundPackage>, UpdateError> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = fetch_bounded_text(
        client,
        &url,
        "application/vnd.github+json",
        MAX_RELEASE_JSON_BYTES,
    )
    .await?;
    let release: GitHubRelease =
        serde_json::from_str(&body).map_err(|e| UpdateError::Download(e.to_string()))?;
    evaluate_release(&release, kind, std::env::consts::ARCH, current_version)
}

async fn stream_to_file_and_sha256(
    mut resp: reqwest::Response,
    dest: &Path,
    max_bytes: u64,
) -> Result<String, UpdateError> {
    if !resp.status().is_success() {
        return Err(UpdateError::Download(format!("HTTP {}", resp.status())));
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes {
            return Err(UpdateError::Download("package exceeded size limit".into()));
        }
    }

    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| UpdateError::Write(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?
    {
        total = total.saturating_add(chunk.len() as u64);
        if total > max_bytes {
            return Err(UpdateError::Download("package exceeded size limit".into()));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| UpdateError::Write(e.to_string()))?;
    }

    file.flush()
        .await
        .map_err(|e| UpdateError::Write(e.to_string()))?;
    drop(file);

    Ok(hex::encode(hasher.finalize()))
}

#[cfg(unix)]
async fn set_unix_mode(path: &Path, mode: u32) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::Permissions::from_mode(mode);
    tokio::fs::set_permissions(path, perms)
        .await
        .map_err(|e| UpdateError::Write(e.to_string()))
}

#[cfg(not(unix))]
async fn set_unix_mode(_path: &Path, _mode: u32) -> Result<(), UpdateError> {
    Ok(())
}

async fn stage_appimage_replace(dest: &Path, staged: &Path) -> Result<(), UpdateError> {
    set_unix_mode(staged, 0o755).await?;
    tokio::fs::rename(staged, dest)
        .await
        .map_err(|e| UpdateError::Write(e.to_string()))
}

async fn run_package_manager(kind: InstallKind, file: &Path) -> Result<(), UpdateError> {
    let file_str = file
        .to_str()
        .ok_or_else(|| UpdateError::Write("non-UTF-8 package path".into()))?;
    let args: Vec<&str> = match kind {
        InstallKind::Rpm => vec!["dnf", "install", "-y", file_str],
        InstallKind::Deb => vec!["apt-get", "install", "-y", file_str],
        InstallKind::Arch => vec!["pacman", "-U", "--noconfirm", file_str],
        InstallKind::AppImage => unreachable!("AppImage does not use a package manager"),
    };

    // Never pipe stdio and never kill_on_drop: an active system package transaction
    // must complete cleanly even if the UI exits while pkexec is running.
    let mut child = tokio::process::Command::new("pkexec")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                UpdateError::NoPkexec
            } else {
                UpdateError::InstallFailed(e.to_string())
            }
        })?;

    let status = child
        .wait()
        .await
        .map_err(|e| UpdateError::InstallFailed(e.to_string()))?;

    match status.code() {
        Some(0) => Ok(()),
        Some(126 | 127) => Err(UpdateError::Cancelled),
        Some(code) => Err(UpdateError::InstallFailed(format!("exit code {code}"))),
        None => Err(UpdateError::InstallFailed("terminated by signal".into())),
    }
}

pub async fn download_and_install<F>(
    client: &reqwest::Client,
    how: &Install,
    found: &FoundPackage,
    on_installing: F,
) -> Result<(), UpdateError>
where
    F: FnOnce() + Send,
{
    let sums_text = fetch_bounded_text(
        client,
        &found.sums_url,
        "application/octet-stream",
        MAX_CHECKSUMS_BYTES,
    )
    .await?;
    let want_hash =
        checksum_for(&sums_text, &found.package.name).ok_or(UpdateError::Checksum)?;

    let resp = client
        .get(&found.package.browser_download_url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .timeout(Duration::from_secs(10 * 60))
        .send()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;

    if how.kind == InstallKind::AppImage {
        let mut staged_os = how.path.as_os_str().to_os_string();
        staged_os.push(".update");
        let staged = PathBuf::from(staged_os);

        let res = async {
            let have_hash = stream_to_file_and_sha256(resp, &staged, MAX_PACKAGE_BYTES).await?;
            if !have_hash.eq_ignore_ascii_case(want_hash) {
                return Err(UpdateError::Checksum);
            }
            on_installing();
            stage_appimage_replace(&how.path, &staged).await
        }
        .await;

        if res.is_err() {
            let _ = tokio::fs::remove_file(&staged).await;
        }
        return res;
    }

    let tmp_dir = tempfile::Builder::new()
        .prefix("armada-update-")
        .tempdir()
        .map_err(|e| UpdateError::Write(e.to_string()))?;
    // `_apt` on Debian/Ubuntu drops privileges and needs directory traverse + file read.
    set_unix_mode(tmp_dir.path(), 0o755).await?;

    let file_path = tmp_dir.path().join(&found.package.name);
    let have_hash = stream_to_file_and_sha256(resp, &file_path, MAX_PACKAGE_BYTES).await?;
    if !have_hash.eq_ignore_ascii_case(want_hash) {
        return Err(UpdateError::Checksum);
    }
    set_unix_mode(&file_path, 0o644).await?;

    on_installing();
    let res = run_package_manager(how.kind, &file_path).await;
    drop(tmp_dir);
    res
}

/// Replaces the current process with the freshly installed executable.
/// Should only be called after GTK/GIO has shut down and released its D-Bus name.
pub fn relaunch_exec(path: &Path, kind: InstallKind) -> std::io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = std::process::Command::new(path);
        if kind == InstallKind::AppImage {
            cmd.env_remove("APPDIR")
                .env_remove("ARGV0")
                .env_remove("OWD");
        }
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        let _ = (path, kind);
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "relaunch_exec is only supported on Unix",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn newer_versions_only() {
        assert!(is_newer("v0.3.2", "0.3.1"));
        assert!(is_newer("0.3.2", "0.3.1"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("v0.10.0", "0.9.0"));
        assert!(is_newer("  v0.4.0  ", "0.3.1"));
        assert!(!is_newer("v0.3.1", "0.3.1"));
        assert!(!is_newer("v0.3.0", "0.3.1"));
        assert!(!is_newer("nightly", "0.3.1"));
        assert!(!is_newer("v0.4.0-rc1", "0.3.1"));
        assert!(!is_newer("v0.4", "0.3.1"));
        assert!(!is_newer("vv0.4.0", "0.3.1"));
    }

    #[test]
    fn picks_matching_asset_for_install_and_arch() {
        let assets = vec![
            ReleaseAsset {
                name: "Armada-0.3.2-linux-x86_64.tar.gz".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/Armada-0.3.2-linux-x86_64.tar.gz".into(),
            },
            ReleaseAsset {
                name: "Armada-0.3.2-linux-x86_64.zip".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/Armada-0.3.2-linux-x86_64.zip".into(),
            },
            ReleaseAsset {
                name: "armada-0.3.2-1.x86_64.rpm".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada-0.3.2-1.x86_64.rpm".into(),
            },
            ReleaseAsset {
                name: "armada-0.3.2-1.aarch64.rpm".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada-0.3.2-1.aarch64.rpm".into(),
            },
            ReleaseAsset {
                name: "armada_0.3.2_amd64.deb".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada_0.3.2_amd64.deb".into(),
            },
            ReleaseAsset {
                name: "armada_0.3.2_arm64.deb".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada_0.3.2_arm64.deb".into(),
            },
            ReleaseAsset {
                name: "armada-0.3.2-1-x86_64.pkg.tar.zst".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada-0.3.2-1-x86_64.pkg.tar.zst".into(),
            },
            ReleaseAsset {
                name: "armada-0.3.2-1-aarch64.pkg.tar.zst".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/armada-0.3.2-1-aarch64.pkg.tar.zst".into(),
            },
            ReleaseAsset {
                name: "Armada-0.3.2-linux-aarch64.AppImage".into(),
                browser_download_url: "https://github.com/wesleybliss/armada/releases/download/v0.3.2/Armada-0.3.2-linux-aarch64.AppImage".into(),
            },
        ];

        assert_eq!(
            pick_asset(InstallKind::Rpm, "x86_64", &assets).unwrap().name,
            "armada-0.3.2-1.x86_64.rpm"
        );
        assert_eq!(
            pick_asset(InstallKind::Rpm, "aarch64", &assets).unwrap().name,
            "armada-0.3.2-1.aarch64.rpm"
        );
        assert_eq!(
            pick_asset(InstallKind::Deb, "x86_64", &assets).unwrap().name,
            "armada_0.3.2_amd64.deb"
        );
        assert_eq!(
            pick_asset(InstallKind::Deb, "aarch64", &assets).unwrap().name,
            "armada_0.3.2_arm64.deb"
        );
        assert_eq!(
            pick_asset(InstallKind::Arch, "x86_64", &assets).unwrap().name,
            "armada-0.3.2-1-x86_64.pkg.tar.zst"
        );
        assert_eq!(
            pick_asset(InstallKind::Arch, "aarch64", &assets).unwrap().name,
            "armada-0.3.2-1-aarch64.pkg.tar.zst"
        );
        assert!(pick_asset(InstallKind::AppImage, "x86_64", &assets).is_none());
        assert_eq!(
            pick_asset(InstallKind::AppImage, "aarch64", &assets).unwrap().name,
            "Armada-0.3.2-linux-aarch64.AppImage"
        );
        assert!(pick_asset(InstallKind::Rpm, "riscv64", &assets).is_none());
    }

    #[test]
    fn skips_assets_with_unsafe_names_or_urls() {
        let evil = vec![
            ReleaseAsset {
                name: "../armada-x86_64.rpm".into(),
                browser_download_url: "https://github.com/x/y/a.rpm".into(),
            },
            ReleaseAsset {
                name: "sub\\armada-x86_64.rpm".into(),
                browser_download_url: "https://github.com/x/y/a.rpm".into(),
            },
            ReleaseAsset {
                name: ".hidden-x86_64.rpm".into(),
                browser_download_url: "https://github.com/x/y/a.rpm".into(),
            },
            ReleaseAsset {
                name: "armada-x86_64.rpm".into(),
                browser_download_url: "https://evil.example/a.rpm".into(),
            },
            ReleaseAsset {
                name: "armada-x86_64.rpm".into(),
                browser_download_url: "http://github.com/a.rpm".into(),
            },
        ];
        assert!(pick_asset(InstallKind::Rpm, "x86_64", &evil).is_none());
    }

    #[test]
    fn parses_checksum_manifest_lines() {
        let hash = "a".repeat(64);
        let other = "0123456789abcdef".repeat(4);
        let sums = format!(
            "{hash}  armada-0.3.2-1.x86_64.rpm\r\n{other} *armada_0.3.2_amd64.deb\n{}  bad.rpm\nshort  armada\n",
            "z".repeat(64),
        );
        assert_eq!(
            checksum_for(&sums, "armada-0.3.2-1.x86_64.rpm"),
            Some(hash.as_str())
        );
        assert_eq!(
            checksum_for(&sums, "armada_0.3.2_amd64.deb"),
            Some(other.as_str())
        );
        assert_eq!(checksum_for(&sums, "bad.rpm"), None);
        assert_eq!(checksum_for(&sums, "armada"), None);
    }

    #[test]
    fn strips_deleted_suffix_from_proc_exe() {
        assert_eq!(strip_deleted("/usr/bin/armada-ui (deleted)"), "/usr/bin/armada-ui");
        assert_eq!(strip_deleted("/usr/bin/armada-ui"), "/usr/bin/armada-ui");
    }

    #[test]
    fn evaluates_release_json_and_guards_drafts_prereleases_and_sums_url() {
        let json = r#"{
            "tag_name": "v0.4.0",
            "draft": false,
            "prerelease": false,
            "name": "v0.4.0",
            "assets": [
                {"name": "armada-0.4.0-1.x86_64.rpm", "browser_download_url": "https://github.com/wesleybliss/armada/releases/download/v0.4.0/armada-0.4.0-1.x86_64.rpm"},
                {"name": "SHA256SUMS", "browser_download_url": "https://github.com/wesleybliss/armada/releases/download/v0.4.0/SHA256SUMS"}
            ]
        }"#;
        let release: GitHubRelease = serde_json::from_str(json).unwrap();
        let found = evaluate_release(&release, InstallKind::Rpm, "x86_64", "0.3.1")
            .unwrap()
            .unwrap();
        assert_eq!(found.version, "0.4.0");
        assert_eq!(found.package.name, "armada-0.4.0-1.x86_64.rpm");

        let mut draft = release.clone();
        draft.draft = true;
        assert_eq!(
            evaluate_release(&draft, InstallKind::Rpm, "x86_64", "0.3.1").unwrap(),
            None
        );

        let mut pre = release.clone();
        pre.prerelease = true;
        assert_eq!(
            evaluate_release(&pre, InstallKind::Rpm, "x86_64", "0.3.1").unwrap(),
            None
        );

        let mut bad_sums = release.clone();
        bad_sums.assets[1].browser_download_url = "https://evil.example/SHA256SUMS".into();
        assert_eq!(
            evaluate_release(&bad_sums, InstallKind::Rpm, "x86_64", "0.3.1"),
            Err(UpdateError::NoChecksums)
        );

        let mut no_pkg = release;
        no_pkg.assets.remove(0);
        assert_eq!(
            evaluate_release(&no_pkg, InstallKind::Rpm, "x86_64", "0.3.1"),
            Err(UpdateError::NoPackage)
        );
    }

    #[test]
    fn disabled_env_value_parsing() {
        assert!(!is_disabled_env_value(None));
        assert!(!is_disabled_env_value(Some("")));
        assert!(!is_disabled_env_value(Some("   ")));
        assert!(!is_disabled_env_value(Some("0")));
        assert!(is_disabled_env_value(Some("1")));
        assert!(is_disabled_env_value(Some("true")));
    }

    #[tokio::test]
    async fn atomic_appimage_staging_sets_executable_and_replaces_target() {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join("Armada.AppImage");
        let staged = dir.path().join("Armada.AppImage.update");

        tokio::fs::write(&dest, b"old-appimage").await.unwrap();
        tokio::fs::write(&staged, b"new-appimage").await.unwrap();

        let digest = hex::encode(Sha256::digest(b"new-appimage"));
        let sums = format!("{digest}  Armada.AppImage\n");
        assert_eq!(checksum_for(&sums, "Armada.AppImage"), Some(digest.as_str()));

        stage_appimage_replace(&dest, &staged).await.unwrap();

        assert!(!staged.exists());
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), b"new-appimage");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(&dest).await.unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
    }
}
