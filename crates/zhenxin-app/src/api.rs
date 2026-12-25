//! ZhenxinHex 自建服务端 REST API 客户端封装。
//!
//! 统一携带 `Authorization: Bearer <token>`，复用 `zhenxin_core` 的共享 DTO 契约，
//! 避免前后端字段偏差。错误消息统一转为可读的简体中文提示。

use reqwest::{Client, Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fmt;
use std::time::Duration;
use zhenxin_core::{
    BindAccountRequest, CreatePlayerRequest, IngestRequest, IngestResponse, KnownIdsRequest,
    KnownIdsResponse, LobbyResolveRequest, LobbyResolveResponse, MatchDetailResponse,
    MatchOverrideRequest, PlayerProfile, PlayerRecordResponse, RosterResponse, ScoringConfig,
    UpdatePlayerRequest, WhoAmIResponse,
};

/// 结构化服务端 API 错误（保留 HTTP 状态码供鉴权吊销与冲突核实使用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub message: String,
    pub retryable: bool,
}

impl ApiError {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            retryable: false,
        }
    }

    pub fn retryable_network(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            retryable: true,
        }
    }

    pub fn is_retryable_server_error(&self) -> bool {
        self.retryable
    }

    pub fn is_auth_failure(&self) -> bool {
        matches!(self.status, Some(401 | 403))
    }

    pub fn is_conflict(&self) -> bool {
        self.status == Some(409)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// 服务端 API 客户端。
#[derive(Clone)]
pub struct ServerClient {
    http: Client,
    base_url: String,
    token: String,
}

impl ServerClient {
    /// 创建服务端客户端实例（保留系统代理与正常 TLS 校验）。
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, ApiError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(8))
            .build()
            .map_err(|e| ApiError::other(format!("初始化 HTTP 客户端失败: {e}")))?;
        let base_url = base_url.into().trim().trim_end_matches('/').to_string();
        let token = token.into().trim().to_string();
        Ok(Self {
            http,
            base_url,
            token,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn ensure_base_url(&self) -> Result<(), ApiError> {
        if self.base_url.is_empty() {
            return Err(ApiError::other("尚未配置服务端地址"));
        }
        Ok(())
    }

    async fn send_raw<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        with_auth: bool,
    ) -> Result<Response, ApiError> {
        self.ensure_base_url()?;
        let mut req = self.http.request(method, self.url(path));
        if with_auth {
            if self.token.is_empty() {
                return Err(ApiError::other("尚未配置访问令牌 (Token)"));
            }
            req = req.bearer_auth(&self.token);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                ApiError::retryable_network("连接服务端超时，请检查网络或地址")
            } else if e.is_connect() {
                ApiError::retryable_network(format!(
                    "无法连接到服务端 ({})，请确认服务已启动",
                    self.base_url
                ))
            } else {
                ApiError::retryable_network(format!("网络请求失败: {e}"))
            }
        })?;
        let status = resp.status();
        if !status.is_success() {
            let detail = resp.text().await.unwrap_or_default();
            let code = status.as_u16();
            return Err(ApiError {
                status: Some(code),
                message: format_http_error(status, &detail),
                retryable: matches!(code, 408 | 429 | 500..=599),
            });
        }
        Ok(resp)
    }

    async fn request_json<T: DeserializeOwned, B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        with_auth: bool,
    ) -> Result<T, ApiError> {
        let resp = self.send_raw(method, path, body, with_auth).await?;
        resp.json::<T>()
            .await
            .map_err(|e| ApiError::other(format!("解析服务端响应失败: {e}")))
    }

    /// 健康检查（公开接口）。
    #[allow(dead_code)]
    pub async fn health(&self) -> Result<serde_json::Value, ApiError> {
        self.request_json::<serde_json::Value, ()>(Method::GET, "/api/health", None, false)
            .await
    }

    /// 校验当前令牌并返回角色、版本与评分配置。
    pub async fn whoami(&self) -> Result<WhoAmIResponse, ApiError> {
        self.request_json::<WhoAmIResponse, ()>(Method::GET, "/api/auth/whoami", None, true)
            .await
    }

    /// 拉取名单排行榜及当前配置。
    pub async fn get_roster(&self) -> Result<RosterResponse, ApiError> {
        self.request_json::<RosterResponse, ()>(Method::GET, "/api/roster", None, true)
            .await
    }

    /// 新增名单玩家及其主账号（普通成员与管理员均可调用）。
    pub async fn create_player(
        &self,
        req: &CreatePlayerRequest,
    ) -> Result<PlayerProfile, ApiError> {
        self.request_json(Method::POST, "/api/roster/players", Some(req), true)
            .await
    }

    /// 管理员：更新玩家显示名或备注。
    pub async fn update_player(
        &self,
        player_id: &str,
        req: &UpdatePlayerRequest,
    ) -> Result<PlayerProfile, ApiError> {
        let path = format!("/api/roster/players/{}", encode_path_segment(player_id));
        self.request_json(Method::PATCH, &path, Some(req), true)
            .await
    }

    /// 管理员：删除名单玩家。
    pub async fn delete_player(&self, player_id: &str) -> Result<(), ApiError> {
        let path = format!("/api/roster/players/{}", encode_path_segment(player_id));
        let _ = self
            .send_raw::<()>(Method::DELETE, &path, None, true)
            .await?;
        Ok(())
    }

    /// 管理员：为玩家绑定小号或额外账号。
    pub async fn bind_account(
        &self,
        player_id: &str,
        req: &BindAccountRequest,
    ) -> Result<PlayerProfile, ApiError> {
        let path = format!(
            "/api/roster/players/{}/accounts",
            encode_path_segment(player_id)
        );
        self.request_json(Method::POST, &path, Some(req), true)
            .await
    }

    /// 管理员：解绑指定 PUUID 账号。
    pub async fn unbind_account(&self, puuid: &str) -> Result<(), ApiError> {
        let path = format!("/api/roster/accounts/{}", encode_path_segment(puuid));
        let _ = self
            .send_raw::<()>(Method::DELETE, &path, None, true)
            .await?;
        Ok(())
    }

    /// 查询服务端已入库的对局 ID，用于上传去重。
    pub async fn known_ids(&self, req: &KnownIdsRequest) -> Result<KnownIdsResponse, ApiError> {
        self.request_json(Method::POST, "/api/matches/known-ids", Some(req), true)
            .await
    }

    /// 批量上传对局详情。
    pub async fn ingest_matches(&self, req: &IngestRequest) -> Result<IngestResponse, ApiError> {
        self.request_json(Method::POST, "/api/matches/ingest", Some(req), true)
            .await
    }

    /// 查询指定玩家战绩与评分趋势（`id` 支持 `player.id` 或 `puuid`）。
    pub async fn get_player_record(
        &self,
        id: &str,
        champion_id: Option<i32>,
        page: usize,
        page_size: usize,
    ) -> Result<PlayerRecordResponse, ApiError> {
        let mut query = format!("?page={page}&page_size={page_size}");
        if let Some(cid) = champion_id {
            query.push_str(&format!("&champion_id={cid}"));
        }
        let path = format!("/api/players/{}/record{query}", encode_path_segment(id));
        self.request_json::<PlayerRecordResponse, ()>(Method::GET, &path, None, true)
            .await
    }

    /// 查询单场对局 10 人详情与评分变动。
    pub async fn get_match_detail(
        &self,
        platform_id: &str,
        game_id: i64,
    ) -> Result<MatchDetailResponse, ApiError> {
        let path = format!(
            "/api/matches/{}/{game_id}",
            encode_path_segment(platform_id)
        );
        self.request_json::<MatchDetailResponse, ()>(Method::GET, &path, None, true)
            .await
    }

    /// 批量解析房间成员（识别名单成员与默认 1500 新面孔）。
    pub async fn resolve_lobby(
        &self,
        req: &LobbyResolveRequest,
    ) -> Result<LobbyResolveResponse, ApiError> {
        self.request_json(Method::POST, "/api/lobby/resolve", Some(req), true)
            .await
    }

    /// 管理员：更新服务端评分配置并触发重算。
    pub async fn update_config(&self, config: &ScoringConfig) -> Result<ScoringConfig, ApiError> {
        self.request_json(Method::PUT, "/api/admin/config", Some(config), true)
            .await
    }

    /// 管理员：手动触发全量历史对局重算。
    pub async fn recompute(&self) -> Result<serde_json::Value, ApiError> {
        self.request_json::<serde_json::Value, ()>(Method::POST, "/api/admin/recompute", None, true)
            .await
    }

    /// 管理员：手工覆写某局有效内战判定。
    pub async fn override_match(
        &self,
        platform_id: &str,
        game_id: i64,
        req: &MatchOverrideRequest,
    ) -> Result<MatchDetailResponse, ApiError> {
        let path = format!(
            "/api/admin/matches/{}/{game_id}/override",
            encode_path_segment(platform_id)
        );
        self.request_json(Method::PATCH, &path, Some(req), true)
            .await
    }
}

