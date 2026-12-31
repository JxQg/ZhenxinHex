//! 客户端本地配置与离线名单快照持久化。
//!
//! 配置文件默认保存在 `%APPDATA%\ZhenxinHex\config.json`（非 Windows 使用 `dirs::config_dir()`），
//! 离线名单快照保存在同目录 `roster-cache.json`，以便未联网或服务器暂不可达时仍可查看名单和手动选人。

use serde::{Deserialize, Serialize};
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use url::{Host, Url};
use zhenxin_core::RosterResponse;

const APP_DIR_NAME: &str = "ZhenxinHex";
const CONFIG_FILE_NAME: &str = "config.json";
const ROSTER_CACHE_FILE_NAME: &str = "roster-cache.json";

pub const DEFAULT_RAIL_WIDTH: f32 = 236.0;
pub const MIN_RAIL_WIDTH: f32 = 188.0;
pub const MAX_RAIL_WIDTH: f32 = 360.0;
pub const DEFAULT_DOCK_WIDTH: f32 = 268.0;
pub const MIN_DOCK_WIDTH: f32 = 220.0;
pub const MAX_DOCK_WIDTH: f32 = 480.0;
pub const MIN_MAIN_STAGE_WIDTH: f32 = 420.0;

/// 界面主题偏好（支持跟随系统、深色、浅色）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    /// 跟随操作系统深浅模式自动切换。
    System,
    #[default]
    Dark,
    Light,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// 根据当前窗口/系统外观解析实际是否为深色模式。
    pub fn resolve_dark(self, appearance: gpui::WindowAppearance) -> bool {
        match self {
            Self::System => matches!(
                appearance,
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            ),
            Self::Dark => true,
            Self::Light => false,
        }
    }

    /// 循环切换主题偏好：跟随系统 -> 浅色 -> 深色 -> 跟随系统。
    pub fn cycled(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

/// 按钮与交互强调主题色预设（深浅底色保持不变）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    /// 默认：浅色模式为战斗灰，深色模式为象牙白。
    #[default]
    Default,
    /// 海克斯金。
    HextechGold,
    /// 科技蓝。
    TechBlue,
    /// 翡翠绿。
    Emerald,
    /// 赤红。
    Crimson,
    /// 紫罗兰。
    Violet,
}

impl AccentPreset {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::HextechGold,
        Self::TechBlue,
        Self::Emerald,
        Self::Crimson,
        Self::Violet,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "战斗灰 / 象牙白",
            Self::HextechGold => "海克斯金",
            Self::TechBlue => "科技蓝",
            Self::Emerald => "翡翠绿",
            Self::Crimson => "赤红",
            Self::Violet => "紫罗兰",
        }
    }
}

/// 界面展示密度模式（默认舒适：字号大、间距松弛）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiDensity {
    #[default]
    Comfortable,
    Compact,
}

impl UiDensity {
    pub fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "舒适",
            Self::Compact => "紧凑",
        }
    }
}

/// GitHub Release 下载加速节点预设。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubMirrorPreset {
    /// 旧版本的默认值 direct 迁移到自动；用户新选的仅直连独立持久化。
    #[default]
    #[serde(alias = "direct")]
    Auto,
    #[serde(rename = "direct_only")]
    Direct,
    /// 公开加速节点：gh-proxy.com。
    GhProxyCom,
    /// 公开加速节点：ghfast.top。
    GhFastTop,
    /// 公开加速节点：ghproxy.net。
    GhProxyNet,
    /// 用户自定义加速前缀或 `{url}` 模板。
    Custom,
}

impl GithubMirrorPreset {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Direct,
        Self::GhProxyCom,
        Self::GhFastTop,
        Self::GhProxyNet,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动选择（推荐）",
            Self::Direct => "仅直连",
            Self::GhProxyCom => "gh-proxy.com",
            Self::GhFastTop => "ghfast.top",
            Self::GhProxyNet => "ghproxy.net",
            Self::Custom => "自定义",
        }
    }

    pub fn base_url(self) -> Option<&'static str> {
        match self {
            Self::Auto | Self::Direct => None,
            Self::GhProxyCom => Some("https://gh-proxy.com/"),
            Self::GhFastTop => Some("https://ghfast.top/"),
            Self::GhProxyNet => Some("https://ghproxy.net/"),
            Self::Custom => None,
        }
    }

    /// 所有请求都先走官方。显式指定的节点不再向其他第三方回退。
    pub fn fallbacks(self) -> Vec<Self> {
        match self {
            Self::Auto => vec![Self::GhProxyCom, Self::GhFastTop, Self::GhProxyNet],
            Self::Direct => vec![],
            mirror => vec![mirror],
        }
    }
}

