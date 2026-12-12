//! Self-update checker and atomic binary updater via GitHub Releases.
//!
//! - When no `github_token` is configured (public repository), release lookup follows
//!   `github.com/<repo>/releases/latest/download/_` redirects and reads `SHA256SUMS`, avoiding the
//!   60 req/h anonymous GitHub REST API rate limit.
//! - When `github_token` (or `GAMEATLAS_GITHUB_TOKEN`) is set, it queries
//!   `api.github.com/repos/<repo>/releases/latest` and strips `Authorization` headers before following
//!   any cross-origin asset CDN redirect.
//! - On Unix `.tar.gz` targets, [`Updater::apply`] verifies SHA-256, keeps `.prev` backups, atomically
//!   replaces `gameatlas` (plus any already-installed `gameatlas-pack-*` binaries), and signals a
//!   graceful `exec` restart.

use crate::config::UpdateConfig;
use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tar::Archive;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, RwLock, watch};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_REDIRECTS: usize = 5;
const MAX_SUMS_BYTES: usize = 64 * 1024;
const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;

pub fn target_asset_suffix() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl.tar.gz"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl.tar.gz"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin.tar.gz"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin.tar.gz"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc.zip"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PreSeg {
    Num(u64),
    Text(String),
}

fn parse_version(raw: &str) -> (Vec<u64>, bool, Vec<PreSeg>) {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = cleaned.split('+').next().unwrap_or("");
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, p),
        None => (without_build, ""),
    };
    let mut nums: Vec<u64> = core
        .split('.')
        .map(|part| {
            let digits: String = part.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() { 0 } else { digits.parse().unwrap_or(0) }
        })
        .collect();
    if nums.is_empty() {
        nums.push(0);
    }
    let is_stable = pre.is_empty();
    let pre_segs = pre
        .split(['.', '-'])
        .filter(|s| !s.is_empty())
        .map(|s| match s.parse::<u64>() {
            Ok(n) => PreSeg::Num(n),
            Err(_) => PreSeg::Text(s.to_ascii_lowercase()),
        })
        .collect();
    (nums, is_stable, pre_segs)
}

/// True if `latest` is strictly newer than `current` (stable > prerelease for same core).
pub fn is_newer(latest: &str, current: &str) -> bool {
    let (mut l_nums, l_stable, l_pre) = parse_version(latest);
    let (mut c_nums, c_stable, c_pre) = parse_version(current);
    let width = l_nums.len().max(c_nums.len());
    l_nums.resize(width, 0);
    c_nums.resize(width, 0);
    (l_nums, l_stable, l_pre) > (c_nums, c_stable, c_pre)
}

/// Parse standard `sha256sum` output and return the lowercase 64-hex digest for `asset_name`.
pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    let target = Path::new(asset_name.trim()).file_name()?.to_str()?;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let digest = parts.next()?.trim();
        let rest = parts.next()?.trim().trim_start_matches('*').trim();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let normalized = rest.replace('\\', "/");
        if Path::new(&normalized).file_name().and_then(|s| s.to_str()) == Some(target) {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub latest_tag: Option<String>,
    pub has_update: bool,
    pub can_apply: bool,
    pub release_url: Option<String>,
    pub asset_name: Option<String>,
    pub sha256: Option<String>,
    pub state: &'static str,
    pub checked_ok: bool,
    pub checked_at_ms: Option<u64>,
    pub error: Option<String>,
}

impl UpdateStatus {
    fn idle(current_version: &str) -> Self {
        Self {
            current_version: current_version.to_string(),
            latest_version: None,
            latest_tag: None,
            has_update: false,
            can_apply: false,
            release_url: None,
            asset_name: None,
            sha256: None,
            state: "idle",
            checked_ok: false,
            checked_at_ms: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyResult {
    pub version: String,
    pub updated_binaries: Vec<String>,
}

#[derive(Clone)]
pub struct Updater {
    inner: Arc<Inner>,
}

struct Inner {
    enabled: bool,
    repo: String,
    token: Option<String>,
    current_version: String,
    web_base: String,
    api_base: String,
    exe_path: Option<PathBuf>,
    client: reqwest::Client,
    status: RwLock<UpdateStatus>,
    download_url: RwLock<Option<String>>,
    apply_lock: Mutex<()>,
    shutdown_tx: watch::Sender<bool>,
    restart: AtomicBool,
}

#[derive(Debug)]
struct UserError(String);

impl std::fmt::Display for UserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UserError {}

fn user_err(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(UserError(msg.into()))
}

fn plain_message(e: &anyhow::Error) -> String {
    if let Some(u) = e.downcast_ref::<UserError>() {
        return u.0.clone();
    }
    if let Some(req) = e.downcast_ref::<reqwest::Error>() {
        if let Some(st) = req.status() {
            return if st == reqwest::StatusCode::NOT_FOUND {
                "No release published yet".to_string()
            } else {
                format!("GitHub returned an error (HTTP {})", st.as_u16())
            };
        }
        return "Couldn't reach GitHub".to_string();
    }
    "Update failed; check the server log for details".to_string()
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.contains("..")
        && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

fn is_loopback_http(url: &reqwest::Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]" | "::1"))
}

fn build_client(no_proxy: bool) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120));
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    url: String,
}

struct ResolvedRelease {
    tag: String,
    release_url: String,
    asset_name: String,
    download_url: String,
    sha256: Option<String>,
}

