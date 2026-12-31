use axum::{body::Body, http::Request, Router};
use http_body_util::BodyExt;
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tower::ServiceExt;
use zhenxin_core::*;
use zhenxin_server::{router, Config};

pub const RUNS: &str = "/api/v2/admin/rating-runs";
pub const SEASONS: &str = "/api/v2/seasons";
pub const ADMIN_SEASONS: &str = "/api/v2/admin/seasons";
pub const PREVIEW: &str = "/api/v2/admin/seasons/preview";
pub const ROSTER: &str = "/api/v2/roster";
pub const MATCHUPS: &str = "/api/v2/matchups";
pub const CUSTOM: &str = "/api/v2/matches/custom";
pub const MEMBER: &str = "synthetic-member";
pub const ADMIN: &str = "synthetic-admin";
pub const HOUR: i64 = 3_600_000;
pub const STEP: i64 = 2 * HOUR;
pub const DURATION: i32 = 1800;

pub struct Sandbox {
    config: Config,
    _dir: tempfile::TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            config: Config {
                member_token: MEMBER.into(),
                admin_token: ADMIN.into(),
                database_path: dir.path().join("seasons.sqlite3"),
                bind_addr: "127.0.0.1:0".parse().unwrap(),
            },
            _dir: dir,
        }
    }

    pub fn router(&self) -> Router {
        self.try_router().expect("打开隔离测试库并初始化真实路由")
    }

    pub fn try_router(&self) -> zhenxin_server::error::Result<Router> {
        router(self.config.clone())
    }

    pub fn sqlite(&self) -> Connection {
        let db = Connection::open(&self.config.database_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }

    pub async fn advance(&self, at: i64) -> bool {
        let db = zhenxin_server::db::Database::open(&self.config.database_path).unwrap();
        db.run(move |tx| zhenxin_server::seasons::advance(tx, at))
            .await
            .unwrap()
    }
}

pub async fn request(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
    expected: u16,
) -> String {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if !token.is_empty() {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(status, expected, "{method} {path}: {text}");
    text
}

pub async fn json_request<T: DeserializeOwned>(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
    expected: u16,
) -> T {
    let text = request(app, method, path, token, body, expected).await;
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("{method} {path}: {err}: {text}"))
}

pub async fn error(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
    expected: u16,
    message: &str,
) {
    let result: Value = json_request(app, method, path, token, body, expected).await;
    assert!(
        result["error"]
            .as_str()
            .is_some_and(|err| err.contains(message)),
        "{method} {path}: {result}（应包含 {message}）"
    );
    assert!(result.get("code").is_none(), "{method} {path}: {result}");
}

pub async fn get<T: DeserializeOwned>(app: &Router, path: &str) -> T {
    json_request(app, "GET", path, MEMBER, Value::Null, 200).await
}

pub async fn roster(app: &Router) -> RosterResponse {
    get(app, ROSTER).await
}

pub fn queued(upload: &IngestResponse) -> &AutoRecalculation {
    let task = upload
        .auto_recalculation
        .as_ref()
        .expect("战报未加入自动重算");
    assert!(task.is_pending(), "{task:?}");
    assert!(task.pending_count > 0);
    assert!(!task.task_id.is_empty());
    task
}

