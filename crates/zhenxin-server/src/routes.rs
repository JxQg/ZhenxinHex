use crate::{
    auth::authorize,
    config::Config,
    db::{self, Database},
    error::{ApiError, Result},
    insights, lobby, rating_jobs, recalculation, rooms, seasons, service,
};
use axum::{
    extract::{DefaultBodyLimit, MatchedPath, Path, Query, Request, State},
    http::StatusCode,
    middleware,
    routing::{any, delete, get, patch, post, put},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use zhenxin_core::*;

pub fn router(config: Config) -> Result<Router> {
    config.validate().map_err(ApiError::Bad)?;
    let db = Database::open(&config.database_path)?;
    db.schedule_seasons();
    db.schedule_recalculations();
    let config = Arc::new(config);
    let admin = Router::new()
        .route("/roster/players/{id}", patch(update).delete(remove))
        .route("/roster/players/{id}/accounts", post(bind))
        .route("/roster/accounts/{puuid}", delete(unbind))
        .route("/admin/reviews", get(reviews))
        .route("/admin/rating-status/retry", post(retry_recalculation))
        .route("/admin/guests", get(guests))
        .route("/admin/audit", get(audit_log))
        .route("/admin/rating-rules", get(rules))
        .route("/admin/seasons/preview", post(preview_season))
        .route("/admin/seasons/{id}/schedule", patch(schedule_season))
        .route("/admin/seasons/{id}/end", post(end_season))
        .route("/admin/seasons/{id}/projection", get(projection))
        .route("/admin/rating-runs", get(runs).post(queue))
        .route("/admin/rating-runs/{id}", get(run))
        .route("/admin/rating-runs/{id}/diff", get(diff))
        .route("/admin/rating-runs/{id}/publish", post(publish))
        .route("/admin/rating-runs/{id}/rollback", post(rollback))
        .route(
            "/admin/matches/{platform}/{game_id}/decision",
            patch(override_match),
        )
        .route(
            "/admin/matches/{platform}/{game_id}/participants/{slot}/identity",
            put(identity),
        )
        .route_layer(middleware::from_fn_with_state(
            (config.clone(), true),
            authorize,
        ));
    let member = Router::new()
        .merge(rooms::routes(db.clone()))
        .route("/auth/whoami", get(whoami))
        .route("/roster", get(roster))
        .route("/rating-status", get(rating_status))
        .route("/seasons", get(season_list))
        .route("/seasons/{id}/standings", get(standings))
        .route("/client-accounts/seen", post(client_seen))
        .route("/matchups", post(matchups))
        .route("/matches/custom", get(custom_matches))
        .route("/roster/players", post(create))
        .route("/matches/known-ids", post(known))
        .route("/matches/ingest", post(ingest))
        .route("/players/{id}/record", get(record))
        .route("/matches/{platform}/{game_id}", get(detail))
        .route("/lobby/resolve", post(resolve))
        .route("/lobby/balance", post(balance))
        .route("/lobby/registrations", post(register))
        .route(
            "/lobby/registrations/{id}",
            get(registration).delete(cancel_registration),
        )
        .route_layer(middleware::from_fn_with_state((config, false), authorize));
    let mut router = Router::new()
        .nest("/api/v2", admin.merge(member))
        .route("/api/health", get(health));
    // Only retire known V1 routes, so mistyped V2 routes still return 404.
    for path in [
        "/api/auth/whoami",
        "/api/roster",
        "/api/roster/players",
        "/api/roster/players/{id}",
        "/api/roster/players/{id}/accounts",
        "/api/roster/accounts/{puuid}",
        "/api/matches/known-ids",
        "/api/matches/ingest",
        "/api/players/{id}/record",
        "/api/matches/{platform}/{game_id}",
        "/api/lobby/resolve",
        "/api/admin/config",
        "/api/admin/recompute",
        "/api/admin/matches/{platform}/{game_id}/override",
    ] {
        router = router.route(path, any(upgrade));
    }
    Ok(router
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(CorsLayer::new())
        // 仅记录路由模板，避免将查询中的 Riot ID 或路径中的账号写入日志。
        .layer(TraceLayer::new_for_http().make_span_with(|req: &Request| {
            let route = req
                .extensions()
                .get::<MatchedPath>()
                .map(MatchedPath::as_str);
            tracing::debug_span!("request", method = %req.method(), route)
        }))
        .with_state(db))
}

const MIN_CLIENT_VERSION: &str = "0.3.0";

async fn health(State(db): State<Database>) -> Result<Json<Value>> {
    let legacy = db
        .read(|c| Ok(db::active(c)?.rule == crate::publication::LEGACY))
        .await?;
    Ok(Json(json!({
        "ok":true, "version":env!("CARGO_PKG_VERSION"), "apiVersion":API_VERSION,
        "minClientVersion":MIN_CLIENT_VERSION,
        "ratingState": if legacy { "legacy_snapshot" } else { "active" },
    })))
}

async fn upgrade() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UPGRADE_REQUIRED,
        Json(
            json!({"code":"CLIENT_UPGRADE_REQUIRED","message":"服务已切换到 V2，请更新客户端","minClientVersion":MIN_CLIENT_VERSION}),
        ),
    )
}