impl Updater {
    pub fn new(config: UpdateConfig) -> Self {
        let token = config.effective_token();
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            inner: Arc::new(Inner {
                enabled: config.enabled,
                repo: config.repo,
                token,
                current_version: CURRENT_VERSION.to_string(),
                web_base: "https://github.com".to_string(),
                api_base: "https://api.github.com".to_string(),
                exe_path: None,
                client: build_client(false),
                status: RwLock::new(UpdateStatus::idle(CURRENT_VERSION)),
                download_url: RwLock::new(None),
                apply_lock: Mutex::new(()),
                shutdown_tx,
                restart: AtomicBool::new(false),
            }),
        }
    }

    /// An idle, disabled updater for tests or `--mock`.
    pub fn disabled() -> Self {
        Self::new(UpdateConfig { enabled: false, ..Default::default() })
    }

    pub fn with_endpoints(self, web_base: impl Into<String>, api_base: impl Into<String>) -> Self {
        let inner = Inner {
            enabled: self.inner.enabled,
            repo: self.inner.repo.clone(),
            token: self.inner.token.clone(),
            current_version: self.inner.current_version.clone(),
            web_base: web_base.into().trim_end_matches('/').to_string(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
            exe_path: self.inner.exe_path.clone(),
            client: build_client(true),
            status: RwLock::new(UpdateStatus::idle(&self.inner.current_version)),
            download_url: RwLock::new(None),
            apply_lock: Mutex::new(()),
            shutdown_tx: self.inner.shutdown_tx.clone(),
            restart: AtomicBool::new(self.inner.restart.load(Ordering::SeqCst)),
        };
        Self { inner: Arc::new(inner) }
    }

    pub fn with_version(self, version: impl Into<String>) -> Self {
        let v = version.into();
        let inner = Inner {
            enabled: self.inner.enabled,
            repo: self.inner.repo.clone(),
            token: self.inner.token.clone(),
            current_version: v.clone(),
            web_base: self.inner.web_base.clone(),
            api_base: self.inner.api_base.clone(),
            exe_path: self.inner.exe_path.clone(),
            client: self.inner.client.clone(),
            status: RwLock::new(UpdateStatus::idle(&v)),
            download_url: RwLock::new(None),
            apply_lock: Mutex::new(()),
            shutdown_tx: self.inner.shutdown_tx.clone(),
            restart: AtomicBool::new(self.inner.restart.load(Ordering::SeqCst)),
        };
        Self { inner: Arc::new(inner) }
    }

    pub fn with_exe_path(self, exe_path: PathBuf) -> Self {
        let inner = Inner {
            enabled: self.inner.enabled,
            repo: self.inner.repo.clone(),
            token: self.inner.token.clone(),
            current_version: self.inner.current_version.clone(),
            web_base: self.inner.web_base.clone(),
            api_base: self.inner.api_base.clone(),
            exe_path: Some(exe_path),
            client: self.inner.client.clone(),
            status: RwLock::new(UpdateStatus::idle(&self.inner.current_version)),
            download_url: RwLock::new(None),
            apply_lock: Mutex::new(()),
            shutdown_tx: self.inner.shutdown_tx.clone(),
            restart: AtomicBool::new(self.inner.restart.load(Ordering::SeqCst)),
        };
        Self { inner: Arc::new(inner) }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.enabled
    }

    pub async fn status(&self) -> UpdateStatus {
        self.inner.status.read().await.clone()
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.inner.shutdown_tx.subscribe()
    }

    pub fn trigger_restart(&self) {
        self.inner.restart.store(true, Ordering::SeqCst);
        let _ = self.inner.shutdown_tx.send(true);
    }

    pub fn trigger_stop(&self) {
        let _ = self.inner.shutdown_tx.send(true);
    }

    pub fn should_restart(&self) -> bool {
        self.inner.restart.load(Ordering::SeqCst)
    }

    fn user_agent(&self) -> String {
        format!("gameatlas/{}", self.inner.current_version)
    }

    fn same_api_origin(&self, url: &reqwest::Url) -> bool {
        let Ok(api) = reqwest::Url::parse(&self.inner.api_base) else {
            return false;
        };
        url.scheme() == api.scheme()
            && url.host_str() == api.host_str()
            && url.port_or_known_default() == api.port_or_known_default()
    }

    fn check_hop_url(&self, url: &reqwest::Url, saw_https: &mut bool) -> Result<()> {
        match url.scheme() {
            "https" => {
                *saw_https = true;
                Ok(())
            }
            "http" => {
                if *saw_https {
                    bail!("refusing HTTPS-to-HTTP redirect downgrade to {url}");
                }
                let local_base = reqwest::Url::parse(&self.inner.web_base).is_ok_and(|u| is_loopback_http(&u))
                    || reqwest::Url::parse(&self.inner.api_base).is_ok_and(|u| is_loopback_http(&u));
                if local_base && is_loopback_http(url) {
                    Ok(())
                } else {
                    bail!("refusing non-HTTPS URL {url}");
                }
            }
            other => bail!("refusing unsupported URL scheme `{other}` in {url}"),
        }
    }

    /// Follow redirects manually so `Authorization` and `Accept: application/octet-stream` are ONLY
    /// sent to `api_base` and are stripped before hitting any asset CDN redirect target.
    async fn fetch_response(&self, start_url: &str, accept_octet_stream: bool) -> Result<reqwest::Response> {
        let mut current = reqwest::Url::parse(start_url).with_context(|| format!("invalid URL {start_url}"))?;
        let mut saw_https = false;
        for _ in 0..=MAX_REDIRECTS {
            self.check_hop_url(&current, &mut saw_https)?;
            let mut req = self
                .inner
                .client
                .get(current.clone())
                .header(reqwest::header::USER_AGENT, self.user_agent());
            if let Some(tok) = &self.inner.token
                && self.same_api_origin(&current)
            {
                req = req.bearer_auth(tok);
                if accept_octet_stream {
                    req = req.header(reqwest::header::ACCEPT, "application/octet-stream");
                }
            }
            let resp = req.send().await?;
            if resp.status().is_redirection() {
                let Some(loc) = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) else {
                    bail!("redirect without Location from {current}");
                };
                current = current.join(loc).with_context(|| format!("bad redirect {loc}"))?;
                continue;
            }
            return resp.error_for_status().map_err(Into::into);
        }
        bail!("too many redirects fetching {start_url}");
    }

    async fn fetch_text_limited(&self, start_url: &str, accept_octet_stream: bool) -> Result<String> {
        let resp = self.fetch_response(start_url, accept_octet_stream).await?;
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if buf.len() + chunk.len() > MAX_SUMS_BYTES {
                bail!("SHA256SUMS larger than {MAX_SUMS_BYTES} bytes");
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    async fn resolve_with_token(&self, suffix: &str, token: &str) -> Result<ResolvedRelease> {
        let url = format!("{}/repos/{}/releases/latest", self.inner.api_base, self.inner.repo);
        let resp = self
            .inner
            .client
            .get(&url)
            .timeout(Duration::from_secs(15))
            .header(reqwest::header::USER_AGENT, self.user_agent())
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .bearer_auth(token)
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(user_err("No release published yet"));
        }
        let resp = resp.error_for_status()?;
        let release: GhRelease = resp.json().await?;
        let expected_name = format!("gameatlas-{}-{suffix}", release.tag_name);
        let asset = release
            .assets
            .iter()
            .find(|a| a.name == expected_name)
            .ok_or_else(|| user_err("This release has no build for this system"))?;
        let sha256 = match release.assets.iter().find(|a| a.name == "SHA256SUMS") {
            Some(sums) => match self.fetch_text_limited(&sums.url, true).await {
                Ok(text) => parse_sha256sums(&text, &expected_name),
                Err(e) => {
                    tracing::debug!("reading SHA256SUMS: {e:#}");
                    None
                }
            },
            None => None,
        };
        Ok(ResolvedRelease {
            tag: release.tag_name,
            release_url: release.html_url,
            asset_name: expected_name,
            download_url: asset.url.clone(),
            sha256,
        })
    }

    async fn resolve_public(&self, suffix: &str) -> Result<ResolvedRelease> {
        let probe = format!("{}/{}/releases/latest/download/_", self.inner.web_base, self.inner.repo);
        let probe_url = reqwest::Url::parse(&probe)?;
        let mut saw_https = false;
        self.check_hop_url(&probe_url, &mut saw_https)?;
        let resp = self
            .inner
            .client
            .head(probe_url)
            .timeout(Duration::from_secs(15))
            .header(reqwest::header::USER_AGENT, self.user_agent())
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(user_err("No release published yet"));
        }
        if !resp.status().is_redirection() {
            return Err(user_err(format!("GitHub returned an error (HTTP {})", resp.status().as_u16())));
        }
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .context("release redirect missing Location")?;
        let marker = "/releases/download/";
        let after = loc
            .split_once(marker)
            .map(|(_, tail)| tail)
            .context("could not parse latest release tag")?;
        let tag = after.split('/').next().unwrap_or("");
        if !valid_tag(tag) {
            return Err(user_err("GitHub returned an unexpected release tag"));
        }
        let tag = tag.to_string();

        let asset_name = format!("gameatlas-{tag}-{suffix}");
        let asset_url = format!("{}/{}/releases/download/{tag}/{asset_name}", self.inner.web_base, self.inner.repo);
        let head = self
            .inner
            .client
            .head(&asset_url)
            .timeout(Duration::from_secs(15))
            .header(reqwest::header::USER_AGENT, self.user_agent())
            .send()
            .await?;
        if head.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(user_err("This release has no build for this system"));
        }
        if !(head.status().is_success() || head.status().is_redirection()) {
            return Err(user_err(format!("GitHub returned an error (HTTP {})", head.status().as_u16())));
        }

        let sums_url = format!("{}/{}/releases/download/{tag}/SHA256SUMS", self.inner.web_base, self.inner.repo);
        let sha256 = match self.fetch_text_limited(&sums_url, false).await {
            Ok(text) => parse_sha256sums(&text, &asset_name),
            Err(e) => {
                tracing::debug!("reading SHA256SUMS: {e:#}");
                None
            }
        };
        Ok(ResolvedRelease {
            release_url: format!("{}/{}/releases/tag/{tag}", self.inner.web_base, self.inner.repo),
            tag,
            asset_name,
            download_url: asset_url,
            sha256,
        })
    }

    pub async fn check(&self) -> UpdateStatus {
        {
            let mut st = self.inner.status.write().await;
            st.state = "checking";
            st.error = None;
        }
        let Some(suffix) = target_asset_suffix() else {
            let mut st = self.inner.status.write().await;
            st.state = "error";
            st.checked_ok = false;
            st.checked_at_ms = Some(gameatlas_core::now_ms());
            st.error = Some("Unsupported OS/architecture for release updates".to_string());
            return st.clone();
        };

        let res = match &self.inner.token {
            Some(tok) => self.resolve_with_token(suffix, tok).await,
            None => self.resolve_public(suffix).await,
        };

        let now = gameatlas_core::now_ms();
        match res {
            Ok(rel) => {
                let latest_ver = rel.tag.trim_start_matches(['v', 'V']).to_string();
                let has_update = is_newer(&rel.tag, &self.inner.current_version);
                let platform_ok = if cfg!(windows) {
                    rel.asset_name.ends_with(".zip")
                } else {
                    rel.asset_name.ends_with(".tar.gz")
                };
                let can_apply = has_update && platform_ok && rel.sha256.is_some();
                *self.inner.download_url.write().await = Some(rel.download_url);
                let next = UpdateStatus {
                    current_version: self.inner.current_version.clone(),
                    latest_version: Some(latest_ver),
                    latest_tag: Some(rel.tag),
                    has_update,
                    can_apply,
                    release_url: Some(rel.release_url),
                    asset_name: Some(rel.asset_name),
                    sha256: rel.sha256,
                    state: "idle",
                    checked_ok: true,
                    checked_at_ms: Some(now),
                    error: None,
                };
                *self.inner.status.write().await = next.clone();
                next
            }
            Err(e) => {
                tracing::warn!("update check failed: {e:#}");
                let msg = plain_message(&e);
                *self.inner.download_url.write().await = None;
                let mut st = self.inner.status.write().await;
                st.has_update = false;
                st.can_apply = false;
                st.state = "error";
                st.checked_ok = false;
                st.checked_at_ms = Some(now);
                st.error = Some(msg);
                st.clone()
            }
        }
    }

    pub async fn apply(&self) -> Result<ApplyResult> {
        let Ok(_guard) = self.inner.apply_lock.try_lock() else {
            bail!("an update is already in progress");
        };
        if !self.inner.enabled {
            bail!("updates are disabled in config.toml");
        }

        let st = self.check().await;
        if !st.checked_ok {
            return Err(user_err(st.error.unwrap_or_else(|| "Couldn't check for updates".into())));
        }
        if !st.has_update {
            return Err(user_err(format!("GameAtlas {} is already up to date", self.inner.current_version)));
        }
        let asset_name = st.asset_name.as_deref().unwrap_or("");
        let is_zip = asset_name.ends_with(".zip");
        let supported = if cfg!(windows) { is_zip } else { asset_name.ends_with(".tar.gz") };
        if !supported {
            let url = st.release_url.unwrap_or_else(|| "GitHub Releases".to_string());
            return Err(user_err(format!("Self-update is not supported on this platform; download from {url}")));
        }
        let expected_sha = st.sha256.clone().ok_or_else(|| user_err("This release has no checksum file"))?;
        let download_url = self.inner.download_url.read().await.clone().context("missing download URL")?;
        let version = st.latest_version.clone().unwrap_or_default();

        let exe_path = match &self.inner.exe_path {
            Some(p) => p.clone(),
            None => std::env::current_exe().context("locating current gameatlas executable")?,
        };
        let exe_dir = exe_path.parent().context("executable has no parent folder")?.to_path_buf();

        {
            let mut w = self.inner.status.write().await;
            w.state = "downloading";
            w.error = None;
        }

        let pid = std::process::id();
        let tmp_archive = exe_dir.join(format!(".gameatlas-update-{pid}.tmp"));
        let res = self.download_verify_and_install(&download_url, &expected_sha, &tmp_archive, &exe_dir, pid, is_zip).await;
        let _ = tokio::fs::remove_file(&tmp_archive).await;

        match res {
            Ok(updated_binaries) => {
                let mut w = self.inner.status.write().await;
                w.state = "restarting";
                w.error = None;
                Ok(ApplyResult { version, updated_binaries })
            }
            Err(e) => {
                tracing::warn!("update install failed: {e:#}");
                let msg = plain_message(&e);
                let mut w = self.inner.status.write().await;
                w.state = "error";
                w.error = Some(msg.clone());
                Err(user_err(msg))
            }
        }
    }

    async fn download_verify_and_install(
        &self,
        download_url: &str,
        expected_sha: &str,
        tmp_archive: &Path,
        exe_dir: &Path,
        pid: u32,
        is_zip: bool,
    ) -> Result<Vec<String>> {
        let resp = self.fetch_response(download_url, true).await?;
        let mut file = tokio::fs::File::create(tmp_archive)
            .await
            .with_context(|| format!("creating {}", tmp_archive.display()))?;
        let mut hasher = Sha256::new();
        let mut total: usize = 0;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            total += chunk.len();
            if total > MAX_ARCHIVE_BYTES {
                return Err(user_err("The update file is too large"));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);

        let actual_sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if actual_sha != expected_sha {
            return Err(user_err("The download didn't match its checksum"));
        }

        let archive_path = tmp_archive.to_path_buf();
        let dir = exe_dir.to_path_buf();
        tokio::task::spawn_blocking(move || extract_and_swap(&archive_path, &dir, pid, is_zip)).await?
    }
}