pub async fn await_recalculation(app: &Router, task_id: &str) -> RatingStatusResponse {
    timeout(Duration::from_secs(15), async {
        loop {
            let status: RatingStatusResponse = get(app, "/api/v2/rating-status").await;
            let task = &status.auto_recalculation;
            match task.status.as_str() {
                "idle" => {
                    assert_eq!(task.pending_count, 0);
                    assert!(task.last_success_at.is_some(), "{task_id}: {status:?}");
                    return status;
                }
                "queued" | "running" | "retrying" => {
                    assert_eq!(task.task_id, task_id);
                    sleep(Duration::from_millis(25)).await;
                }
                _ => panic!("自动重算异常：{status:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等待自动重算 {task_id} 超时"))
}

pub async fn standings(app: &Router, id: i64) -> RosterResponse {
    let board: RosterResponse = get(app, &format!("{SEASONS}/{id}/standings")).await;
    assert_eq!(board.season_id, Some(id));
    board
}

pub async fn list(app: &Router) -> Vec<SeasonSummary> {
    get(app, SEASONS).await
}

pub fn ids(seasons: &[SeasonSummary]) -> Vec<i64> {
    seasons.iter().map(|row| row.season.id).collect()
}

pub async fn detail(app: &Router, id: i64) -> MatchDetailResponse {
    get(app, &format!("/api/v2/matches/CN/{id}")).await
}

pub async fn ingest(app: &Router, matches: &[MatchIngestPayload]) -> IngestResponse {
    json_request(
        app,
        "POST",
        "/api/v2/matches/ingest",
        MEMBER,
        json!({"matches": matches}),
        200,
    )
    .await
}

pub fn protocols() -> Value {
    json!({"reason": "核对合成战报", "ratingProtocol": 3, "seasonProtocol": 1})
}

pub fn edit(run: &str) -> Value {
    let mut body = protocols();
    body["runId"] = json!(run);
    body
}

pub fn plan(run: &str, start: i64, end: Option<i64>) -> Value {
    let mut body = edit(run);
    body["startMs"] = json!(start);
    body["endMs"] = json!(end);
    body
}

pub async fn preview(app: &Router, start: i64, end: Option<i64>) -> RatingRun {
    let base = roster(app).await.run_id;
    let run: RatingRun =
        json_request(app, "POST", PREVIEW, ADMIN, plan(&base, start, end), 200).await;
    assert_eq!(run.parent_id.as_deref(), Some(base.as_str()));
    assert_eq!(run.status, "ready");
    assert!(!run.active);
    run
}

pub async fn rating_preview(app: &Router, body: Value) -> RatingRun {
    let queued: RatingRun = json_request(app, "POST", RUNS, ADMIN, body, 200).await;
    timeout(Duration::from_secs(10), async {
        loop {
            let run: RatingRun = json_request(
                app,
                "GET",
                &format!("{RUNS}/{}", queued.id),
                ADMIN,
                Value::Null,
                200,
            )
            .await;
            match run.status.as_str() {
                "ready" => return run,
                "queued" | "running" => sleep(Duration::from_millis(10)).await,
                _ => panic!("试算未就绪：{run:?}"),
            }
        }
    })
    .await
    .expect("评分试算未在 10 秒内完成")
}

pub async fn publish(app: &Router, candidate: &str, body: Value) -> RatingRun {
    let run = write_published(app, "POST", &format!("{RUNS}/{candidate}/publish"), body).await;
    assert_eq!(run.id, candidate);
    run
}

pub async fn write_published(app: &Router, method: &str, path: &str, body: Value) -> RatingRun {
    let run: RatingRun = json_request(app, method, path, ADMIN, body, 200).await;
    assert!(run.active);
    assert_eq!(run.status, "published");
    assert_eq!(roster(app).await.run_id, run.id);
    run
}

pub async fn enable_v3(app: &Router) -> RatingRun {
    let run = rating_preview(
        app,
        json!({"reason": "启用第五版", "ratingProtocol": 3, "config": {"algorithm": "v3"}}),
    )
    .await;
    publish(
        app,
        &run.id,
        json!({"reason": "发布第五版", "ratingProtocol": 3}),
    )
    .await
}

pub async fn enable_seasons(app: &Router, start: i64, end: Option<i64>) -> RatingRun {
    let run = preview(app, start, end).await;
    publish(app, &run.id, protocols()).await
}

pub fn puuid(n: i32) -> String {
    format!("synthetic-season-{n}")
}

pub async fn seed(app: &Router, players: impl IntoIterator<Item = i32>) {
    for n in players {
        let player: PlayerProfile = json_request(
            app,
            "POST",
            "/api/v2/roster/players",
            MEMBER,
            json!({"puuid":puuid(n),"platformId":"CN","gameName":format!("Synthetic{n}"),
                "tagLine":"TEST","displayName":format!("测试成员 {n}")}),
            200,
        )
        .await;
        assert!(!player.pending_review);
    }
}

pub fn player(board: &RosterResponse, n: i32) -> &PlayerProfile {
    let account = puuid(n);
    board
        .players
        .iter()
        .find(|p| p.accounts.iter().any(|a| a.puuid == account))
        .unwrap_or_else(|| panic!("赛季 {:?} 的榜单缺少合成成员 {n}", board.season_id))
}

pub fn kiwi(id: i64, end: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: end - i64::from(DURATION) * 1000,
        game_duration: DURATION,
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        queue_id: 3270,
        map_id: 12,
        collector_version: COLLECTOR_VERSION,
        participants: (1..=10)
            .map(|slot| IngestParticipant {
                participant_id: slot,
                team_id: if slot <= 5 { 100 } else { 200 },
                win: slot <= 5,
                puuid: puuid(slot),
                champion_id: slot,
                kills: 6 - (slot - 1) % 5,
                deaths: 2,
                assists: 3 + (slot - 1) % 5,
                gold_earned: 10_000 + (slot - 1) % 5 * 350,
                total_damage_to_champions: 15_000 + (slot - 1) % 5 * 1700,
                total_damage_taken: 12_000,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}