async fn whoami(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
) -> Result<Json<WhoAmIResponse>> {
    Ok(Json(WhoAmIResponse {
        role,
        version: env!("CARGO_PKG_VERSION").into(),
        config: db.read(db::scoring).await?,
    }))
}

async fn roster(State(db): State<Database>) -> Result<Json<RosterResponse>> {
    db.read(db::roster).await.map(Json)
}

async fn season_list(State(db): State<Database>) -> Result<Json<Vec<SeasonSummary>>> {
    db.read(|c| seasons::summaries(c, &db::active(c)?.id))
        .await
        .map(Json)
}

async fn standings(
    State(db): State<Database>,
    Path(id): Path<i64>,
) -> Result<Json<RosterResponse>> {
    db.read(move |c| db::standings(c, id)).await.map(Json)
}

async fn projection(
    State(db): State<Database>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<SeasonProjection>>> {
    db.read(move |c| seasons::projection(c, id)).await.map(Json)
}

async fn preview_season(
    State(db): State<Database>,
    Json(req): Json<seasons::SeasonRequest>,
) -> Result<Json<RatingRun>> {
    db.run(move |c| seasons::preview(c, req)).await.map(Json)
}

async fn schedule_season(
    State(db): State<Database>,
    Path(id): Path<i64>,
    Json(req): Json<seasons::SeasonRequest>,
) -> Result<Json<RatingRun>> {
    db.run(move |c| seasons::change(c, id, req, false))
        .await
        .map(Json)
}

async fn end_season(
    State(db): State<Database>,
    Path(id): Path<i64>,
    Json(req): Json<seasons::SeasonRequest>,
) -> Result<Json<RatingRun>> {
    db.run(move |c| seasons::change(c, id, req, true))
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeasonFilter {
    season_id: Option<i64>,
}

async fn client_seen(
    State(db): State<Database>,
    Json(account): Json<ClientAccount>,
) -> Result<StatusCode> {
    db.run(move |c| insights::client_seen(c, &account.puuid))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn matchups(
    State(db): State<Database>,
    Query(filter): Query<SeasonFilter>,
    Json(account): Json<ClientAccount>,
) -> Result<Json<MatchupsResponse>> {
    db.read(move |c| insights::matchups_for(c, &account.puuid, filter.season_id))
        .await
        .map(Json)
}

async fn custom_matches(
    State(db): State<Database>,
    Query(query): Query<CustomMatchQuery>,
) -> Result<Json<CustomMatchesResponse>> {
    db.read(move |c| insights::custom_matches(c, query))
        .await
        .map(Json)
}

async fn create(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
    Json(req): Json<CreatePlayerRequest>,
) -> Result<Json<PlayerProfile>> {
    db.run(move |c| service::create(c, req, role))
        .await
        .map(Json)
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
    db.run(move |c| service::bind(c, &id, req, AuthRole::Admin))
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnbindQuery {
    expected_player_id: Option<String>,
}

async fn unbind(
    State(db): State<Database>,
    Path(puuid): Path<String>,
    Query(query): Query<UnbindQuery>,
) -> Result<StatusCode> {
    let owner = query
        .expected_player_id
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::Bad("解绑必须提供已核对的玩家 ID".into()))?;
    db.run(move |c| service::unbind(c, &puuid, &owner)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn known(
    State(db): State<Database>,
    Json(req): Json<KnownIdsRequest>,
) -> Result<Json<KnownIdsResponse>> {
    db.read(move |c| service::known(c, req)).await.map(Json)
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
    db.read(move |c| service::record(c, &id, query))
        .await
        .map(Json)
}

async fn detail(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
    Path((platform, game)): Path<(String, i64)>,
) -> Result<Json<MatchDetailResponse>> {
    db.read(move |c| service::detail(c, &platform, game, role))
        .await
        .map(Json)
}

async fn resolve(
    State(db): State<Database>,
    Json(req): Json<LobbyResolveRequest>,
) -> Result<Json<LobbyResolveResponse>> {
    db.read(move |c| lobby::resolve(c, req)).await.map(Json)
}

async fn balance(
    State(db): State<Database>,
    Json(req): Json<BalanceRequest>,
) -> Result<Json<BalanceResponse>> {
    db.read(move |c| lobby::balance(c, req)).await.map(Json)
}

async fn register(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
    Json(req): Json<RegistrationRequest>,
) -> Result<Json<LobbyRegistration>> {
    db.run(move |c| lobby::register(c, req, role))
        .await
        .map(Json)
}

async fn registration(
    State(db): State<Database>,
    Path(id): Path<String>,
) -> Result<Json<LobbyRegistration>> {
    db.read(move |c| lobby::status(c, &id)).await.map(Json)
}

async fn cancel_registration(
    State(db): State<Database>,
    Extension(role): Extension<AuthRole>,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    db.run(move |c| lobby::cancel(c, &id, role)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reviews(State(db): State<Database>) -> Result<Json<Vec<ReviewItem>>> {
    db.read(service::reviews).await.map(Json)
}

async fn guests(State(db): State<Database>) -> Result<Json<Vec<GuestSummary>>> {
    db.read(service::guests).await.map(Json)
}

async fn audit_log(State(db): State<Database>) -> Result<Json<Vec<AuditEntry>>> {
    db.read(service::audit_log).await.map(Json)
}

async fn rules(State(db): State<Database>) -> Result<Json<Vec<RatingRuleVersion>>> {
    db.read(rating_jobs::rules).await.map(Json)
}

async fn runs(State(db): State<Database>) -> Result<Json<Vec<RatingRun>>> {
    db.read(rating_jobs::list).await.map(Json)
}

async fn run(State(db): State<Database>, Path(id): Path<String>) -> Result<Json<RatingRun>> {
    db.read(move |c| rating_jobs::get(c, &id)).await.map(Json)
}

async fn diff(State(db): State<Database>, Path(id): Path<String>) -> Result<Json<RunDiff>> {
    db.read(move |c| rating_jobs::diff(c, &id)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviewRequest {
    reason: String,
    config: Option<ScoringConfig>,
    rating_protocol: Option<u32>,
    season_protocol: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rationale {
    reason: String,
    rating_protocol: Option<u32>,
    season_protocol: Option<u32>,
}

async fn queue(
    State(db): State<Database>,
    Json(req): Json<PreviewRequest>,
) -> Result<Json<RatingRun>> {
    rating_jobs::queue_with_seasons(
        db,
        req.reason,
        req.config,
        None,
        req.rating_protocol,
        req.season_protocol,
    )
    .await
    .map(Json)
}

async fn rollback(
    State(db): State<Database>,
    Path(id): Path<String>,
    Json(req): Json<Rationale>,
) -> Result<Json<RatingRun>> {
    rating_jobs::queue_with_seasons(
        db,
        req.reason,
        None,
        Some(id),
        req.rating_protocol,
        req.season_protocol,
    )
    .await
    .map(Json)
}

async fn publish(
    State(db): State<Database>,
    Path(id): Path<String>,
    Json(req): Json<Rationale>,
) -> Result<Json<RatingRun>> {
    db.run(move |c| {
        rating_jobs::publish_with_seasons(
            c,
            &id,
            &req.reason,
            req.rating_protocol,
            req.season_protocol,
        )
    })
    .await
    .map(Json)
}

async fn rating_status(State(db): State<Database>) -> Result<Json<RatingStatusResponse>> {
    db.read(recalculation::status).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetryRequest {
    task_id: String,
}

async fn retry_recalculation(
    State(db): State<Database>,
    Json(req): Json<RetryRequest>,
) -> Result<Json<RatingStatusResponse>> {
    db.run(move |c| recalculation::retry(c, &req.task_id))
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionRequest {
    #[serde(deserialize_with = "explicit_override")]
    manual_override: Option<bool>,
    reason: String,
    #[serde(default)]
    auto_apply: bool,
    run_id: Option<String>,
    roster_revision: Option<i64>,
    review_revision: Option<i64>,
}

fn explicit_override<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<bool>, D::Error> {
    Option::<bool>::deserialize(d)
}

async fn override_match(
    State(db): State<Database>,
    Path((p, game)): Path<(String, i64)>,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<MatchDetailResponse>> {
    db.run(move |c| {
        let decision = MatchOverrideRequest {
            manual_override: req.manual_override,
            reason: req.reason,
        };
        if !req.auto_apply {
            return service::set_override(c, &p, game, decision);
        }
        let base = db::active(c)?;
        if req.run_id.as_ref() != Some(&base.id)
            || req.roster_revision != Some(base.roster_revision)
            || req.review_revision != Some(base.revision)
        {
            return Err(ApiError::ConflictMsg(
                "战报、名单或正式批次已变化，请刷新后重新核对".into(),
            ));
        }
        service::automatic_override(c, &p, game, decision)
    })
    .await
    .map(Json)
}

async fn identity(
    State(db): State<Database>,
    Path((p, game, slot)): Path<(String, i64, i32)>,
    Json(req): Json<service::IdentityRequest>,
) -> Result<Json<Value>> {
    db.run(move |c| service::set_identity(c, &p, game, slot, req))
        .await?;
    Ok(Json(json!({"pendingReview":true})))
}
