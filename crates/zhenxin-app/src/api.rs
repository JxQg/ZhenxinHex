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
    BalanceRequest, BalanceResponse, BindAccountRequest, ClientAccount, CreatePlayerRequest,
    CustomMatchQuery, CustomMatchesResponse, IngestRequest, IngestResponse, KnownIdsRequest,
    KnownIdsResponse, LobbyRegistration, LobbyResolveRequest, LobbyResolveResponse,
    MatchDetailResponse, MatchupsResponse, PlayerProfile, PlayerRecordResponse, RatingStatus,
    RatingStatusResponse, RegistrationRequest, RosterResponse, UpdatePlayerRequest, WhoAmIResponse,
};

/// 结构化服务端 API 错误（保留 HTTP 状态码供鉴权吊销与冲突核实使用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    pub retryable: bool,
}

impl ApiError {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: None,
            message: message.into(),
            retryable: false,
        }
    }

    pub fn retryable_network(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: None,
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
            .redirect(reqwest::redirect::Policy::none())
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

    #[cfg(test)]
    pub(crate) fn loopback(addr: std::net::SocketAddr) -> Self {
        assert!(addr.ip().is_loopback());
        Self {
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap(),
            base_url: format!("http://{addr}"),
            token: "synthetic-test-token".into(),
        }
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

    pub(crate) async fn send_raw<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        with_auth: bool,
    ) -> Result<Response, ApiError> {
        self.send_with_session(method, path, body, with_auth, "")
            .await
    }

    async fn send_with_session<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        with_auth: bool,
        session: &str,
    ) -> Result<Response, ApiError> {
        self.ensure_base_url()?;
        let mut req = self.http.request(method, self.url(path));
        if path.starts_with("/api/v2/rooms") {
            req = req.timeout(Duration::from_secs(6));
        }
        if !session.is_empty() {
            let mut header = reqwest::header::HeaderValue::from_str(session)
                .map_err(|_| ApiError::other("房间会话无效"))?;
            header.set_sensitive(true);
            req = req.header(zhenxin_core::ROOM_SESSION_HEADER, header);
        }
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
                ApiError::retryable_network(format!("网络请求失败: {}", e.without_url()))
            }
        })?;
        let status = resp.status();
        if !status.is_success() {
            let detail = resp.text().await.unwrap_or_default();
            let code = status.as_u16();
            return Err(ApiError {
                status: Some(code),
                code: serde_json::from_str::<serde_json::Value>(&detail)
                    .ok()
                    .and_then(|v| v.get("code")?.as_str().map(str::to_owned)),
                message: format_http_error(status, &detail),
                retryable: matches!(code, 408 | 429 | 500..=599),
            });
        }
        Ok(resp)
    }

    pub(crate) async fn room_request<T: DeserializeOwned, B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        session: &str,
    ) -> Result<T, ApiError> {
        let response = self
            .send_with_session(method, path, body, true, session)
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return serde_json::from_value(serde_json::Value::Null)
                .map_err(|_| ApiError::other("房间接口缺少响应内容"));
        }
        Self::read_json(response).await
    }

    // 收到成功响应头不代表响应体已收完整。读取超时或断流可以重试，完整的错误 JSON 不重试。
    async fn read_json<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
        let body = response.bytes().await.map_err(|err| {
            if err.is_timeout() {
                ApiError::retryable_network("读取服务端响应超时")
            } else {
                ApiError::retryable_network(format!("读取服务端响应失败：{}", err.without_url()))
            }
        })?;
        serde_json::from_slice(&body).map_err(|err| {
            ApiError::other(format!(
                "解析服务端响应失败：第 {} 行，第 {} 列",
                err.line(),
                err.column()
            ))
        })
    }

    pub(crate) async fn request_json<T: DeserializeOwned, B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        with_auth: bool,
    ) -> Result<T, ApiError> {
        let resp = self.send_raw(method, path, body, with_auth).await?;
        Self::read_json(resp).await
    }

    /// 健康检查（公开接口）。
    #[allow(dead_code)]
    pub async fn health(&self) -> Result<serde_json::Value, ApiError> {
        self.request_json::<serde_json::Value, ()>(Method::GET, "/api/health", None, false)
            .await
    }

    /// 校验当前令牌并返回角色、版本与评分配置。
    pub async fn whoami(&self) -> Result<WhoAmIResponse, ApiError> {
        self.request_json::<WhoAmIResponse, ()>(Method::GET, "/api/v2/auth/whoami", None, true)
            .await
    }

    /// 拉取名单排行榜及当前配置。
    pub async fn get_roster(&self) -> Result<RosterResponse, ApiError> {
        let roster = self
            .request_json::<RosterResponse, ()>(Method::GET, "/api/v2/roster", None, true)
            .await?;
        if !crate::config::valid_current_roster(&roster) {
            return Err(ApiError::other(
                "服务端未返回有效 V2 名单批次，请检查客户端和服务端版本",
            ));
        }
        Ok(roster)
    }

    pub async fn get_standings(&self, season_id: i64) -> Result<RosterResponse, ApiError> {
        let path = format!("/api/v2/seasons/{season_id}/standings");
        self.request_json::<_, ()>(Method::GET, &path, None, true)
            .await
    }

    /// 查询自动重算状态及当前发布批次，不拉取名单和排行榜。
    pub async fn rating_status(&self) -> Result<RatingStatusResponse, ApiError> {
        self.request_json::<_, ()>(Method::GET, "/api/v2/rating-status", None, true)
            .await
    }

    /// 新增名单玩家及其主账号（普通成员与管理员均可调用）。
    pub async fn create_player(
        &self,
        req: &CreatePlayerRequest,
    ) -> Result<PlayerProfile, ApiError> {
        self.request_json(Method::POST, "/api/v2/roster/players", Some(req), true)
            .await
    }

    /// 管理员：更新玩家显示名或备注。
    pub async fn update_player(
        &self,
        player_id: &str,
        req: &UpdatePlayerRequest,
    ) -> Result<PlayerProfile, ApiError> {
        let path = format!("/api/v2/roster/players/{}", encode_path_segment(player_id));
        self.request_json(Method::PATCH, &path, Some(req), true)
            .await
    }

    /// 管理员：删除名单玩家。
    pub async fn delete_player(&self, player_id: &str) -> Result<(), ApiError> {
        let path = format!("/api/v2/roster/players/{}", encode_path_segment(player_id));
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
            "/api/v2/roster/players/{}/accounts",
            encode_path_segment(player_id)
        );
        self.request_json(Method::POST, &path, Some(req), true)
            .await
    }

    /// 管理员：仅当账号仍属于预期玩家时解绑。
    pub async fn unbind_account(&self, puuid: &str, player_id: &str) -> Result<(), ApiError> {
        if player_id.trim().is_empty() {
            return Err(ApiError::other("解绑需要预期玩家 ID"));
        }
        let path = format!(
            "/api/v2/roster/accounts/{}?expectedPlayerId={}",
            encode_path_segment(puuid),
            encode_path_segment(player_id),
        );
        let _ = self
            .send_raw::<()>(Method::DELETE, &path, None, true)
            .await?;
        Ok(())
    }

    /// 查询服务端已入库的对局 ID，用于上传去重。
    pub async fn known_ids(&self, req: &KnownIdsRequest) -> Result<KnownIdsResponse, ApiError> {
        self.request_json(Method::POST, "/api/v2/matches/known-ids", Some(req), true)
            .await
    }

    /// 批量上传对局详情。
    pub async fn ingest_matches(&self, req: &IngestRequest) -> Result<IngestResponse, ApiError> {
        self.request_json(Method::POST, "/api/v2/matches/ingest", Some(req), true)
            .await
    }

    pub async fn report_client(&self, account: &ClientAccount) -> Result<(), ApiError> {
        self.send_raw(
            Method::POST,
            "/api/v2/client-accounts/seen",
            Some(account),
            true,
        )
        .await?;
        Ok(())
    }

    pub async fn matchups(
        &self,
        puuid: String,
        season_id: Option<i64>,
    ) -> Result<MatchupsResponse, ApiError> {
        let mut path = "/api/v2/matchups".to_string();
        if let Some(id) = season_id {
            path.push_str(&format!("?seasonId={id}"));
        }
        self.request_json(Method::POST, &path, Some(&ClientAccount { puuid }), true)
            .await
    }

    pub async fn custom_matches(
        &self,
        query: &CustomMatchQuery,
    ) -> Result<CustomMatchesResponse, ApiError> {
        let mut path = format!(
            "/api/v2/matches/custom?page={}&keyword={}",
            query.page,
            urlencoding::encode(&query.keyword)
        );
        if let Some(status) = query.status {
            path.push_str(match status {
                RatingStatus::Rated => "&status=rated",
                RatingStatus::Archived => "&status=archived",
                RatingStatus::Review => "&status=review",
            });
        }
        if let Some(since) = query.since_ms {
            path.push_str(&format!("&sinceMs={since}"));
        }
        if let Some(size) = query.page_size {
            path.push_str(&format!("&pageSize={size}"));
        }
        if let Some(id) = query.season_id {
            path.push_str(&format!("&seasonId={id}"));
        }
        self.request_json::<_, ()>(Method::GET, &path, None, true)
            .await
    }

    /// 查询指定玩家战绩与评分趋势（`id` 支持 `player.id` 或 `puuid`）。
    pub async fn get_player_record(
        &self,
        key: &crate::state::RecordQueryKey,
    ) -> Result<PlayerRecordResponse, ApiError> {
        let mut query = format!("?page={}&page_size={}", key.page, key.page_size);
        if let Some(cid) = key.champion_id {
            query.push_str(&format!("&champion_id={cid}"));
        }
        if key.rated_only {
            query.push_str("&rated_only=true");
        }
        if let Some(id) = key.season_id {
            query.push_str(&format!("&seasonId={id}"));
        }
        let path = format!(
            "/api/v2/players/{}/record{query}",
            encode_path_segment(&key.player_id)
        );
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
            "/api/v2/matches/{}/{game_id}",
            encode_path_segment(platform_id)
        );
        self.request_json::<MatchDetailResponse, ()>(Method::GET, &path, None, true)
            .await
    }

    /// 按当前发布批次解析名单玩家及访客。
    pub async fn resolve_lobby(
        &self,
        req: &LobbyResolveRequest,
    ) -> Result<LobbyResolveResponse, ApiError> {
        self.request_json(Method::POST, "/api/v2/lobby/resolve", Some(req), true)
            .await
    }

    pub async fn balance(&self, req: &BalanceRequest) -> Result<BalanceResponse, ApiError> {
        self.request_json(Method::POST, "/api/v2/lobby/balance", Some(req), true)
            .await
    }

    pub async fn register_lobby(
        &self,
        req: &RegistrationRequest,
    ) -> Result<LobbyRegistration, ApiError> {
        self.request_json(Method::POST, "/api/v2/lobby/registrations", Some(req), true)
            .await
    }

    pub async fn registration_status(
        &self,
        id: &str,
    ) -> Result<Option<LobbyRegistration>, ApiError> {
        let path = format!("/api/v2/lobby/registrations/{}", encode_path_segment(id));
        match self
            .request_json::<LobbyRegistration, ()>(Method::GET, &path, None, true)
            .await
        {
            Ok(reg) => Ok(Some(reg)),
            Err(err) if err.status == Some(404) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub async fn cancel_registration(&self, id: &str) -> Result<(), ApiError> {
        let path = format!("/api/v2/lobby/registrations/{}", encode_path_segment(id));
        self.send_raw::<()>(Method::DELETE, &path, None, true)
            .await?;
        Ok(())
    }
}

fn format_http_error(status: StatusCode, body: &str) -> String {
    let msg = extract_error_message(body);
    match status {
        StatusCode::UPGRADE_REQUIRED => {
            let min = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|json| json["minClientVersion"].as_str().map(str::to_owned));
            match min {
                Some(version) => {
                    format!("客户端版本过低 (426)，请升级 ZhenxinHex 至 {version} 或更高版本。")
                }
                None => "评分协议已升级 (426)，请更新 ZhenxinHex 后重试。".to_owned(),
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_upgrade_required_reports_minimum_version() {
        let msg = format_http_error(
            StatusCode::UPGRADE_REQUIRED,
            r#"{"code":"CLIENT_UPGRADE_REQUIRED","minClientVersion":"0.3.0"}"#,
        );
        assert!(msg.contains("0.3.0") && msg.contains("426"));
        assert!(format_http_error(StatusCode::UPGRADE_REQUIRED, "").contains("更新"));
    }
}