/// 判断 IP 是否属于回环、私网、链路本地、保留或非公网单播地址。
pub fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 192 && o[1] == 88 && o[2] == 99)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || o[0] >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)
                || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0)
                || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0])
                || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001)
        }
    }
}

/// 判断 GitHub 镜像 URL 是否不安全（仅放行无 userinfo 的公网 HTTPS 地址）。
pub fn is_disallowed_mirror_url(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return true;
    }
    match url.host() {
        Some(Host::Domain(d)) => {
            let lower = d.trim_end_matches('.').to_ascii_lowercase();
            lower.is_empty()
                || lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
        }
        Some(Host::Ipv4(v4)) => is_disallowed_ip(IpAddr::V4(v4)),
        Some(Host::Ipv6(v6)) => is_disallowed_ip(IpAddr::V6(v6)),
        None => true,
    }
}

/// 校验并规范化自定义 GitHub 加速地址（仅允许公网 HTTPS，支持前缀或含单个 `{url}` 占位符的模板）。
pub fn validate_github_mirror_custom(custom: &str) -> Result<String, String> {
    let trimmed = custom.trim();
    if trimmed.is_empty() {
        return Err("已选择自定义加速地址，但未填写有效 URL".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("自定义加速地址不能包含空白或控制字符".to_string());
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("自定义加速地址须以 https:// 开头".to_string());
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err("自定义加速地址仅支持 https://（已禁用明文 http://）".to_string());
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("自定义加速地址缺少有效主机名".to_string());
    }
    let placeholder_count = trimmed.matches("{url}").count();
    if placeholder_count > 1 {
        return Err("自定义加速模板最多只能包含一个 {url} 占位符".to_string());
    }
    if placeholder_count == 1 {
        if authority.contains("{url}") {
            return Err("{url} 占位符不能位于协议或主机名位置".to_string());
        }
        let idx = trimmed.find("{url}").unwrap_or(0);
        if let Some(frag_idx) = trimmed.find('#') {
            if idx > frag_idx {
                return Err("{url} 占位符不能位于 URL 片段（#）之后".to_string());
            }
        }
        let sample = trimmed.replace("{url}", "https%3A%2F%2Fgithub.com%2FJxQg%2FZhenxinHex");
        let parsed = Url::parse(&sample).map_err(|e| format!("自定义加速模板格式无效: {e}"))?;
        if is_disallowed_mirror_url(&parsed) {
            return Err(
                "自定义加速模板须为公网 HTTPS 地址，且不能包含账号信息或本地/私网地址".to_string(),
            );
        }
        return Ok(trimmed.to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("自定义加速地址格式无效: {e}"))?;
    if is_disallowed_mirror_url(&parsed) {
        return Err(
            "自定义加速地址须为公网 HTTPS 地址，且不能包含账号信息或本地/私网地址".to_string(),
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("含查询参数或片段的加速地址请使用 {url} 占位符模板".to_string());
    }
    Ok(format!("{}/", trimmed.trim_end_matches('/')))
}

/// 根据所选 GitHub 下载加速配置转换目标 URL（支持前缀拼接与 `{url}` 模板）。
pub fn apply_github_mirror(
    target_url: &str,
    preset: GithubMirrorPreset,
    custom: &str,
) -> Result<String, String> {
    let target = target_url.trim();
    if target.is_empty() {
        return Err("目标下载地址为空".to_string());
    }
    if target.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("目标下载地址包含非法空白或控制字符".to_string());
    }
    let parsed_target = Url::parse(target).map_err(|e| format!("目标下载地址无效: {e}"))?;
    if parsed_target.scheme() != "https" || parsed_target.host_str().is_none_or(str::is_empty) {
        return Err("目标下载地址必须为合法的 HTTPS URL".to_string());
    }
    let combined = match preset {
        GithubMirrorPreset::Auto | GithubMirrorPreset::Direct => return Ok(target.to_string()),
        GithubMirrorPreset::Custom => {
            let normalized = validate_github_mirror_custom(custom)?;
            if let Some(placeholder_idx) = normalized.find("{url}") {
                let in_query = normalized
                    .find('?')
                    .is_some_and(|q_idx| placeholder_idx > q_idx);
                if in_query {
                    let encoded = urlencoding::encode(target);
                    normalized.replace("{url}", &encoded)
                } else {
                    normalized.replace("{url}", target)
                }
            } else {
                format!("{normalized}{target}")
            }
        }
        _ => {
            let base = preset.base_url().unwrap_or("");
            format!("{base}{target}")
        }
    };
    let parsed_out = Url::parse(&combined).map_err(|e| format!("生成的加速地址无效: {e}"))?;
    if is_disallowed_mirror_url(&parsed_out) {
        return Err("生成的加速地址不安全（仅允许公网 HTTPS 地址）".to_string());
    }
    Ok(combined)
}

/// ZhenxinHex 客户端持久化配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    /// 自建服务端基础地址，例如 `http://127.0.0.1:8787`。
    pub server_url: String,
    /// 访问令牌（Member 或 Admin Token）。
    pub api_token: String,
    /// 管理员服务器密钥（经服务端校验通过后才展示管理模块）。
    #[serde(default)]
    pub admin_token: String,
    /// 界面主题（默认深色）。
    pub theme: ThemePreference,
    /// 按钮与强调主题色预设（默认浅色战斗灰 / 深色象牙白）。
    #[serde(default)]
    pub accent: AccentPreset,
    /// 界面展示密度（默认舒适）。
    #[serde(default)]
    pub density: UiDensity,
    /// 是否在连接客户端、切号及对局结束时自动增量上传对局。
    pub auto_sync: bool,
    pub auto_publish_room: bool,
    pub auto_balance: bool,
    pub show_team_overlay: bool,
    pub show_postgame: bool,
    pub queue_notifications: bool,
    /// 关闭主窗口时是否最小化到系统托盘（否则直接退出）。
    pub minimize_to_tray: bool,
    /// 上传对局时携带的上传者备注名（留空则由客户端自动填入当前召唤师名）。
    pub uploader_name: String,
    /// 左侧服务器玩家列表栏宽度（px）。
    #[serde(default = "default_rail_width")]
    pub rail_width: f32,
    /// 右侧联动抽屉宽度（px）。
    #[serde(default = "default_dock_width")]
    pub dock_width: f32,
    /// 启动时是否自动检查 GitHub Release 新版本（仅提醒，不自动下载或安装）。
    #[serde(default = "default_auto_check_update")]
    pub auto_check_update: bool,
    /// GitHub Release 下载加速预设。
    #[serde(default)]
    pub github_mirror: GithubMirrorPreset,
    /// 自定义 GitHub 加速地址（支持前缀或 `{url}` 占位符）。
    #[serde(default)]
    pub github_mirror_custom_url: String,
}

fn default_auto_check_update() -> bool {
    true
}

fn default_rail_width() -> f32 {
    DEFAULT_RAIL_WIDTH
}

fn default_dock_width() -> f32 {
    DEFAULT_DOCK_WIDTH
}

fn clamp_width(val: f32, default: f32, min: f32, max: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:8787".to_string(),
            api_token: String::new(),
            admin_token: String::new(),
            theme: ThemePreference::Dark,
            accent: AccentPreset::Default,
            density: UiDensity::Comfortable,
            auto_sync: true,
            auto_publish_room: true,
            auto_balance: true,
            show_team_overlay: true,
            show_postgame: true,
            queue_notifications: true,
            minimize_to_tray: true,
            uploader_name: String::new(),
            rail_width: DEFAULT_RAIL_WIDTH,
            dock_width: DEFAULT_DOCK_WIDTH,
            auto_check_update: true,
            github_mirror: GithubMirrorPreset::Auto,
            github_mirror_custom_url: String::new(),
        }
    }
}

