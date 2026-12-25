//! GitHub Release 自动更新引擎（官方直连校验、公开/自定义下载加速与 Windows 安全静默升级）。
//!
//! 关联仓库 `JxQg/ZhenxinHex` 的 Release 工作流产物：
//! `ZhenxinHex-{version}-windows-x64-setup.exe` 与同名 `.sha256` 校验文件。
//! 安全边界：
//! - 默认仅在启动时静默检查版本并提示用户，绝不自动下载或自动安装；
//! - 第三方加速镜像仅用于加速传输安装包本体（或作无安装权限的版本提醒探测）；
//! - 版本元数据与 `.sha256` 校验文件强制直连官方 `https://github.com` / `api.github.com`；
//! - 便携版或缺少官方 `.sha256` 资产时禁止应用内一键安装，仅引导前往官方 Release 页面。

use crate::config::{
    apply_github_mirror, is_disallowed_ip, is_disallowed_mirror_url, update_download_dir,
    GithubMirrorPreset,
};
use crate::state::ReleaseInfo;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::Client;
use semver::Version;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use url::Url;

pub const GITHUB_REPO: &str = "JxQg/ZhenxinHex";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(any(windows, test))]
const INNO_UNINSTALL_KEY: &str = "{1B1F15D8-7C8D-4577-92E7-B5861CCB209A}_is1";
const USER_AGENT: &str = concat!("ZhenxinHex/", env!("CARGO_PKG_VERSION"));
const SETUP_SUFFIX: &str = "-windows-x64-setup.exe";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SHA256_BYTES: usize = 64 * 1024;
const UPDATE_RESULT_FILE: &str = "last-update-result.json";
#[cfg(windows)]
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const HANDSHAKE_POLL: Duration = Duration::from_millis(50);

/// 更新检查结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: String,
        note: Option<String>,
    },
    Available(ReleaseInfo),
}

/// 已下载并通过官方 SHA-256 完整性校验的安装包。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedInstaller {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub sha256: String,
}

/// Windows 安装包安装范围（与 Inno Setup `/CURRENTUSER`、`/ALLUSERS` 对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallScope {
    CurrentUser,
    AllUsers,
}

impl InstallScope {
    #[cfg(any(windows, test))]
    pub fn inno_arg(self) -> &'static str {
        match self {
            Self::CurrentUser => "/CURRENTUSER",
            Self::AllUsers => "/ALLUSERS",
        }
    }
}

/// 当前运行实例的安装形态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallKind {
    Installed {
        scope: InstallScope,
        install_dir: PathBuf,
        exe_path: PathBuf,
    },
    Portable {
        #[allow(dead_code)]
        exe_path: PathBuf,
    },
    /// 同一安装目录同时命中了当前用户与全局两种安装记录，无法安全判断覆盖范围。
    Ambiguous {
        #[allow(dead_code)]
        exe_path: PathBuf,
    },
}

impl InstallKind {
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed { .. })
    }

    pub fn block_reason(&self) -> Option<&'static str> {
        match self {
            Self::Installed { .. } => None,
            Self::Portable { .. } => Some(
                "当前运行的是便携版或开发构建，不支持使用安装包直接覆盖，请前往 GitHub Release 手动下载对应版本。",
            ),
            Self::Ambiguous { .. } => Some(
                "检测到同一目录同时存在当前用户与全局安装记录（范围冲突），已禁用一键覆盖，请前往 GitHub Release 手动更新。",
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
struct GithubReleaseDto {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 去除空白并仅剥除一次前导 `v` / `V`，得到规范版本字符串。
pub fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_string()
}

/// 按严格 SemVer 2.0.0 规则解析版本标签（禁止前导零，保留预发布标识符大小写）。
pub fn parse_semver_tag(raw: &str) -> Result<Version, String> {
    let cleaned = normalize_version(raw);
    Version::parse(&cleaned).map_err(|e| format!("版本号不符合 SemVer 规范（{raw}）: {e}"))
}

/// 按 SemVer 2.0.0 规则判断 `latest` 是否严格高于 `current`。
#[cfg(test)]
fn is_newer_version(current: &str, latest: &str) -> Result<bool, String> {
    let cur = parse_semver_tag(current)?;
    let lat = parse_semver_tag(latest)?;
    Ok(lat.cmp_precedence(&cur).is_gt())
}

/// 生成与 CI Release 工作流一致的规范 Windows 安装包文件名。
pub fn canonical_installer_name(clean_version: &str) -> String {
    format!("ZhenxinHex-{clean_version}{SETUP_SUFFIX}")
}

/// 校验安装包文件名是否为安全的单段 Windows `.exe` 文件名。
pub fn is_safe_installer_name(name: &str) -> bool {
    if name.is_empty() || name != name.trim() {
        return false;
    }
    if name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*']) || name.contains("..") {
        return false;
    }
    if name.ends_with('.') || name.ends_with(' ') || name.chars().any(|c| c.is_control()) {
        return false;
    }
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    let upper_stem = stem.to_ascii_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved.contains(&upper_stem.as_str()) {
        return false;
    }
    name.to_ascii_lowercase().ends_with(".exe")
}

/// 校验 URL 是否为官方 `https://github.com/<repo>/releases/download/...` 下载地址。
pub fn is_official_release_download_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !matches!(url.port(), None | Some(443)) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let expected_prefix = format!("/{GITHUB_REPO}/releases/download/").to_ascii_lowercase();
    let path_lower = url.path().to_ascii_lowercase();
    path_lower.starts_with(&expected_prefix) && !url.path().contains("..")
}

/// 校验 URL 是否为官方 `https://github.com/<repo>/releases` 页面地址。
pub fn is_official_release_page_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !matches!(url.port(), None | Some(443)) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let path_lower = url.path().to_ascii_lowercase();
    let base = format!("/{GITHUB_REPO}/releases").to_ascii_lowercase();
    if url.path().contains("..") {
        return false;
    }
    path_lower == base
        || path_lower == format!("{base}/latest")
        || path_lower.starts_with(&format!("{base}/tag/"))
}

fn is_allowed_official_redirect_url(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !matches!(url.port(), None | Some(443)) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_lower = host.to_ascii_lowercase();
    host_lower == "github.com"
        || host_lower == "api.github.com"
        || host_lower == "githubusercontent.com"
        || host_lower.ends_with(".githubusercontent.com")
}

fn is_disallowed_redirect_host(url: &Url) -> bool {
    is_disallowed_mirror_url(url)
}

/// 纯 Rust FIPS 180-4 SHA-256 流式摘要计算器。
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..].copy_from_slice(&data[..need]);
            let block = self.buf;
            self.process_block(&block);
            data = &data[need..];
            self.buf_len = 0;
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.process_block(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..].fill(0);
            let block = self.buf;
            self.process_block(&block);
            self.buf.fill(0);
        } else {
            self.buf[self.buf_len..].fill(0);
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.process_block(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }

    fn process_block(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, &chunk) in w.iter_mut().take(16).zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k, &wi) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// 解析 `.sha256` 校验文本（兼容 `sha256sum` 格式与纯 64 位 hex，存在歧义或冲突时返回 `None`）。
