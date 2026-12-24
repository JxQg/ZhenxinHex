use crate::{
    config::Config,
    error::{ApiError, Result},
};
use axum::{
    extract::{Request, State},
    http::header::AUTHORIZATION,
    middleware::Next,
    response::Response,
};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use zhenxin_core::AuthRole;

pub async fn authorize(
    State((config, admin_only)): State<(Arc<Config>, bool)>,
    mut request: Request,
    next: Next,
) -> Result<Response> {
    let token = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthorized)?
        .as_bytes();
    let admin = token.ct_eq(config.admin_token.as_bytes());
    let member = token.ct_eq(config.member_token.as_bytes());
    let role = if bool::from(admin) {
        AuthRole::Admin
    } else if bool::from(member) {
        AuthRole::Member
    } else {
        return Err(ApiError::Unauthorized);
    };
    if admin_only && role != AuthRole::Admin {
        return Err(ApiError::Forbidden);
    }
    request.extensions_mut().insert(role);
    Ok(next.run(request).await)
}