impl AppConfig {
    /// 钳制侧栏宽度到安全区间，防止损坏配置或 NaN。
    pub fn sanitize_layout(&mut self) {
        self.rail_width = clamp_width(
            self.rail_width,
            DEFAULT_RAIL_WIDTH,
            MIN_RAIL_WIDTH,
            MAX_RAIL_WIDTH,
        );
        self.dock_width = clamp_width(
            self.dock_width,
            DEFAULT_DOCK_WIDTH,
            MIN_DOCK_WIDTH,
            MAX_DOCK_WIDTH,
        );
    }

    /// 返回规范化后的服务端地址（去除首尾空白及末尾 `/`）。
    pub fn normalized_server_url(&self) -> String {
        self.server_url.trim().trim_end_matches('/').to_string()
    }

    /// 判断是否已具备连接服务端的基础配置。
    pub fn is_configured(&self) -> bool {
        !self.normalized_server_url().is_empty()
            && (!self.api_token.trim().is_empty() || !self.admin_token.trim().is_empty())
    }

    /// 通用令牌也可能有管理员权限。更换地址时仅清除从已保存配置沿用的凭据。
    pub fn inherited_credentials(&self, url: &str, token: &str, admin: &str) -> (bool, bool) {
        if url.trim().trim_end_matches('/') == self.normalized_server_url() {
            return (false, false);
        }
        let inherited = |value: &str| {
            let value = value.trim();
            !value.is_empty()
                && (value == self.api_token.trim() || value == self.admin_token.trim())
        };
        (inherited(token), inherited(admin))
    }
}