fn format_http_error(status: StatusCode, body: &str) -> String {
    let msg = extract_error_message(body);
    match status {
        StatusCode::UNAUTHORIZED => {
            if msg.is_empty() {
                "认证失败 (401)：请检查访问令牌是否正确".to_string()
            } else {
                format!("认证失败 (401)：{msg}")
            }
        }
        StatusCode::FORBIDDEN => {
            if msg.is_empty() {
                "权限不足 (403)：该操作需要管理员令牌".to_string()
            } else {
                format!("权限不足 (403)：{msg}")
            }
        }
        StatusCode::NOT_FOUND => {
            if msg.is_empty() {
                "目标资源不存在 (404)".to_string()
            } else {
                format!("目标资源不存在 (404)：{msg}")
            }
        }
        _ => {
            if msg.is_empty() {
                format!("服务端返回错误 ({})", status.as_u16())
            } else {
                format!("服务端错误 ({})：{msg}", status.as_u16())
            }
        }
    }
}

fn extract_error_message(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        for key in ["error", "message", "detail"] {
            if let Some(s) = val.get(key).and_then(|v| v.as_str()) {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    trimmed.chars().take(180).collect()
}

/// 仅对非 RFC 3986 非保留字符进行 UTF-8 百分号编码。
fn encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}