fn safe_tar_filename(path: &Path) -> Result<Option<String>> {
    let mut name: Option<String> = None;
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(s) => {
                name = s.to_str().map(str::to_string);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("unsafe path inside archive: {}", path.display());
            }
        }
    }
    Ok(name)
}

fn keep_archive_binary(fname: &str, exe_dir: &Path) -> bool {
    let main_name = if cfg!(windows) { "gameatlas.exe" } else { "gameatlas" };
    fname == main_name || (fname.starts_with("gameatlas-pack-") && exe_dir.join(fname).is_file())
}

fn cleanup_staged(items: &[(String, PathBuf)]) {
    for (_, p) in items {
        let _ = std::fs::remove_file(p);
    }
}

fn extract_tar_gz_to_stage(archive_path: &Path, exe_dir: &Path, pid: u32) -> Result<Vec<(String, PathBuf)>> {
    let f = std::fs::File::open(archive_path)?;
    let gz = GzDecoder::new(f);
    let mut archive = Archive::new(gz);
    let mut staged: Vec<(String, PathBuf)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in archive.entries()? {
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                cleanup_staged(&staged);
                return Err(e.into());
            }
        };
        let etype = entry.header().entry_type();
        if etype.is_symlink() || etype.is_hard_link() {
            cleanup_staged(&staged);
            bail!("refusing symlink/hardlink inside update archive");
        }
        let path = entry.path()?.into_owned();
        let Some(fname) = safe_tar_filename(&path).inspect_err(|_| cleanup_staged(&staged))? else {
            continue;
        };
        if !etype.is_file() || !keep_archive_binary(&fname, exe_dir) || staged.iter().any(|(n, _)| n == &fname) {
            continue;
        }
        let size = entry.header().size().unwrap_or(0);
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_ARCHIVE_BYTES as u64 {
            cleanup_staged(&staged);
            bail!("extracted binaries exceed maximum size");
        }
        let stage_path = exe_dir.join(format!(".{fname}.new.{pid}"));
        let mut out = std::fs::File::create(&stage_path).inspect_err(|_| cleanup_staged(&staged))?;
        if let Err(e) = std::io::copy(&mut entry, &mut out) {
            let _ = std::fs::remove_file(&stage_path);
            cleanup_staged(&staged);
            return Err(e.into());
        }
        out.sync_all().ok();
        drop(out);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&stage_path, std::fs::Permissions::from_mode(0o755));
        }
        staged.push((fname, stage_path));
    }
    Ok(staged)
}