pub fn parse_sha256_file(content: &str, expected_name: &str) -> Option<String> {
    let target = expected_name.trim().to_ascii_lowercase();
    let mut matched_named: Option<String> = None;
    let mut bare_candidate: Option<String> = None;
    let mut bare_conflict = false;
    let mut has_named_entry = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((hash, rest)) = line.split_once(char::is_whitespace) {
            has_named_entry = true;
            let hash = hash.trim();
            if !is_sha256_hex(hash) {
                continue;
            }
            let fname = rest
                .trim()
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if fname == target {
                let lower = hash.to_ascii_lowercase();
                if let Some(prev) = matched_named.as_deref() {
                    if prev != lower {
                        return None;
                    }
                } else {
                    matched_named = Some(lower);
                }
            }
        } else if is_sha256_hex(line) {
            let lower = line.to_ascii_lowercase();
            if let Some(prev) = bare_candidate.as_deref() {
                if prev != lower {
                    bare_conflict = true;
                }
            } else {
                bare_candidate = Some(lower);
            }
        }
    }
    if has_named_entry {
        matched_named
    } else if bare_conflict {
        None
    } else {
        bare_candidate
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn official_redirect_policy(max_hops: usize) -> Policy {
    Policy::custom(move |attempt| {
        if attempt.previous().len() >= max_hops {
            return attempt.error("官方更新重定向次数过多");
        }
        if !is_allowed_official_redirect_url(attempt.url()) {
            return attempt.error("已拦截非官方 GitHub 重定向目标");
        }
        attempt.follow()
    })
}

fn mirror_redirect_policy(max_hops: usize) -> Policy {
    Policy::custom(move |attempt| {
        if attempt.previous().len() >= max_hops {
            return attempt.error("镜像重定向次数过多");
        }
        if is_disallowed_redirect_host(attempt.url()) {
            return attempt.error("已拦截不安全的镜像重定向目标（协议非法或指向本地/私网地址）");
        }
        attempt.follow()
    })
}

fn validate_resolved_addrs(
    host: &str,
    addrs: &[std::net::SocketAddr],
) -> Result<(), std::io::Error> {
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("镜像域名未能解析到任何 IP 地址: {host}"),
        ));
    }
    if addrs.iter().any(|sa| is_disallowed_ip(sa.ip())) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("已拦截解析到非公网 IP 的加速域名: {host}"),
        ));
    }
    Ok(())
}

/// 镜像客户端专用 DNS 解析器：拒绝空解析或任何解析到回环/私网/链路本地等非公网 IP 的域名。
struct PublicOnlyDnsResolver;

impl Resolve for PublicOnlyDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let resolved: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            validate_resolved_addrs(&host, &resolved)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            let addrs: Addrs = Box::new(resolved.into_iter());
            Ok(addrs)
        })
    }
}

fn build_http_client(timeout_secs: u64, redirect: Policy) -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(Duration::from_secs(10))
        .redirect(redirect)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| format!("初始化更新 HTTP 客户端失败: {e}"))
}

fn build_mirror_http_client(timeout_secs: u64, redirect: Policy) -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(Duration::from_secs(10))
        .redirect(redirect)
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnlyDnsResolver))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| format!("初始化镜像更新 HTTP 客户端失败: {e}"))
}

fn truncate_notes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 1200 {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(1200).collect();
        format!("{head}...\n（完整更新说明请查看 GitHub Release）")
    }
}

fn extract_repo_release_tag(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.path().contains("..") {
        return None;
    }
    let marker = format!("/{GITHUB_REPO}/releases/tag/").to_ascii_lowercase();
    let path = parsed.path();
    let path_lower = path.to_ascii_lowercase();
    let idx = path_lower.find(&marker)?;
    let rest = &path[idx + marker.len()..];
    let (tag, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if tag.is_empty() || !tail.is_empty() {
        return None;
    }
    let decoded = urlencoding::decode(tag).ok()?.into_owned();
    if decoded.is_empty() || decoded.contains(['/', '\\', '?', '#']) {
        return None;
    }
    Some(decoded)
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 检查 GitHub Release 最新版本。
///
/// 优先直连官方 GitHub API；若直连失败且已配置加速节点，则回退经镜像重定向解析版本号，
/// 但重定向结果仅标记 `official_verified = false`，只做提醒而不开放应用内一键安装。
pub async fn check_latest_release(
    preset: GithubMirrorPreset,
    custom_url: &str,
) -> Result<UpdateCheckOutcome, String> {
    match check_via_api().await {
        Ok(outcome) => Ok(outcome),
        Err(api_err) => {
            if preset == GithubMirrorPreset::Direct {
                return Err(format!("{api_err}（可尝试在下方切换 GitHub 下载加速节点）"));
            }
            check_via_mirror_redirect(preset, custom_url)
                .await
                .map_err(|mirror_err| {
                    format!("GitHub API 检查失败（{api_err}），加速回退亦失败（{mirror_err}）")
                })
        }
    }
}

fn parse_release_from_dto(
    current_ver: &str,
    dto: GithubReleaseDto,
) -> Result<UpdateCheckOutcome, String> {
    let latest_ver = parse_semver_tag(&dto.tag_name)?;
    let current = parse_semver_tag(current_ver)?;
    let clean_version = latest_ver.to_string();
    if dto.draft || dto.prerelease || !latest_ver.pre.is_empty() {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: current.to_string(),
            note: Some(format!(
                "最新标签 v{clean_version} 为预发布或草稿版本，已跳过"
            )),
        });
    }
    if latest_ver.cmp_precedence(&current).is_le() {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: clean_version,
            note: None,
        });
    }

    let canonical_exe = canonical_installer_name(&clean_version);
    let canonical_sha = format!("{canonical_exe}.sha256");
    let html_url = if is_official_release_page_url(&dto.html_url) {
        dto.html_url
    } else {
        format!(
            "https://github.com/{GITHUB_REPO}/releases/tag/{}",
            dto.tag_name
        )
    };

    let installer = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&canonical_exe))
        .ok_or_else(|| {
            format!(
                "发现新版本 v{clean_version}，但未找到规范 Windows 安装包资产（{canonical_exe}）"
            )
        })?;
    if !is_safe_installer_name(&installer.name) {
        return Err(format!("安装包文件名不安全: {}", installer.name));
    }
    if !is_official_release_download_url(&installer.browser_download_url) {
        return Err("安装包下载地址不是官方 GitHub Release HTTPS 地址，已拒绝".to_string());
    }

    let sha_asset = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&canonical_sha))
        .filter(|a| is_official_release_download_url(&a.browser_download_url));
    let (sha256_url, official_verified, notes) = match sha_asset {
        Some(asset) => (
            Some(asset.browser_download_url.clone()),
            true,
            truncate_notes(&dto.body),
        ),
        None => {
            let base_notes = truncate_notes(&dto.body);
            let warn = "官方 Release 缺少同名 .sha256 校验文件，已禁止应用内一键安装，请前往 GitHub Release 手动核验后下载。";
            let merged = if base_notes.is_empty() {
                warn.to_string()
            } else {
                format!("{base_notes}\n\n[{warn}]")
            };
            (None, false, merged)
        }
    };

    Ok(UpdateCheckOutcome::Available(ReleaseInfo {
        version: clean_version,
        tag_name: dto.tag_name,
        notes,
        html_url,
        published_at: dto.published_at,
        installer_name: installer.name.clone(),
        installer_url: installer.browser_download_url.clone(),
        installer_size: installer.size,
        sha256_url,
        official_verified,
    }))
}

async fn check_via_api() -> Result<UpdateCheckOutcome, String> {
    let client = build_http_client(15, official_redirect_policy(5))?;
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "请求 GitHub Release API 超时".to_string()
            } else {
                format!("请求 GitHub Release API 失败: {e}")
            }
        })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("GitHub API 返回 HTTP {}", status.as_u16()));
    }
    let dto: GithubReleaseDto = resp
        .json()
        .await
        .map_err(|e| format!("解析 GitHub Release 响应失败: {e}"))?;
    parse_release_from_dto(CURRENT_VERSION, dto)
}