/// 返回配置目录（优先 `%APPDATA%\ZhenxinHex`）。
pub fn app_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
}

/// 返回 `config.json` 完整路径。
pub fn config_file_path() -> PathBuf {
    app_config_dir().join(CONFIG_FILE_NAME)
}

/// 返回 `roster-cache.json` 完整路径。
pub fn roster_cache_path() -> PathBuf {
    app_config_dir().join(ROSTER_CACHE_FILE_NAME)
}

/// 从磁盘读取配置，不存在或损坏时回退默认值。
pub fn load_config() -> AppConfig {
    let path = config_file_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match serde_json::from_str::<AppConfig>(&raw) {
        Ok(mut cfg) => {
            cfg.sanitize_layout();
            cfg
        }
        Err(err) => {
            tracing::warn!(
                "配置文件解析失败 ({}): {}，使用默认配置",
                path.display(),
                err
            );
            AppConfig::default()
        }
    }
}

/// 将配置原子性写入磁盘（先写临时文件再重命名）。
pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let dir = app_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = config_file_path();
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("写入配置临时文件失败: {e}"))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        // Windows 覆盖已存在文件时若 rename 失败则尝试直接写入。
        fs::write(
            &path,
            fs::read(&tmp).map_err(|e| format!("读取临时文件失败: {e}"))?,
        )
        .map_err(|e| format!("写入配置文件失败: {e}"))?;
        let _ = fs::remove_file(&tmp);
        tracing::debug!("重命名配置文件回退直写: {err}");
    }
    Ok(())
}

/// 按服务端隔离的离线名单快照包装。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedRosterEnvelope {
    server_url: String,
    api_version: u32,
    run_id: String,
    rule_version: String,
    roster_revision: i64,
    #[serde(default)]
    season_id: Option<i64>,
    cached_at: i64,
    roster: RosterResponse,
}

fn normalize_server_key(server_url: &str) -> String {
    server_url.trim().trim_end_matches('/').to_string()
}

pub fn valid_roster_version(roster: &RosterResponse) -> bool {
    roster.api_version == zhenxin_core::API_VERSION
        && !roster.run_id.trim().is_empty()
        && !roster.rule_version.trim().is_empty()
}

pub fn valid_current_roster(roster: &RosterResponse) -> bool {
    valid_roster_version(roster) && roster.season_id == roster.seasons.last().map(|s| s.season.id)
}

impl CachedRosterEnvelope {
    fn new(server_url: String, roster: &RosterResponse) -> Self {
        Self {
            server_url,
            api_version: roster.api_version,
            run_id: roster.run_id.clone(),
            rule_version: roster.rule_version.clone(),
            roster_revision: roster.roster_revision,
            season_id: roster.season_id,
            cached_at: chrono::Utc::now().timestamp_millis(),
            roster: roster.clone(),
        }
    }