fn extract_zip_to_stage(archive_path: &Path, exe_dir: &Path, pid: u32) -> Result<Vec<(String, PathBuf)>> {
    let f = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(f)?;
    let mut staged: Vec<(String, PathBuf)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for i in 0..archive.len() {
        let mut file = match archive.by_index(i) {
            Ok(f) => f,
            Err(e) => {
                cleanup_staged(&staged);
                return Err(e.into());
            }
        };
        if file.is_dir() {
            continue;
        }
        if file.unix_mode().is_some_and(|m| (m & 0o170000) == 0o120000) {
            cleanup_staged(&staged);
            bail!("refusing symlink inside update zip");
        }
        let Some(raw_name) = file.enclosed_name().map(|p| p.to_path_buf()) else {
            cleanup_staged(&staged);
            bail!("unsafe path inside update zip: {}", file.name());
        };
        let Some(fname) = safe_tar_filename(&raw_name).inspect_err(|_| cleanup_staged(&staged))? else {
            continue;
        };
        if !keep_archive_binary(&fname, exe_dir) || staged.iter().any(|(n, _)| n == &fname) {
            continue;
        }
        total_bytes = total_bytes.saturating_add(file.size());
        if total_bytes > MAX_ARCHIVE_BYTES as u64 {
            cleanup_staged(&staged);
            bail!("extracted binaries exceed maximum size");
        }
        let stage_path = exe_dir.join(format!(".{fname}.new.{pid}"));
        let mut out = std::fs::File::create(&stage_path).inspect_err(|_| cleanup_staged(&staged))?;
        if let Err(e) = std::io::copy(&mut file, &mut out) {
            let _ = std::fs::remove_file(&stage_path);
            cleanup_staged(&staged);
            return Err(e.into());
        }
        out.sync_all().ok();
        drop(out);
        staged.push((fname, stage_path));
    }
    Ok(staged)
}