async fn check_via_mirror_redirect(
    preset: GithubMirrorPreset,
    custom_url: &str,
) -> Result<UpdateCheckOutcome, String> {
    let latest_url = format!("https://github.com/{GITHUB_REPO}/releases/latest");
    let mirrored_url = apply_github_mirror(&latest_url, preset, custom_url)?;
    let parsed_mirrored = Url::parse(&mirrored_url).map_err(|e| format!("加速地址无效: {e}"))?;
    if is_disallowed_redirect_host(&parsed_mirrored) {
        return Err("已拦截不安全的加速请求地址（仅允许公网 HTTPS）".to_string());
    }

    let no_redirect = build_mirror_http_client(15, Policy::none())?;
    let resp = no_redirect
        .get(&mirrored_url)
        .send()
        .await
        .map_err(|e| format!("加速地址请求失败: {e}"))?;
    let mut found_tag = None;
    if resp.status().is_redirection() {
        if let Some(loc) = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        {
            let resolved = parsed_mirrored
                .join(loc)
                .ok()
                .map(|u| u.to_string())
                .unwrap_or_else(|| loc.to_string());
            if let Ok(parsed_loc) = Url::parse(&resolved) {
                if !is_disallowed_redirect_host(&parsed_loc) {
                    found_tag = extract_repo_release_tag(&resolved);
                }
            }
        }
    }
    if found_tag.is_none() {
        let follow_client = build_mirror_http_client(15, mirror_redirect_policy(8))?;
        let head_resp = follow_client
            .head(&mirrored_url)
            .send()
            .await
            .map_err(|e| format!("加速重定向跟随失败: {e}"))?;
        if head_resp.status().is_success() || head_resp.status().is_redirection() {
            found_tag = extract_repo_release_tag(head_resp.url().as_str());
        }
    }
    let tag_name = found_tag.ok_or_else(|| "未能从加速响应中解析合法的仓库最新标签".to_string())?;
    let latest_ver = parse_semver_tag(&tag_name)?;
    let current = parse_semver_tag(CURRENT_VERSION)?;
    let clean_version = latest_ver.to_string();
    if !latest_ver.pre.is_empty() {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: current.to_string(),
            note: Some(format!("镜像探测到预发布标签 v{clean_version}，已跳过")),
        });
    }
    if latest_ver.cmp_precedence(&current).is_le() {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: clean_version,
            note: None,
        });
    }
    let installer_name = canonical_installer_name(&clean_version);
    let installer_url =
        format!("https://github.com/{GITHUB_REPO}/releases/download/{tag_name}/{installer_name}");
    let html_url = format!("https://github.com/{GITHUB_REPO}/releases/tag/{tag_name}");
    Ok(UpdateCheckOutcome::Available(ReleaseInfo {
        version: clean_version,
        tag_name,
        notes: "当前仅通过加速节点探测到新版本，无法直连 GitHub 官方核验校验和；请前往 GitHub Release 手动核验下载，或恢复官方直连后重新检查。"
            .to_string(),
        html_url,
        published_at: None,
        installer_name,
        installer_url,
        installer_size: None,
        sha256_url: None,
        official_verified: false,
    }))
}

/// 拉取官方 `.sha256` 校验文本（仅访问官方 HTTPS 渠道，不经第三方加速镜像；仍遵循系统代理配置）。
async fn fetch_official_sha256_text(sha_url: &str) -> Result<String, String> {
    if !is_official_release_download_url(sha_url) {
        return Err("校验文件地址不是官方 GitHub Release HTTPS 地址，已拒绝".to_string());
    }
    let client = build_http_client(20, official_redirect_policy(6))?;
    let mut resp = client
        .get(sha_url)
        .send()
        .await
        .map_err(|e| format!("直连官方拉取 SHA-256 校验文件失败: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "直连官方拉取 SHA-256 校验文件返回 HTTP {}",
            status.as_u16()
        ));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_SHA256_BYTES as u64)
    {
        return Err("SHA-256 校验文件体积异常，已拒绝".to_string());
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取官方 SHA-256 校验文件失败: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_SHA256_BYTES {
            return Err("SHA-256 校验文件体积异常，已拒绝".to_string());
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| format!("SHA-256 校验文件不是有效 UTF-8 文本: {e}"))
}

/// 流式下载安装包到更新暂存目录，并使用官方直连 `.sha256` 执行完整性校验。
///
/// - 第三方加速镜像仅用于传输安装包本体；镜像失败时自动回退直连官方下载地址。
/// - `.sha256` 校验文件始终强制直连官方 HTTPS，缺失或不匹配时一律拒绝安装。
pub async fn download_and_verify_installer(
    release: &ReleaseInfo,
    preset: GithubMirrorPreset,
    custom_url: &str,
    on_progress: impl Fn(u64, Option<u64>),
) -> Result<VerifiedInstaller, String> {
    if !release.official_verified {
        return Err(
            "该版本尚未通过官方 GitHub API 与 .sha256 校验资产核验，已禁止应用内下载安装"
                .to_string(),
        );
    }
    let expected_name = canonical_installer_name(&release.version);
    if !is_safe_installer_name(&release.installer_name)
        || !release.installer_name.eq_ignore_ascii_case(&expected_name)
    {
        return Err("安装包文件名不符合规范或存在安全风险，已取消下载".to_string());
    }
    if !is_official_release_download_url(&release.installer_url) {
        return Err("安装包官方下载地址无效，已取消下载".to_string());
    }
    let sha_url = release
        .sha256_url
        .as_deref()
        .filter(|u| is_official_release_download_url(u))
        .ok_or_else(|| "缺少合法的官方 .sha256 校验文件地址，已禁止安装".to_string())?;

    // 先直连官方拉取可信摘要，避免浪费流量下载无法验证的安装包。
    let sha_text = fetch_official_sha256_text(sha_url).await?;
    let expected_hex = parse_sha256_file(&sha_text, &release.installer_name)
        .ok_or_else(|| "官方 .sha256 校验文件格式无效或与安装包文件名不匹配".to_string())?;

    let dir = update_download_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("创建更新缓存目录失败: {e}"))?;
    let final_path = dir.join(&release.installer_name);
    let part_path = dir.join(format!(
        "{}.{}.{}.part",
        release.installer_name,
        std::process::id(),
        now_millis()
    ));
    let mut guard = TempFileGuard::new(part_path.clone());

    let (downloaded, actual_hex) = if preset == GithubMirrorPreset::Direct {
        let client = build_http_client(300, official_redirect_policy(10))?;
        download_and_verify_once(
            &client,
            &release.installer_url,
            "官方 HTTPS",
            &expected_hex,
            release.installer_size,
            &part_path,
            &on_progress,
        )
        .await?
    } else {
        let mirror_res = match apply_github_mirror(&release.installer_url, preset, custom_url) {
            Ok(mirrored_url) => match Url::parse(&mirrored_url) {
                Ok(parsed) if !is_disallowed_redirect_host(&parsed) => {
                    let client = build_mirror_http_client(300, mirror_redirect_policy(10))?;
                    download_and_verify_once(
                        &client,
                        &mirrored_url,
                        "加速镜像",
                        &expected_hex,
                        release.installer_size,
                        &part_path,
                        &on_progress,
                    )
                    .await
                }
                Ok(_) => Err("已拦截不安全的加速请求地址（仅允许公网 HTTPS）".to_string()),
                Err(e) => Err(format!("加速地址无效: {e}")),
            },
            Err(err) => Err(err),
        };
        match mirror_res {
            Ok(res) => res,
            Err(mirror_err) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                tracing::warn!("加速镜像下载或校验失败，回退官方 HTTPS 重下: {mirror_err}");
                let official_client = build_http_client(300, official_redirect_policy(10))?;
                download_and_verify_once(
                    &official_client,
                    &release.installer_url,
                    "官方 HTTPS 回退",
                    &expected_hex,
                    release.installer_size,
                    &part_path,
                    &on_progress,
                )
                .await
                .map_err(|direct_err| {
                    format!(
                        "加速镜像下载失败（{mirror_err}），回退官方 HTTPS 亦失败（{direct_err}）"
                    )
                })?
            }
        }
    };
    on_progress(downloaded, Some(downloaded));

    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| format!("替换更新安装包文件失败（原有文件已保留）: {e}"))?;
    guard.disarm();
    Ok(VerifiedInstaller {
        path: final_path,
        sha256: actual_hex,
    })
}