    fn into_roster(self, key: &str) -> Option<RosterResponse> {
        (normalize_server_key(&self.server_url) == key
            && valid_current_roster(&self.roster)
            && self.api_version == self.roster.api_version
            && self.run_id == self.roster.run_id
            && self.rule_version == self.roster.rule_version
            && self.roster_revision == self.roster.roster_revision
            && self.season_id == self.roster.season_id)
            .then_some(self.roster)
    }
}

/// 只读当前服务端的完整 V2 快照，缺少版本字段的旧文件不迁移。
pub fn load_roster_cache(server_url: &str) -> Option<RosterResponse> {
    let key = normalize_server_key(server_url);
    if key.is_empty() {
        return None;
    }
    let raw = fs::read_to_string(roster_cache_path()).ok()?;
    let env: CachedRosterEnvelope = serde_json::from_str(&raw).ok()?;
    env.into_roster(&key)
}

/// 保存绑定到服务端地址的本地离线名单快照，仅供离线浏览和手动选人。
pub fn save_roster_cache(server_url: &str, roster: &RosterResponse) -> Result<(), String> {
    let key = normalize_server_key(server_url);
    if key.is_empty() {
        return Ok(());
    }
    let dir = app_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = roster_cache_path();
    let tmp = path.with_extension("json.tmp");
    if !valid_current_roster(roster) {
        return Err("拒绝将历史赛季或无效批次保存为当前名单".into());
    }
    let env = CachedRosterEnvelope::new(key, roster);
    let json =
        serde_json::to_string_pretty(&env).map_err(|e| format!("序列化名单快照失败: {e}"))?;
    fs::write(&tmp, &json).map_err(|e| format!("写入名单快照临时文件失败: {e}"))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        fs::write(&path, &json).map_err(|e| format!("写入名单快照失败: {e}"))?;
        let _ = fs::remove_file(&tmp);
        tracing::debug!("重命名名单快照回退直写: {err}");
    }
    Ok(())
}

/// 返回资产磁盘缓存目录路径（`%LOCALAPPDATA%\ZhenxinHex\cache\assets`）。
pub fn asset_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
        .join("cache")
        .join("assets")
}

/// 返回自动更新安装包暂存目录路径（`%LOCALAPPDATA%\ZhenxinHex\updates`）。
pub fn update_download_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
        .join("updates")
}

/// 统计磁盘缓存目录的总大小与文件数。
pub fn asset_cache_stats() -> (u64, usize) {
    let mut bytes = 0_u64;
    let mut count = 0_usize;
    let mut stack = vec![asset_cache_dir()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(meta) = entry.metadata() {
                bytes = bytes.saturating_add(meta.len());
                count = count.saturating_add(1);
            }
        }
    }
    (bytes, count)
}

