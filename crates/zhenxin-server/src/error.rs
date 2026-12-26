use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("口令无效或缺失")]
    Unauthorized,
    #[error("需要管理员权限")]
    Forbidden,
    #[error("未找到记录")]
    Missing,
    #[error("{0}")]
    Bad(String),
    #[error("名称或账号已存在，或数据约束冲突")]
    Conflict,
    #[error("{0}")]
    ConflictMsg(String),
    #[error("数据库操作失败：{0}")]
    Sql(#[from] rusqlite::Error),
    #[error("数据编解码失败：{0}")]
    Json(#[from] serde_json::Error),
    #[error("数据库任务失败")]
    Internal,
}

pub type Result<T> = std::result::Result<T, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Missing => StatusCode::NOT_FOUND,
            Self::Bad(_) => StatusCode::BAD_REQUEST,
            Self::Conflict | Self::ConflictMsg(_) => StatusCode::CONFLICT,
            Self::Sql(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
            {
                return Self::Conflict.into_response();
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let message = if status.is_server_error() {
            tracing::error!(error = %self, "request failed");
            "服务内部错误".to_string()
        } else {
            self.to_string()
        };
        (status, Json(json!({"error":message}))).into_response()
    }
}