async fn download_and_verify_once(
    client: &Client,
    url: &str,
    source_label: &str,
    expected_hex: &str,
    hint_size: Option<u64>,
    part_path: &Path,
    on_progress: &impl Fn(u64, Option<u64>),
) -> Result<(u64, String), String> {
    let mut resp = send_installer_request(client, url, source_label).await?;
    if let Some(len) = resp.content_length() {
        if len > MAX_INSTALLER_BYTES {
            return Err(format!(
                "{source_label}安装包体积（{len} 字节）超过安全上限（{MAX_INSTALLER_BYTES} 字节），已中止"
            ));
        }
    }
    let total = resp
        .content_length()
        .or(hint_size)
        .filter(|&n| n <= MAX_INSTALLER_BYTES);
    let mut file = tokio::fs::File::create(part_path)
        .await
        .map_err(|e| format!("创建临时安装包文件失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0_u64;
    let mut last_emit = Instant::now();

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取{source_label}安装包数据流失败: {e}"))?
    {
        let next_size = downloaded.saturating_add(chunk.len() as u64);
        if next_size > MAX_INSTALLER_BYTES {
            return Err(format!(
                "{source_label}安装包下载体积超过安全上限（{MAX_INSTALLER_BYTES} 字节），已中止"
            ));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("写入临时安装包失败: {e}"))?;
        hasher.update(&chunk);
        downloaded = next_size;
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            on_progress(downloaded, total);
            last_emit = Instant::now();
        }
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新临时安装包缓冲失败: {e}"))?;
    drop(file);
    on_progress(downloaded, total);
    if downloaded == 0 {
        return Err(format!("{source_label}下载的安装包内容为空"));
    }

    let actual_hex = hasher.finalize_hex();
    if !actual_hex.eq_ignore_ascii_case(expected_hex) {
        return Err(format!(
            "安装包来自{source_label}，SHA-256 校验失败（期望 {expected_hex}，实际 {actual_hex}）"
        ));
    }
    Ok((downloaded, actual_hex))
}

async fn send_installer_request(
    client: &Client,
    url: &str,
    source_label: &str,
) -> Result<reqwest::Response, String> {
    let resp = client.get(url).send().await.map_err(|e| {
        if e.is_timeout() {
            format!("{source_label}下载安装包超时")
        } else {
            format!("{source_label}下载安装包失败: {e}")
        }
    })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "{source_label}下载安装包返回 HTTP {}",
            status.as_u16()
        ));
    }
    Ok(resp)
}

#[cfg(any(windows, test))]
fn normalize_win_dir(raw: &str) -> String {
    let s = raw.trim().trim_matches('"');
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    s.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

#[cfg(any(windows, test))]
fn match_install_location(exe_path: &Path, entries: &[(InstallScope, String)]) -> InstallKind {
    let Some(exe_dir) = exe_path.parent() else {
        return InstallKind::Portable {
            exe_path: exe_path.to_path_buf(),
        };
    };
    let norm_exe_dir = normalize_win_dir(&exe_dir.to_string_lossy());
    if !norm_exe_dir.is_empty() {
        let mut matched_scopes = Vec::new();
        for (scope, loc) in entries {
            if normalize_win_dir(loc) == norm_exe_dir && !matched_scopes.contains(scope) {
                matched_scopes.push(*scope);
            }
        }
        if matched_scopes.len() > 1 {
            return InstallKind::Ambiguous {
                exe_path: exe_path.to_path_buf(),
            };
        }
        if let Some(&scope) = matched_scopes.first() {
            return InstallKind::Installed {
                scope,
                install_dir: exe_dir.to_path_buf(),
                exe_path: exe_path.to_path_buf(),
            };
        }
    }
    InstallKind::Portable {
        exe_path: exe_path.to_path_buf(),
    }
}

#[cfg(windows)]
fn read_reg_install_location(
    root: winapi::shared::minwindef::HKEY,
    subkey: &str,
    wow64_flag: u32,
) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use winapi::shared::winerror::ERROR_SUCCESS;
    use winapi::um::processenv::ExpandEnvironmentStringsW;
    use winapi::um::winnt::{KEY_READ, REG_EXPAND_SZ, REG_SZ};
    use winapi::um::winreg::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};

    let subkey_w: Vec<u16> = OsStr::new(subkey).encode_wide().chain(Some(0)).collect();
    let value_w: Vec<u16> = OsStr::new("InstallLocation")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut hkey = ptr::null_mut();
    let open_rc =
        unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ | wow64_flag, &mut hkey) };
    if open_rc as u32 != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }
    let mut val_type: u32 = 0;
    let mut byte_len: u32 = 0;
    let probe_rc = unsafe {
        RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null_mut(),
            &mut val_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };
    if probe_rc as u32 != ERROR_SUCCESS
        || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
        || byte_len == 0
    {
        unsafe { RegCloseKey(hkey) };
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2) + 1];
    let mut actual_len = (buf.len() * 2) as u32;
    let read_rc = unsafe {
        RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null_mut(),
            &mut val_type,
            buf.as_mut_ptr() as *mut u8,
            &mut actual_len,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if read_rc as u32 != ERROR_SUCCESS {
        return None;
    }
    let unit_len = (actual_len as usize / 2).min(buf.len());
    buf.truncate(unit_len);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    if buf.is_empty() {
        return None;
    }
    let final_units = if val_type == REG_EXPAND_SZ {
        let mut src = buf.clone();
        src.push(0);
        let needed = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), ptr::null_mut(), 0) };
        if needed > 0 {
            let mut expanded = vec![0u16; needed as usize];
            let written =
                unsafe { ExpandEnvironmentStringsW(src.as_ptr(), expanded.as_mut_ptr(), needed) };
            if written > 0 && written <= needed {
                expanded.truncate(written as usize);
                while expanded.last() == Some(&0) {
                    expanded.pop();
                }
                expanded
            } else {
                buf
            }
        } else {
            buf
        }
    } else {
        buf
    };
    let val = String::from_utf16_lossy(&final_units).trim().to_string();
    (!val.is_empty()).then_some(val)
}