fn extract_and_swap(archive_path: &Path, exe_dir: &Path, pid: u32, is_zip: bool) -> Result<Vec<String>> {
    let staged = if is_zip {
        extract_zip_to_stage(archive_path, exe_dir, pid)?
    } else {
        extract_tar_gz_to_stage(archive_path, exe_dir, pid)?
    };
    let main_name = if cfg!(windows) { "gameatlas.exe" } else { "gameatlas" };
    if !staged.iter().any(|(n, _)| n == main_name) {
        cleanup_staged(&staged);
        bail!("update archive did not contain `{main_name}` binary");
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        for (name, stage_path) in &staged {
            let mut head = [0u8; 4];
            let mut mf = std::fs::File::open(stage_path).inspect_err(|_| cleanup_staged(&staged))?;
            if mf.read_exact(&mut head).is_err() || &head != b"\x7fELF" {
                cleanup_staged(&staged);
                bail!("extracted `{name}` is not a valid ELF binary");
            }
        }
    }
    #[cfg(windows)]
    {
        use std::io::Read;
        for (name, stage_path) in &staged {
            let mut head = [0u8; 2];
            let mut mf = std::fs::File::open(stage_path).inspect_err(|_| cleanup_staged(&staged))?;
            if mf.read_exact(&mut head).is_err() || &head != b"MZ" {
                cleanup_staged(&staged);
                bail!("extracted `{name}` is not a valid PE executable");
            }
        }
    }

    let mut updated = Vec::with_capacity(staged.len());
    for (name, stage_path) in &staged {
        let dest = exe_dir.join(name);
        let prev = exe_dir.join(format!("{name}.prev"));
        if cfg!(windows) {
            let had_prev = dest.is_file();
            if had_prev {
                let _ = std::fs::remove_file(&prev);
                if let Err(e) = std::fs::rename(&dest, &prev) {
                    cleanup_staged(&staged);
                    return Err(e).with_context(|| format!("moving running {} aside", dest.display()));
                }
            }
            if let Err(e) = std::fs::rename(stage_path, &dest) {
                if had_prev {
                    let _ = std::fs::rename(&prev, &dest);
                }
                cleanup_staged(&staged);
                return Err(e).with_context(|| format!("replacing {}", dest.display()));
            }
        } else {
            if dest.is_file()
                && let Err(e) = std::fs::copy(&dest, &prev)
            {
                tracing::warn!("backing up {} to {}: {e}", dest.display(), prev.display());
            }
            if let Err(e) = std::fs::rename(stage_path, &dest) {
                cleanup_staged(&staged);
                return Err(e).with_context(|| format!("replacing {}", dest.display()));
            }
        }
        updated.push(name.clone());
    }
    Ok(updated)
}

