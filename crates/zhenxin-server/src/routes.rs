use crate::{
    auth::authorize,
    config::Config,
    db::{self, Database},
    error::{ApiError, Result},
    service,
};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    middleware,
    routing::{delete, get, patch, post, put},
    Extension, Json, Router,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use zhenxin_core::*;

pub fn router(config: Config) -> Result<Router> {
    config.validate().map_err(ApiError::Bad)?;
    let db = Database::open(&config.database_path)?;
    let config = Arc::new(config);
    let admin = Router::new()
        .route("/api/roster/players/{id}", patch(update).delete(remove))
        .route("/api/roster/players/{id}/accounts", post(bind))
        .route("/api/roster/accounts/{puuid}", delete(unbind))
        .route("/api/admin/config", put(configure))
        .route("/api/admin/recompute", post(recompute))
        .route(
            "/api/admin/matches/{platform}/{game_id}/override",
            patch(override_match),
        )
        .route_layer(middleware::from_fn_with_state(
            (config.clone(), true),
            authorize,
        ));
    let member = Router::new()
        .route("/api/auth/whoami", get(whoami))
        .route("/api/roster", get(roster))
        .route("/api/roster/players", post(create))
        .route("/api/matches/known-ids", post(known))
        .route("/api/matches/ingest", post(ingest))
        .route("/api/players/{id}/record", get(record))
        .route("/api/matches/{platform}/{game_id}", get(detail))
        .route("/api/lobby/resolve", post(resolve))
        .route_layer(middleware::from_fn_with_state((config, false), authorize));
    Ok(Router::new()
        .merge(admin)
        .merge(member)
        .route(
            "/api/health",
            get(|| async { Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})) }),
        )
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(CorsLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(db))
}

async fn whoami(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
) -> Result<Json<WhoAmIResponse>> {
    Ok(Json(WhoAmIResponse {
        role,
        version: env!("CARGO_PKG_VERSION").into(),
        config: db.run(db::scoring).await?,
    }))
}

async fn roster(State(db): State<Database>) -> Result<Json<RosterResponse>> {
    db.run(db::roster).await.map(Json)
}

async fn create(
    State(db): State<Database>,
    Json(req): Json<CreatePlayerRequest>,
) -> Result<Json<PlayerProfile>> {
    db.run(move |c| service::create(c, req)).await.map(Json)
}

async fn update(
    State(db): State<Database>,
    Path(id): Path<String>,
    Json(req): Json<UpdatePlayerRequest>,
) -> Result<Json<PlayerProfile>> {
    db.run(move |c| service::update(c, &id, req))
        .await
        .map(Json)
}

async fn remove(State(db): State<Database>, Path(id): Path<String>) -> Result<StatusCode> {
    db.run(move |c| service::delete_player(c, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn bind(
    State(db): State<Database>,
    Path(id): Path<String>,
    Json(req): Json<BindAccountRequest>,
) -> Result<Json<PlayerProfile>> {
    db.run(move |c| service::bind(c, &id, req)).await.map(Json)
}

async fn unbind(State(db): State<Database>, Path(puuid): Path<String>) -> Result<StatusCode> {
    db.run(move |c| service::unbind(c, &puuid)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn known(
    State(db): State<Database>,
    Json(req): Json<KnownIdsRequest>,
) -> Result<Json<KnownIdsResponse>> {
    db.run(move |c| service::known(c, req)).await.map(Json)
}

async fn ingest(
    State(db): State<Database>,
    Json(req): Json<IngestRequest>,
) -> Result<Json<IngestResponse>> {
    db.run(move |c| service::ingest(c, req)).await.map(Json)
}

async fn record(
    State(db): State<Database>,
    Path(id): Path<String>,
    Query(query): Query<service::RecordQuery>,
) -> Result<Json<PlayerRecordResponse>> {
    db.run(move |c| service::record(c, &id, query))
        .await
        .map(Json)
}

async fn detail(
    State(db): State<Database>,
    Path((platform, game)): Path<(String, i64)>,
) -> Result<Json<MatchDetailResponse>> {
    db.run(move |c| service::detail(c, &platform, game))
        .await
        .map(Json)
}

async fn resolve(
    State(db): State<Database>,
    Json(req): Json<LobbyResolveRequest>,
) -> Result<Json<LobbyResolveResponse>> {
    db.run(move |c| service::resolve(c, req)).await.map(Json)
}

async fn configure(
    State(db): State<Database>,
    Json(config): Json<ScoringConfig>,
) -> Result<Json<ScoringConfig>> {
    db.run(move |c| service::set_config(c, config))
        .await
        .map(Json)
}

async fn recompute(State(db): State<Database>) -> Result<Json<Value>> {
    db.run(db::recompute_all).await?;
    Ok(Json(json!({"recomputed":true})))
}

async fn override_match(
    State(db): State<Database>,
    Path((platform, game)): Path<(String, i64)>,
    Json(req): Json<MatchOverrideRequest>,
) -> Result<Json<MatchDetailResponse>> {
    db.run(move |c| service::set_override(c, &platform, game, req))
        .await
        .map(Json)
}