/// 清理磁盘缓存目录下的 PNG 图标文件。
pub fn clear_asset_cache() -> Result<(u64, usize), String> {
    let root = asset_cache_dir();
    if !root.is_dir() {
        return Ok((0, 0));
    }
    let (bytes, count) = asset_cache_stats();
    fs::remove_dir_all(&root).map_err(|e| format!("清理缓存目录失败: {e}"))?;
    Ok((bytes, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_server_does_not_carry_over_either_saved_credential() {
        let cfg = AppConfig {
            server_url: "https://old.example/".into(),
            api_token: "general".into(),
            admin_token: "admin".into(),
            ..Default::default()
        };
        let check = |url, token, admin| cfg.inherited_credentials(url, token, admin);
        assert_eq!(
            check(" https://old.example ", "general", "admin"),
            (false, false)
        );
        assert_eq!(
            check("https://new.example", "general", "admin"),
            (true, true)
        );
        assert_eq!(
            check("https://new.example", "new", " admin "),
            (false, true)
        );
        assert_eq!(check("https://new.example", "admin", ""), (true, false));
        assert_eq!(check("https://new.example", "new", ""), (false, false));
    }

    #[test]
    fn legacy_direct_migrates_once_and_explicit_choices_survive() {
        use GithubMirrorPreset::*;
        let old: AppConfig = serde_json::from_str(r#"{"githubMirror":"direct"}"#).unwrap();
        assert_eq!(old.github_mirror, Auto);
        assert_eq!(
            old.github_mirror.fallbacks(),
            [GhProxyCom, GhFastTop, GhProxyNet]
        );
        assert!(Direct.fallbacks().is_empty());
        for choice in GithubMirrorPreset::ALL {
            let json = serde_json::to_string(&choice).unwrap();
            assert_eq!(
                serde_json::from_str::<GithubMirrorPreset>(&json).unwrap(),
                choice
            );
            if !matches!(choice, Direct | Auto) {
                assert_eq!(choice.fallbacks(), [choice]);
            }
        }
    }

    #[test]
    fn room_settings_default_on_and_persist_independently() {
        let legacy: AppConfig = serde_json::from_str(r#"{"autoSync":false}"#).unwrap();
        assert!(
            legacy.auto_publish_room
                && legacy.auto_balance
                && legacy.show_team_overlay
                && legacy.show_postgame
                && legacy.queue_notifications
        );
        let mut json = serde_json::to_value(legacy).unwrap();
        for key in [
            "autoPublishRoom",
            "autoBalance",
            "showTeamOverlay",
            "showPostgame",
            "queueNotifications",
        ] {
            assert_eq!(json[key], true);
            json[key] = false.into();
            let cfg: AppConfig = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(cfg).unwrap(), json);
        }
    }

    #[test]
    fn v2_legacy_auto_enrollment_preference_is_ignored() {
        let cfg: AppConfig =
            serde_json::from_str(r#"{"autoEnrollSelf":true,"autoSync":false}"#).unwrap();
        assert!(!cfg.auto_sync);
        assert!(serde_json::to_value(cfg)
            .unwrap()
            .get("autoEnrollSelf")
            .is_none());
    }

    #[test]
    fn v2_snapshot_requires_consistent_server_protocol_and_publication() {
        let server = "https://server.invalid";
        let roster = RosterResponse {
            api_version: 2,
            run_id: "batch-7".into(),
            rule_version: "rules-3".into(),
            roster_revision: 9,
            ..Default::default()
        };
        let env = CachedRosterEnvelope::new(format!(" {server}/"), &roster);
        assert_eq!(env.clone().into_roster(server), Some(roster.clone()));
        assert!(env.clone().into_roster("https://other.invalid").is_none());
        let mut old = env.clone();
        old.api_version = 1;
        old.roster.api_version = 1;
        assert!(old.into_roster(server).is_none());
        let mut stale = env.clone();
        stale.roster.run_id = "batch-6".into();
        assert!(stale.into_roster(server).is_none());
        let mut stale = env.clone();
        stale.roster.rule_version = "rules-1".into();
        assert!(stale.into_roster(server).is_none());
        let mut stale = env;
        stale.roster.roster_revision -= 1;
        assert!(stale.into_roster(server).is_none());
        let legacy = serde_json::json!({"serverUrl":server, "roster":roster});
        assert!(serde_json::from_value::<CachedRosterEnvelope>(legacy).is_err());
    }

    #[test]
    fn roster_cache_persists_only_the_current_season() {
        let server = "https://server.invalid";
        let mut roster = RosterResponse {
            api_version: zhenxin_core::API_VERSION,
            run_id: "current".into(),
            rule_version: "v3".into(),
            ..Default::default()
        };
        let old = serde_json::to_value(CachedRosterEnvelope::new(server.into(), &roster)).unwrap();
        let mut without_season = old;
        without_season.as_object_mut().unwrap().remove("seasonId");
        let old: CachedRosterEnvelope = serde_json::from_value(without_season).unwrap();
        assert_eq!(old.into_roster(server), Some(roster.clone()));

        roster.seasons = [0, 1, 2]
            .map(|id| zhenxin_core::SeasonSummary {
                season: zhenxin_core::Season {
                    id,
                    ..Default::default()
                },
                ..Default::default()
            })
            .to_vec();
        roster.season_id = Some(2);
        let current = CachedRosterEnvelope::new(server.into(), &roster);
        assert_eq!(current.clone().into_roster(server), Some(roster.clone()));
        let mut stale = current;
        stale.season_id = Some(1);
        assert!(stale.into_roster(server).is_none());
        roster.season_id = Some(1);
        assert!(CachedRosterEnvelope::new(server.into(), &roster)
            .into_roster(server)
            .is_none());
        roster.seasons.truncate(1);
        roster.season_id = Some(0);
        assert!(valid_current_roster(&roster));
    }
}