/// 检测当前进程是否位于 Inno Setup 安装目录中（宽字符注册表 API，冲突或未匹配则禁用一键覆盖）。
#[cfg(windows)]
pub fn detect_install_kind() -> InstallKind {
    use winapi::um::winnt::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    use winapi::um::winreg::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let exe_path = std::env::current_exe().unwrap_or_default();
    if exe_path.as_os_str().is_empty() {
        return InstallKind::Portable { exe_path };
    }
    let subkey =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{INNO_UNINSTALL_KEY}");
    let queries = [
        (
            InstallScope::CurrentUser,
            HKEY_CURRENT_USER,
            KEY_WOW64_64KEY,
        ),
        (
            InstallScope::CurrentUser,
            HKEY_CURRENT_USER,
            KEY_WOW64_32KEY,
        ),
        (InstallScope::AllUsers, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (InstallScope::AllUsers, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ];
    let mut entries = Vec::new();
    for (scope, root, flag) in queries {
        if let Some(val) = read_reg_install_location(root, &subkey, flag) {
            entries.push((scope, val));
        }
    }
    match_install_location(&exe_path, &entries)
}

#[cfg(not(windows))]
pub fn detect_install_kind() -> InstallKind {
    InstallKind::Portable {
        exe_path: std::env::current_exe().unwrap_or_default(),
    }
}

fn take_last_update_failure_at(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok();
    let _ = std::fs::remove_file(path);
    let text = raw?;
    let trimmed = text.trim_start_matches('\u{FEFF}').trim();
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if val.get("ok").and_then(|v| v.as_bool()).unwrap_or(true) {
        return None;
    }
    let stage = val
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let msg = val
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("未知错误");
    let log = val.get("logFile").and_then(|v| v.as_str()).unwrap_or("");
    if log.is_empty() {
        Some(format!("上次自动更新失败（{stage}）：{msg}"))
    } else {
        Some(format!("上次自动更新失败（{stage}）：{msg}（日志：{log}）"))
    }
}

/// 启动时读取并清除上一次覆盖安装留下的失败结果（若存在）。
pub fn take_last_update_failure() -> Option<String> {
    take_last_update_failure_at(&update_download_dir().join(UPDATE_RESULT_FILE))
}

/// 固定无插值 Windows 安装辅助脚本（所有路径与参数通过 UTF-8 JSON 文件传入）。
#[cfg(any(windows, test))]
const APPLY_UPDATE_SCRIPT: &str = concat!(
    "\u{FEFF}",
    "param([Parameter(Mandatory=$true)][string]$ConfigPath)\n",
    "$ErrorActionPreference = 'Stop'\n",
    "$script:logFile = $null\n",
    "$script:resultFile = $null\n",
    "function Write-UpdateLog([string]$msg) {\n",
    "    if (-not $script:logFile) { return }\n",
    "    try {\n",
    "        $line = '[' + (Get-Date -Format 'o') + '] ' + $msg + '\n'\n",
    "        [System.IO.File]::AppendAllText($script:logFile, $line, [System.Text.UTF8Encoding]::new($false))\n",
    "    } catch { }\n",
    "}\n",
    "function Write-UpdateResult([bool]$ok, [string]$stage, [string]$msg) {\n",
    "    if (-not $script:resultFile) { return }\n",
    "    try {\n",
    "        $obj = @{ ok = $ok; stage = $stage; message = $msg; logFile = [string]$script:logFile }\n",
    "        $json = $obj | ConvertTo-Json -Compress\n",
    "        [System.IO.File]::WriteAllText($script:resultFile, $json, [System.Text.UTF8Encoding]::new($false))\n",
    "    } catch { }\n",
    "}\n",
    "function Start-OldApp([object]$cfgObj) {\n",
    "    if ($cfgObj -and $cfgObj.expectedExe -and (Test-Path -LiteralPath ([string]$cfgObj.expectedExe))) {\n",
    "        try { Start-Process -FilePath ([string]$cfgObj.expectedExe) | Out-Null } catch { }\n",
    "    }\n",
    "}\n",
    "function Normalize-VerToken([string]$raw) {\n",
    "    if (-not $raw) { return '' }\n",
    "    $s = $raw.Trim() -replace '^[vV]', ''\n",
    "    $core = ($s -split '[+-]', 2)[0]\n",
    "    $parts = $core -split '\\.'\n",
    "    if ($parts.Count -eq 4 -and $parts[3] -eq '0') { $parts = $parts[0..2] }\n",
    "    return ($parts -join '.')\n",
    "}\n",
    "function Test-ExeVersion([string]$exePath, [string]$targetVer) {\n",
    "    try {\n",
    "        $vi = (Get-Item -LiteralPath $exePath).VersionInfo\n",
    "        $want = Normalize-VerToken $targetVer\n",
    "        if (-not $want) { return $false }\n",
    "        $pv = Normalize-VerToken $vi.ProductVersion\n",
    "        $fv = Normalize-VerToken $vi.FileVersion\n",
    "        return ($pv -eq $want) -or ($fv -eq $want)\n",
    "    } catch { return $false }\n",
    "}\n",
    "$cfg = $null\n",
    "$proc = $null\n",
    "$lockStream = $null\n",
    "$failed = $false\n",
    "try {\n",
    "    $raw = [System.IO.File]::ReadAllText($ConfigPath, [System.Text.Encoding]::UTF8)\n",
    "    $cfg = $raw | ConvertFrom-Json\n",
    "    $script:logFile = [string]$cfg.logFile\n",
    "    $script:resultFile = [string]$cfg.resultFile\n",
    "    $readyFile = [string]$cfg.readyFile\n",
    "    [System.IO.File]::WriteAllText($readyFile, 'ready', [System.Text.UTF8Encoding]::new($false))\n",
    "    $targetPid = [int]$cfg.pid\n",
    "    $deadline = (Get-Date).AddSeconds(30)\n",
    "    while ((Get-Date) -lt $deadline) {\n",
    "        if (-not (Get-Process -Id $targetPid -ErrorAction SilentlyContinue)) { break }\n",
    "        Start-Sleep -Milliseconds 120\n",
    "    }\n",
    "    if (Get-Process -Id $targetPid -ErrorAction SilentlyContinue) {\n",
    "        $failed = $true\n",
    "        Write-UpdateLog ('主进程未在 30 秒内退出，放弃安装 pid=' + $targetPid)\n",
    "        Write-UpdateResult $false 'wait_exit' ('主进程未在 30 秒内退出（pid=' + $targetPid + '）')\n",
    "        exit 3\n",
    "    }\n",
    "    $lockStream = [System.IO.File]::Open([string]$cfg.installerPath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)\n",
    "    $sha = [System.Security.Cryptography.SHA256]::Create()\n",
    "    try {\n",
    "        $hashBytes = $sha.ComputeHash($lockStream)\n",
    "        $actualHash = ([System.BitConverter]::ToString($hashBytes)).Replace('-', '').ToLowerInvariant()\n",
    "    } finally {\n",
    "        $sha.Dispose()\n",
    "    }\n",
    "    $expectedHash = ([string]$cfg.expectedSha256).Trim().ToLowerInvariant()\n",
    "    if (-not $expectedHash -or $actualHash -ne $expectedHash) {\n",
    "        $failed = $true\n",
    "        Write-UpdateLog ('执行前安装包 SHA-256 复核失败: expected=' + $expectedHash + ' actual=' + $actualHash)\n",
    "        Write-UpdateResult $false 'verify' '执行前安装包完整性复核失败（文件可能已被替换或损坏）'\n",
    "        $lockStream.Dispose(); $lockStream = $null\n",
    "        Start-OldApp $cfg\n",
    "        exit 4\n",
    "    }\n",
    "    $cleanDir = ([string]$cfg.installDir).TrimEnd('\\')\n",
    "    if ($cleanDir -match '^[A-Za-z]:$') { $cleanDir = $cleanDir + '\\' }\n",
    "    $dirArg = '/DIR=\"' + $cleanDir + '\"'\n",
    "    $argList = @('/SP-','/SILENT','/SUPPRESSMSGBOXES','/CLOSEAPPLICATIONS','/NORESTART',[string]$cfg.scopeArg,$dirArg)\n",
    "    $proc = Start-Process -FilePath ([string]$cfg.installerPath) -ArgumentList $argList -Wait -PassThru\n",
    "    if ($lockStream) { $lockStream.Dispose(); $lockStream = $null }\n",
    "    if (-not $proc -or $proc.ExitCode -ne 0) {\n",
    "        $failed = $true\n",
    "        $code = if ($proc) { $proc.ExitCode } else { 'null' }\n",
    "        Write-UpdateLog ('安装器返回非零退出码: ' + $code)\n",
    "        Write-UpdateResult $false 'installer' ('安装器返回非零退出码: ' + $code)\n",
    "        Start-OldApp $cfg\n",
    "        exit 1\n",
    "    }\n",
    "    if (Test-Path -LiteralPath ([string]$cfg.expectedExe)) {\n",
    "        if (-not (Test-ExeVersion ([string]$cfg.expectedExe) ([string]$cfg.targetVersion))) {\n",
    "            $failed = $true\n",
    "            Write-UpdateLog ('安装完成但可执行文件版本不匹配，期望 ' + [string]$cfg.targetVersion)\n",
    "            Write-UpdateResult $false 'version' ('安装完成但可执行文件版本不匹配，期望 v' + [string]$cfg.targetVersion)\n",
    "            Start-OldApp $cfg\n",
    "            exit 5\n",
    "        }\n",
    "        Start-Process -FilePath ([string]$cfg.expectedExe) | Out-Null\n",
    "    } else {\n",
    "        $failed = $true\n",
    "        Write-UpdateLog ('安装完成但未找到预期可执行文件: ' + [string]$cfg.expectedExe)\n",
    "        Write-UpdateResult $false 'missing' ('安装完成但未找到预期可执行文件: ' + [string]$cfg.expectedExe)\n",
    "        exit 5\n",
    "    }\n",
    "    if (-not $failed) {\n",
    "        if ($script:resultFile) { Remove-Item -LiteralPath $script:resultFile -Force -ErrorAction SilentlyContinue }\n",
    "        Remove-Item -LiteralPath $script:logFile -Force -ErrorAction SilentlyContinue\n",
    "    }\n",
    "} catch {\n",
    "    $failed = $true\n",
    "    Write-UpdateLog ('安装过程异常: ' + $_.Exception.Message)\n",
    "    Write-UpdateResult $false 'exception' $_.Exception.Message\n",
    "    if ($cfg -and -not $proc) { Start-OldApp $cfg }\n",
    "    exit 2\n",
    "} finally {\n",
    "    if ($lockStream) { try { $lockStream.Dispose() } catch { } }\n",
    "    if ($cfg -and $cfg.readyFile) { Remove-Item -LiteralPath ([string]$cfg.readyFile) -Force -ErrorAction SilentlyContinue }\n",
    "    Remove-Item -LiteralPath $ConfigPath -Force -ErrorAction SilentlyContinue\n",
    "    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\n",
    "}\n"
);

/// 通过固定无插值 PowerShell 脚本与 JSON 任务文件启动静默覆盖安装。
///
/// 主进程仅在收到辅助脚本写入的就绪握手文件后才返回 `Ok(())` 以允许退出；
/// 若握手超时或启动失败，则清理临时文件并返回错误，不会退出主程序。
#[cfg(windows)]
pub fn launch_installer_and_prepare_exit(
    installer_path: &Path,
    expected_sha256: &str,
    target_version: &str,
    install_kind: &InstallKind,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let InstallKind::Installed {
        scope,
        install_dir,
        exe_path,
    } = install_kind
    else {
        return Err(install_kind
            .block_reason()
            .unwrap_or("当前安装形态不支持应用内一键覆盖安装")
            .to_string());
    };
    let expected_hash = expected_sha256.trim().to_ascii_lowercase();
    if !is_sha256_hex(&expected_hash) {
        return Err("缺少合法的安装包 SHA-256 校验值，已取消启动安装器".to_string());
    }
    let clean_target_ver = normalize_version(target_version);
    if clean_target_ver.is_empty() {
        return Err("缺少目标版本号，已取消启动安装器".to_string());
    }
    if !installer_path.is_file() {
        return Err("安装包文件不存在，请重新下载".to_string());
    }
    let dir = update_download_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新脚本目录失败: {e}"))?;
    let pid = std::process::id();
    let stamp = now_millis();
    let script_path = dir.join(format!("apply-update-{pid}-{stamp}.ps1"));
    let job_path = dir.join(format!("update-job-{pid}-{stamp}.json"));
    let ready_path = dir.join(format!("update-ready-{pid}-{stamp}.flag"));
    let log_path = dir.join(format!("update-install-{pid}-{stamp}.log"));
    let result_path = dir.join(UPDATE_RESULT_FILE);
    let _ = std::fs::remove_file(&result_path);

    let payload = json!({
        "pid": pid,
        "installerPath": installer_path.to_string_lossy().to_string(),
        "expectedSha256": expected_hash,
        "targetVersion": clean_target_ver,
        "installDir": install_dir.to_string_lossy().to_string(),
        "scopeArg": scope.inno_arg(),
        "expectedExe": exe_path.to_string_lossy().to_string(),
        "readyFile": ready_path.to_string_lossy().to_string(),
        "logFile": log_path.to_string_lossy().to_string(),
        "resultFile": result_path.to_string_lossy().to_string(),
    });
    let job_bytes =
        serde_json::to_vec(&payload).map_err(|e| format!("序列化更新任务参数失败: {e}"))?;

    let _ = std::fs::remove_file(&ready_path);
    std::fs::write(&script_path, APPLY_UPDATE_SCRIPT.as_bytes())
        .map_err(|e| format!("写入自动更新脚本失败: {e}"))?;
    if let Err(e) = std::fs::write(&job_path, job_bytes) {
        let _ = std::fs::remove_file(&script_path);
        return Err(format!("写入自动更新任务参数失败: {e}"));
    }

    let mut child = match Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .arg("-ConfigPath")
        .arg(&job_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&script_path);
            let _ = std::fs::remove_file(&job_path);
            return Err(format!("启动自动更新安装脚本失败: {e}"));
        }
    };

    let start = Instant::now();
    while start.elapsed() < HANDSHAKE_TIMEOUT {
        if ready_path.is_file() {
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = std::fs::remove_file(&script_path);
                let _ = std::fs::remove_file(&job_path);
                let _ = std::fs::remove_file(&ready_path);
                return Err(format!(
                    "更新安装辅助脚本提前退出（状态: {status}），日志路径: {}",
                    log_path.display()
                ));
            }
            Ok(None) => std::thread::sleep(HANDSHAKE_POLL),
            Err(e) => {
                let _ = std::fs::remove_file(&script_path);
                let _ = std::fs::remove_file(&job_path);
                return Err(format!("检查更新安装辅助脚本状态失败: {e}"));
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&script_path);
    let _ = std::fs::remove_file(&job_path);
    let _ = std::fs::remove_file(&ready_path);
    Err("等待更新安装辅助脚本就绪超时，已取消退出以避免客户端静默关闭".to_string())
}

/// 非 Windows 平台占位实现。
#[cfg(not(windows))]
pub fn launch_installer_and_prepare_exit(
    _installer_path: &Path,
    _expected_sha256: &str,
    _target_version: &str,
    _install_kind: &InstallKind,
) -> Result<(), String> {
    Err("一键安装更新仅支持 Windows 平台".to_string())
}

/// 使用系统默认浏览器打开官方 GitHub Release 页面（严格校验白名单 URL）。
pub fn open_release_page(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let canonical = if is_official_release_page_url(trimmed) {
        Url::parse(trimmed)
            .map(|u| u.to_string())
            .map_err(|e| format!("Release 页面地址无效: {e}"))?
    } else {
        return Err("仅允许打开官方 GitHub Release 页面".to_string());
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &canonical])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = canonical;
        Err("当前平台暂不支持自动打开 Release 页面".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::validate_github_mirror_custom;

    #[test]
    fn semver_comparison_handles_prefixes_prerelease_and_strict_rules() {
        assert!(is_newer_version("0.1.0", "0.1.1").unwrap());
        assert!(is_newer_version("v0.1.0", "v0.2.0").unwrap());
        assert!(is_newer_version("V0.1.0", "1.0.0").unwrap());
        assert!(!is_newer_version("0.2.0", "0.1.9").unwrap());
        assert!(!is_newer_version("v0.1.0", "0.1.0").unwrap());
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0").unwrap());
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0-rc.2").unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1").unwrap());
        // 保留预发布标识符 ASCII 大小写顺序（'Z' < 'a'），忽略合法构建元数据。
        assert!(is_newer_version("0.2.0-Z", "0.2.0-a").unwrap());
        assert!(!is_newer_version("0.2.0+build.1", "0.2.0+build.2").unwrap());
        // 拒绝前导零、双 v 前缀与非法标签。
        assert!(parse_semver_tag("0.01.0").is_err());
        assert!(parse_semver_tag("vv0.2.0").is_err());
        assert!(parse_semver_tag("0.2.0+bad_meta").is_err());
        assert!(is_newer_version("0.1.0", "invalid").is_err());
    }

    #[test]
    fn github_mirror_formatting_and_validation() {
        let target = "https://github.com/JxQg/ZhenxinHex/releases/download/v0.2.0/ZhenxinHex-0.2.0-windows-x64-setup.exe";
        assert_eq!(
            apply_github_mirror(target, GithubMirrorPreset::Direct, "").unwrap(),
            target
        );
        assert_eq!(
            apply_github_mirror(target, GithubMirrorPreset::GhProxyCom, "").unwrap(),
            format!("https://gh-proxy.com/{target}")
        );
        assert_eq!(
            apply_github_mirror(target, GithubMirrorPreset::GhFastTop, "").unwrap(),
            format!("https://ghfast.top/{target}")
        );
        assert_eq!(
            apply_github_mirror(target, GithubMirrorPreset::GhProxyNet, "").unwrap(),
            format!("https://ghproxy.net/{target}")
        );
        assert_eq!(
            apply_github_mirror(target, GithubMirrorPreset::Custom, "https://m.example.com")
                .unwrap(),
            format!("https://m.example.com/{target}")
        );
        let encoded_target = urlencoding::encode(target);
        assert_eq!(
            apply_github_mirror(
                target,
                GithubMirrorPreset::Custom,
                "https://m.example.com/proxy?u={url}"
            )
            .unwrap(),
            format!("https://m.example.com/proxy?u={encoded_target}")
        );
        assert!(validate_github_mirror_custom("").is_err());
        assert!(validate_github_mirror_custom("ftp://bad.host").is_err());
        assert!(validate_github_mirror_custom("http://m.example.com/").is_err());
        assert!(validate_github_mirror_custom("https://user:pass@m.example.com/").is_err());
        assert!(validate_github_mirror_custom("https://localhost/").is_err());
        assert!(validate_github_mirror_custom("https://127.0.0.1/").is_err());
        assert!(validate_github_mirror_custom("https://10.0.0.1/").is_err());
        assert!(validate_github_mirror_custom("https://192.168.1.1/").is_err());
        assert!(validate_github_mirror_custom("https://[::1]/").is_err());
        assert!(validate_github_mirror_custom("https://").is_err());
        assert!(validate_github_mirror_custom("https://bad host/p").is_err());
        assert!(validate_github_mirror_custom("https://{url}/path").is_err());
        assert!(validate_github_mirror_custom("https://m.example.com/?a={url}&b={url}").is_err());
        assert!(validate_github_mirror_custom("https://m.example.com/p?raw=1").is_err());
        assert!(
            apply_github_mirror("http://github.com/a", GithubMirrorPreset::Direct, "").is_err()
        );
    }

    #[test]
    fn official_urls_and_redirect_guards_work() {
        let ok_dl = "https://github.com/JxQg/ZhenxinHex/releases/download/v0.2.0/ZhenxinHex-0.2.0-windows-x64-setup.exe";
        assert!(is_official_release_download_url(ok_dl));
        assert!(!is_official_release_download_url(
            "https://evil.example/JxQg/ZhenxinHex/releases/download/v0.2.0/a.exe"
        ));
        assert!(!is_official_release_download_url(
            "http://github.com/JxQg/ZhenxinHex/releases/download/v0.2.0/a.exe"
        ));
        assert!(!is_official_release_download_url(
            "https://github.com/JxQg/ZhenxinHex/releases/download/../a.exe"
        ));

        assert!(is_official_release_page_url(
            "https://github.com/JxQg/ZhenxinHex/releases/tag/v0.2.0"
        ));
        assert!(!is_official_release_page_url(
            "https://evil.example/JxQg/ZhenxinHex/releases/tag/v0.2.0"
        ));
        assert_eq!(
            extract_repo_release_tag(
                "https://gh-proxy.com/https://github.com/JxQg/ZhenxinHex/releases/tag/v0.2.0"
            )
            .as_deref(),
            Some("v0.2.0")
        );
        assert!(
            extract_repo_release_tag("https://evil.example/other/repo/releases/tag/v9.9.9")
                .is_none()
        );

        assert!(is_allowed_official_redirect_url(
            &Url::parse("https://release-assets.githubusercontent.com/a").unwrap()
        ));
        assert!(!is_allowed_official_redirect_url(
            &Url::parse("http://github.com/a").unwrap()
        ));
        assert!(!is_allowed_official_redirect_url(
            &Url::parse("https://evil.example/a").unwrap()
        ));

        assert!(is_disallowed_redirect_host(
            &Url::parse("http://m.example.com/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://user@m.example.com/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://127.0.0.1:8080/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://10.0.0.5/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://localhost./x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://localhost/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://198.18.0.1/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://192.0.0.1/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://240.0.0.1/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://[2001:db8::1]/x").unwrap()
        ));
        assert!(is_disallowed_redirect_host(
            &Url::parse("https://[64:ff9b::1]/x").unwrap()
        ));
        assert!(!is_disallowed_redirect_host(
            &Url::parse("https://gh-proxy.com/x").unwrap()
        ));
        assert!(validate_resolved_addrs("mirror.example", &[]).is_err());
        let mixed = [
            std::net::SocketAddr::from(([1, 1, 1, 1], 443)),
            std::net::SocketAddr::from(([10, 0, 0, 2], 443)),
        ];
        assert!(validate_resolved_addrs("mirror.example", &mixed).is_err());
        let public_only = [std::net::SocketAddr::from(([1, 1, 1, 1], 443))];
        assert!(validate_resolved_addrs("mirror.example", &public_only).is_ok());
    }

    #[test]
    fn release_dto_requires_canonical_assets_and_sha256() {
        let exe = "ZhenxinHex-0.3.0-windows-x64-setup.exe";
        let sha = format!("{exe}.sha256");
        let exe_url = format!("https://github.com/JxQg/ZhenxinHex/releases/download/v0.3.0/{exe}");
        let sha_url = format!("{exe_url}.sha256");

        let dto_ok = GithubReleaseDto {
            tag_name: "v0.3.0".into(),
            body: "更新说明".into(),
            html_url: "https://github.com/JxQg/ZhenxinHex/releases/tag/v0.3.0".into(),
            published_at: None,
            draft: false,
            prerelease: false,
            assets: vec![
                GithubAssetDto {
                    name: exe.into(),
                    browser_download_url: exe_url.clone(),
                    size: Some(123),
                },
                GithubAssetDto {
                    name: sha.clone(),
                    browser_download_url: sha_url.clone(),
                    size: Some(90),
                },
            ],
        };
        match parse_release_from_dto("0.2.0", dto_ok).unwrap() {
            UpdateCheckOutcome::Available(r) => {
                assert!(r.official_verified);
                assert_eq!(r.sha256_url.as_deref(), Some(sha_url.as_str()));
            }
            _ => panic!("expected Available"),
        }

        let dto_no_sha = GithubReleaseDto {
            tag_name: "v0.3.0".into(),
            body: String::new(),
            html_url: String::new(),
            published_at: None,
            draft: false,
            prerelease: false,
            assets: vec![GithubAssetDto {
                name: exe.into(),
                browser_download_url: exe_url,
                size: Some(123),
            }],
        };
        match parse_release_from_dto("0.2.0", dto_no_sha).unwrap() {
            UpdateCheckOutcome::Available(r) => {
                assert!(!r.official_verified);
                assert!(r.sha256_url.is_none());
            }
            _ => panic!("expected Available without sha256"),
        }

        let dto_wrong_name = GithubReleaseDto {
            tag_name: "v0.3.0".into(),
            body: String::new(),
            html_url: String::new(),
            published_at: None,
            draft: false,
            prerelease: false,
            assets: vec![GithubAssetDto {
                name: "ZhenxinHex-0.9.9-windows-x64-setup.exe".into(),
                browser_download_url: "https://github.com/JxQg/ZhenxinHex/releases/download/v0.3.0/ZhenxinHex-0.9.9-windows-x64-setup.exe".into(),
                size: Some(123),
            }],
        };
        assert!(parse_release_from_dto("0.2.0", dto_wrong_name).is_err());
    }

    #[test]
    fn sha256_matches_nist_test_vectors() {
        let empty = Sha256::new().finalize_hex();
        assert_eq!(
            empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(
            h.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let payload = [b'a'; 1000];
        let mut stream = Sha256::new();
        for chunk in payload.chunks(37) {
            stream.update(chunk);
        }
        assert_eq!(
            stream.finalize_hex(),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }

    #[test]
    fn sha256_file_parsing_and_safe_filename_check() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let line = format!("{hash}  ZhenxinHex-0.2.0-windows-x64-setup.exe\n");
        assert_eq!(
            parse_sha256_file(&line, "ZhenxinHex-0.2.0-windows-x64-setup.exe").as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_file(&hash.to_ascii_uppercase(), "any.exe").as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_file(
                &format!("{hash}  other.exe\n"),
                "ZhenxinHex-0.2.0-windows-x64-setup.exe"
            ),
            None
        );
        assert_eq!(
            parse_sha256_file(
                "not-a-hash  ZhenxinHex-0.2.0-windows-x64-setup.exe",
                "ZhenxinHex-0.2.0-windows-x64-setup.exe"
            ),
            None
        );
        let other_hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            parse_sha256_file(
                &format!(
                    "{hash}  ZhenxinHex-0.2.0-windows-x64-setup.exe\n{other_hash}  ZhenxinHex-0.2.0-windows-x64-setup.exe\n"
                ),
                "ZhenxinHex-0.2.0-windows-x64-setup.exe"
            ),
            None
        );
        assert_eq!(
            parse_sha256_file(&format!("{hash}\n{other_hash}\n"), "any.exe"),
            None
        );
        assert_eq!(
            parse_sha256_file(
                &format!(
                    "{hash}  ZhenxinHex-0.2.0-windows-x64-setup.exe\n{hash}  ZhenxinHex-0.2.0-windows-x64-setup.exe\n"
                ),
                "ZhenxinHex-0.2.0-windows-x64-setup.exe"
            )
            .as_deref(),
            Some(hash)
        );
        assert!(is_safe_installer_name(
            "ZhenxinHex-0.2.0-windows-x64-setup.exe"
        ));
        assert!(!is_safe_installer_name("../evil.exe"));
        assert!(!is_safe_installer_name("sub/evil.exe"));
        assert!(!is_safe_installer_name("CON.exe"));
        assert!(!is_safe_installer_name("ZhenxinHex-0.2.0-windows-x64.zip"));
    }

    #[test]
    fn install_kind_matches_normalized_dir_and_distinguishes_portable() {
        let installed_exe =
            Path::new(r"C:\Users\Alice’s\AppData\Local\Programs\ZhenxinHex\ZhenxinHex.exe");
        let entries = vec![(
            InstallScope::CurrentUser,
            r"C:\Users\Alice’s\AppData\Local\Programs\ZhenxinHex\".to_string(),
        )];
        match match_install_location(installed_exe, &entries) {
            InstallKind::Installed { scope, .. } => assert_eq!(scope, InstallScope::CurrentUser),
            _ => panic!("expected Installed"),
        }
        let ambiguous_entries = vec![
            (
                InstallScope::CurrentUser,
                r"C:\Users\Alice’s\AppData\Local\Programs\ZhenxinHex\".to_string(),
            ),
            (
                InstallScope::AllUsers,
                r"C:\Users\Alice’s\AppData\Local\Programs\ZhenxinHex".to_string(),
            ),
        ];
        match match_install_location(installed_exe, &ambiguous_entries) {
            InstallKind::Ambiguous { .. } => {}
            _ => panic!("expected Ambiguous"),
        }
        assert!(InstallKind::Ambiguous {
            exe_path: installed_exe.to_path_buf()
        }
        .block_reason()
        .is_some());
        let portable_exe = Path::new(r"D:\Portable\ZhenxinHex\ZhenxinHex.exe");
        match match_install_location(portable_exe, &entries) {
            InstallKind::Portable { .. } => {}
            _ => panic!("expected Portable"),
        }
        assert!(APPLY_UPDATE_SCRIPT.starts_with('\u{FEFF}'));
        assert!(
            APPLY_UPDATE_SCRIPT.contains("param([Parameter(Mandatory=$true)][string]$ConfigPath)")
        );
        assert!(APPLY_UPDATE_SCRIPT.contains("FileShare]::Read"));
        assert!(APPLY_UPDATE_SCRIPT.contains("expectedSha256"));
        assert!(APPLY_UPDATE_SCRIPT.contains("Test-ExeVersion"));
        assert!(APPLY_UPDATE_SCRIPT.contains("Write-UpdateResult"));

        let tmp = std::env::temp_dir().join(format!(
            "zhenxin-upd-result-{}-{}.json",
            std::process::id(),
            now_millis()
        ));
        std::fs::write(
            &tmp,
            r#"{"ok":false,"stage":"verify","message":"hash mismatch","logFile":"C:\\a.log"}"#,
        )
        .unwrap();
        let msg = take_last_update_failure_at(&tmp).expect("should read failure");
        assert!(msg.contains("verify") && msg.contains("hash mismatch"));
        assert!(!tmp.exists());
        assert!(take_last_update_failure_at(&tmp).is_none());
    }
}