pub fn spawn_background_checker(updater: Updater) -> tokio::task::JoinHandle<()> {
    let weak = Arc::downgrade(&updater.inner);
    drop(updater);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(24 * 3600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let Some(inner) = weak.upgrade() else { return };
            if !inner.enabled {
                return;
            }
            let up = Updater { inner };
            let st = up.check().await;
            if st.has_update
                && let Some(ver) = &st.latest_version
            {
                tracing::info!("GameAtlas update available: v{ver} (installed v{})", st.current_version);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, head};
    use axum::{Json, Router};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tar::Builder;

    #[test]
    fn version_comparison_handles_v_and_prereleases() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.2.0"));
        assert!(is_newer("0.2.0", "0.2.0-rc.1"));
        assert!(is_newer("0.2.0-rc.2", "0.2.0-rc.1"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0-rc.1", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn parses_sha256sums_lines() {
        let digest = "a".repeat(64);
        let upper = "B".repeat(64);
        let text = format!(
            "# sha256\n{digest}  dist/gameatlas-v0.2.0-x86_64-unknown-linux-musl.tar.gz\n{upper} *other.tar.gz\nbad  bad.tar.gz\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "gameatlas-v0.2.0-x86_64-unknown-linux-musl.tar.gz").as_deref(),
            Some(digest.as_str())
        );
        assert_eq!(parse_sha256sums(&text, "other.tar.gz").as_deref(), Some(upper.to_ascii_lowercase().as_str()));
        assert_eq!(parse_sha256sums(&text, "bad.tar.gz"), None);
    }

    fn make_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut tar = Builder::new(&mut gz);
            for (name, bytes) in entries {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(bytes.len() as u64);
                hdr.set_mode(0o755);
                hdr.set_cksum();
                tar.append_data(&mut hdr, name, *bytes).unwrap();
            }
            tar.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    #[derive(Clone)]
    struct MockGhState {
        cdn_base: String,
        asset_name: String,
        tarball: Vec<u8>,
        sha256_text: String,
        api_saw_auth: Arc<AtomicBool>,
        cdn_saw_auth: Arc<AtomicBool>,
    }

    #[tokio::test]
    async fn public_and_private_checks_and_atomic_apply() {
        let Some(suffix) = target_asset_suffix() else { return };
        if !suffix.ends_with(".tar.gz") {
            return;
        }
        let tag = "v0.9.0";
        let asset_name = format!("gameatlas-{tag}-{suffix}");
        let new_main = b"\x7fELF-new-gameatlas";
        let new_pack_installed = b"\x7fELF-new-longshot";
        let new_pack_unused = b"\x7fELF-unused-silksong";
        let tarball = make_tar_gz(&[
            ("gameatlas", new_main),
            ("gameatlas-pack-oot-longshot", new_pack_installed),
            ("gameatlas-pack-silksong", new_pack_unused),
        ]);
        let real_sha: String = Sha256::digest(&tarball).iter().map(|b| format!("{b:02x}")).collect();
        let sha256_text = format!("{real_sha}  {asset_name}\n");

        // Separate CDN listener (different port -> distinct origin!) to verify auth stripping.
        let api_saw_auth = Arc::new(AtomicBool::new(false));
        let cdn_saw_auth = Arc::new(AtomicBool::new(false));
        let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let cdn_base = format!("http://{cdn_addr}");

        let state = MockGhState {
            cdn_base: cdn_base.clone(),
            asset_name: asset_name.clone(),
            tarball: tarball.clone(),
            sha256_text: sha256_text.clone(),
            api_saw_auth: api_saw_auth.clone(),
            cdn_saw_auth: cdn_saw_auth.clone(),
        };

        let cdn_app = Router::new()
            .route(
                "/cdn/tarball",
                get(|State(st): State<MockGhState>, headers: HeaderMap| async move {
                    if headers.contains_key(reqwest::header::AUTHORIZATION) {
                        st.cdn_saw_auth.store(true, Ordering::SeqCst);
                    }
                    (StatusCode::OK, st.tarball.clone())
                }),
            )
            .route(
                "/cdn/sums",
                get(|State(st): State<MockGhState>, headers: HeaderMap| async move {
                    if headers.contains_key(reqwest::header::AUTHORIZATION) {
                        st.cdn_saw_auth.store(true, Ordering::SeqCst);
                    }
                    (StatusCode::OK, st.sha256_text.clone())
                }),
            )
            .with_state(state.clone());
        tokio::spawn(async move { axum::serve(cdn_listener, cdn_app).await.unwrap() });

        let gh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gh_addr = gh_listener.local_addr().unwrap();
        let gh_base = format!("http://{gh_addr}");

        let gh_app = Router::new()
            .route(
                "/xenovorx/gameatlas/releases/latest/download/_",
                head(|| async move {
                    (StatusCode::FOUND, [(axum::http::header::LOCATION, "/xenovorx/gameatlas/releases/download/v0.9.0/_")])
                }),
            )
            .route(
                "/xenovorx/gameatlas/releases/download/v0.9.0/{name}",
                get(|State(st): State<MockGhState>, axum::extract::Path(name): axum::extract::Path<String>| async move {
                    if name == st.asset_name {
                        (StatusCode::OK, st.tarball.clone()).into_response()
                    } else if name == "SHA256SUMS" {
                        (StatusCode::OK, st.sha256_text.clone()).into_response()
                    } else {
                        StatusCode::NOT_FOUND.into_response()
                    }
                })
                .head(|State(st): State<MockGhState>, axum::extract::Path(name): axum::extract::Path<String>| async move {
                    if name == st.asset_name { StatusCode::OK } else { StatusCode::NOT_FOUND }
                }),
            )
            .route(
                "/repos/xenovorx/gameatlas/releases/latest",
                get(move |State(st): State<MockGhState>, headers: HeaderMap| async move {
                    let ok = headers.get(reqwest::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some("Bearer secret-tok");
                    st.api_saw_auth.store(ok, Ordering::SeqCst);
                    let api_self = format!("http://{gh_addr}");
                    Json(serde_json::json!({
                        "tag_name": "v0.9.0",
                        "html_url": "https://github.com/xenovorx/gameatlas/releases/tag/v0.9.0",
                        "assets": [
                            { "name": st.asset_name, "url": format!("{api_self}/api-asset/tarball") },
                            { "name": "SHA256SUMS", "url": format!("{api_self}/api-asset/sums") }
                        ]
                    }))
                }),
            )
            .route(
                "/api-asset/tarball",
                get(|State(st): State<MockGhState>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get(reqwest::header::AUTHORIZATION).and_then(|v| v.to_str().ok()),
                        Some("Bearer secret-tok")
                    );
                    (StatusCode::FOUND, [(axum::http::header::LOCATION, format!("{}/cdn/tarball", st.cdn_base))])
                }),
            )
            .route(
                "/api-asset/sums",
                get(|State(st): State<MockGhState>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get(reqwest::header::AUTHORIZATION).and_then(|v| v.to_str().ok()),
                        Some("Bearer secret-tok")
                    );
                    (StatusCode::FOUND, [(axum::http::header::LOCATION, format!("{}/cdn/sums", st.cdn_base))])
                }),
            )
            .with_state(state);
        tokio::spawn(async move { axum::serve(gh_listener, gh_app).await.unwrap() });

        // 1) Public redirect path
        let pub_up = Updater::new(UpdateConfig::default())
            .with_endpoints(&gh_base, &gh_base)
            .with_version("0.1.0");
        let st_pub = pub_up.check().await;
        assert!(st_pub.checked_ok);
        assert!(st_pub.has_update);
        assert!(st_pub.can_apply);
        assert_eq!(st_pub.sha256.as_deref(), Some(real_sha.as_str()));

        // 2) Private token path + apply() in TempDir
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("gameatlas");
        let pack_exe = tmp.path().join("gameatlas-pack-oot-longshot");
        std::fs::write(&exe, b"old-main").unwrap();
        std::fs::write(&pack_exe, b"old-longshot").unwrap();

        let priv_up = Updater::new(UpdateConfig {
            enabled: true,
            repo: "xenovorx/gameatlas".into(),
            github_token: Some("secret-tok".into()),
        })
        .with_endpoints(&gh_base, &gh_base)
        .with_version("0.1.0")
        .with_exe_path(exe.clone());

        let st_priv = priv_up.check().await;
        assert!(st_priv.checked_ok);
        assert!(st_priv.has_update);
        assert!(api_saw_auth.load(Ordering::SeqCst));
        assert!(!cdn_saw_auth.load(Ordering::SeqCst), "Authorization leaked to CDN redirect");

        let applied = priv_up.apply().await.unwrap();
        assert_eq!(applied.version, "0.9.0");
        assert!(!cdn_saw_auth.load(Ordering::SeqCst), "Authorization leaked to CDN during download");
        assert_eq!(std::fs::read(&exe).unwrap(), new_main);
        assert_eq!(std::fs::read(&pack_exe).unwrap(), new_pack_installed);
        assert_eq!(std::fs::read(tmp.path().join("gameatlas.prev")).unwrap(), b"old-main");
        assert_eq!(std::fs::read(tmp.path().join("gameatlas-pack-oot-longshot.prev")).unwrap(), b"old-longshot");
        assert!(!tmp.path().join("gameatlas-pack-silksong").exists());
    }

    #[tokio::test]
    async fn bad_sha256_is_rejected_without_touching_binaries() {
        let Some(suffix) = target_asset_suffix() else { return };
        if !suffix.ends_with(".tar.gz") {
            return;
        }
        let asset_name = format!("gameatlas-v0.9.0-{suffix}");
        let tarball = make_tar_gz(&[("gameatlas", b"\x7fELF-bad")]);
        let wrong_sha = "f".repeat(64);

        let gh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gh_addr = gh_listener.local_addr().unwrap();
        let gh_base = format!("http://{gh_addr}");
        let app = Router::new()
            .route(
                "/xenovorx/gameatlas/releases/latest/download/_",
                head(|| async { (StatusCode::FOUND, [(axum::http::header::LOCATION, "/xenovorx/gameatlas/releases/download/v0.9.0/_")]) }),
            )
            .route(
                "/xenovorx/gameatlas/releases/download/v0.9.0/{name}",
                get({
                    let asset_name = asset_name.clone();
                    let tarball = tarball.clone();
                    let wrong_sha = wrong_sha.clone();
                    move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                        if name == asset_name {
                            (StatusCode::OK, tarball).into_response()
                        } else if name == "SHA256SUMS" {
                            (StatusCode::OK, format!("{wrong_sha}  {asset_name}\n")).into_response()
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                })
                .head({
                    let asset_name = asset_name.clone();
                    move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                        if name == asset_name { StatusCode::OK } else { StatusCode::NOT_FOUND }
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(gh_listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("gameatlas");
        std::fs::write(&exe, b"keep-me").unwrap();
        let up = Updater::new(UpdateConfig::default())
            .with_endpoints(&gh_base, &gh_base)
            .with_version("0.1.0")
            .with_exe_path(exe.clone());
        let err = up.apply().await.unwrap_err().to_string();
        assert!(err.contains("checksum"), "{err}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"keep-me");
    }

    #[tokio::test]
    async fn apply_rechecks_fresh_before_downloading() {
        let Some(suffix) = target_asset_suffix() else { return };
        if !suffix.ends_with(".tar.gz") {
            return;
        }
        use std::sync::atomic::AtomicUsize;
        let checks = Arc::new(AtomicUsize::new(0));
        let v1_name = format!("gameatlas-v0.8.0-{suffix}");
        let v2_name = format!("gameatlas-v0.9.0-{suffix}");
        let v2_bin = b"\x7fELF-v2";
        let v2_tar = make_tar_gz(&[("gameatlas", v2_bin)]);
        let v2_sha: String = Sha256::digest(&v2_tar).iter().map(|b| format!("{b:02x}")).collect();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let checks_head = checks.clone();
        let app = Router::new()
            .route(
                "/xenovorx/gameatlas/releases/latest/download/_",
                head(move || {
                    let n = checks_head.fetch_add(1, Ordering::SeqCst);
                    async move {
                        let tag = if n == 0 { "v0.8.0" } else { "v0.9.0" };
                        (StatusCode::FOUND, [(axum::http::header::LOCATION, format!("/xenovorx/gameatlas/releases/download/{tag}/_"))])
                    }
                }),
            )
            .route(
                "/xenovorx/gameatlas/releases/download/{tag}/{name}",
                get({
                    let v2_name = v2_name.clone();
                    let v2_tar = v2_tar.clone();
                    let v2_sha = v2_sha.clone();
                    move |axum::extract::Path((tag, name)): axum::extract::Path<(String, String)>| async move {
                        if tag == "v0.9.0" && name == v2_name {
                            (StatusCode::OK, v2_tar).into_response()
                        } else if tag == "v0.9.0" && name == "SHA256SUMS" {
                            (StatusCode::OK, format!("{v2_sha}  {v2_name}\n")).into_response()
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                })
                .head({
                    let v1_name = v1_name.clone();
                    let v2_name = v2_name.clone();
                    move |axum::extract::Path((tag, name)): axum::extract::Path<(String, String)>| async move {
                        if (tag == "v0.8.0" && name == v1_name) || (tag == "v0.9.0" && name == v2_name) {
                            StatusCode::OK
                        } else {
                            StatusCode::NOT_FOUND
                        }
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("gameatlas");
        std::fs::write(&exe, b"old").unwrap();
        let up = Updater::new(UpdateConfig::default()).with_endpoints(&base, &base).with_version("0.1.0").with_exe_path(exe.clone());
        assert_eq!(up.check().await.latest_tag.as_deref(), Some("v0.8.0"));
        let res = up.apply().await.unwrap();
        assert_eq!(res.version, "0.9.0");
        assert_eq!(checks.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read(&exe).unwrap(), v2_bin);
    }

    #[tokio::test]
    async fn missing_sha256sums_blocks_apply() {
        let Some(suffix) = target_asset_suffix() else { return };
        if !suffix.ends_with(".tar.gz") {
            return;
        }
        let asset_name = format!("gameatlas-v0.9.0-{suffix}");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let app = Router::new()
            .route(
                "/xenovorx/gameatlas/releases/latest/download/_",
                head(|| async { (StatusCode::FOUND, [(axum::http::header::LOCATION, "/xenovorx/gameatlas/releases/download/v0.9.0/_")]) }),
            )
            .route(
                "/xenovorx/gameatlas/releases/download/v0.9.0/{name}",
                head(move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                    if name == asset_name { StatusCode::OK } else { StatusCode::NOT_FOUND }
                })
                .get(|| async { StatusCode::NOT_FOUND }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("gameatlas");
        std::fs::write(&exe, b"keep").unwrap();
        let up = Updater::new(UpdateConfig::default()).with_endpoints(&base, &base).with_version("0.1.0").with_exe_path(exe.clone());
        let st = up.check().await;
        assert!(st.checked_ok);
        assert!(!st.can_apply);
        let err = up.apply().await.unwrap_err().to_string();
        assert!(err.contains("checksum file"), "{err}");
    }

    #[tokio::test]
    async fn rejects_unsafe_redirect_scheme() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let app = Router::new().route(
            "/bad",
            get(|| async { (StatusCode::FOUND, [(axum::http::header::LOCATION, "file:///etc/passwd")]) }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let up = Updater::new(UpdateConfig::default()).with_endpoints(&base, &base);
        let err = up.fetch_response(&format!("{base}/bad"), false).await.unwrap_err().to_string();
        assert!(err.contains("unsupported URL scheme"), "{err}");
    }

    #[tokio::test]
    async fn plain_error_message_when_no_release_exists() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let app = Router::new().route("/xenovorx/gameatlas/releases/latest/download/_", head(|| async { StatusCode::NOT_FOUND }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let up = Updater::new(UpdateConfig::default()).with_endpoints(&base, &base).with_version("0.1.0");
        let st = up.check().await;
        assert!(!st.checked_ok);
        assert_eq!(st.error.as_deref(), Some("No release published yet"));
    }

    #[test]
    fn zip_extract_stages_binaries_and_rejects_traversal() {
        use std::io::Write;
        let main_name = if cfg!(windows) { "gameatlas.exe" } else { "gameatlas" };
        let tmp = tempfile::tempdir().unwrap();
        let good_zip = tmp.path().join("good.zip");
        {
            let f = std::fs::File::create(&good_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file(main_name, opts).unwrap();
            zw.write_all(b"binary-bytes").unwrap();
            zw.start_file("extra.txt", opts).unwrap();
            zw.write_all(b"ignored").unwrap();
            zw.finish().unwrap();
        }
        let staged = extract_zip_to_stage(&good_zip, tmp.path(), 99).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].0, main_name);
        assert_eq!(std::fs::read(&staged[0].1).unwrap(), b"binary-bytes");
        cleanup_staged(&staged);

        let bad_zip = tmp.path().join("bad.zip");
        {
            let f = std::fs::File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../escape", opts).unwrap();
            zw.write_all(b"bad").unwrap();
            zw.finish().unwrap();
        }
        assert!(extract_zip_to_stage(&bad_zip, tmp.path(), 99).is_err());
    }
}
