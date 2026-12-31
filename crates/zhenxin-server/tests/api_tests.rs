use axum::{body::Body, http::Request, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tower::ServiceExt;
use zhenxin_core::*;
use zhenxin_server::{router, Config};

const RUNS: &str = "/api/v2/admin/rating-runs";
const REGISTER: &str = "/api/v2/lobby/registrations";
const BALANCE: &str = "/api/v2/lobby/balance";
const INGEST: &str = "/api/v2/matches/ingest";

fn setup() -> (tempfile::TempDir, Router) {
    let tmp = tempfile::tempdir().unwrap();
    let app = router(test_config(&tmp)).unwrap();
    (tmp, app)
}

fn test_config(tmp: &tempfile::TempDir) -> Config {
    Config {
        member_token: "member".into(),
        admin_token: "admin".into(),
        database_path: tmp.path().join("test.sqlite3"),
        bind_addr: "127.0.0.1:0".parse().unwrap(),
    }
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
    expected: u16,
) -> Value {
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
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

async fn read(app: &Router, path: &str) -> Value {
    call(app, "GET", path, "member", Value::Null, 200).await
}

async fn admin_get(app: &Router, path: &str) -> Value {
    call(app, "GET", path, "admin", Value::Null, 200).await
}

async fn roster(app: &Router) -> RosterResponse {
    serde_json::from_value(read(app, "/api/v2/roster").await).unwrap()
}

async fn rating_status(app: &Router) -> RatingStatusResponse {
    serde_json::from_value(read(app, "/api/v2/rating-status").await).unwrap()
}

fn queued(task: &Option<AutoRecalculation>) -> &AutoRecalculation {
    let task = task.as_ref().expect("响应未附带自动重算任务");
    assert!(task.is_pending(), "{task:?}");
    assert!(!task.task_id.is_empty());
    assert!(task.pending_count > 0, "{task:?}");
    task
}

async fn await_recalculation(app: &Router, task_id: &str) -> RatingStatusResponse {
    timeout(Duration::from_secs(15), async {
        let mut status = rating_status(app).await;
        loop {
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
                _ => panic!("自动重算异常: {status:?}"),
            }
            status = rating_status(app).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等待自动重算 {task_id} 超时"))
}

async fn detail(app: &Router, id: i64) -> MatchDetailResponse {
    serde_json::from_value(read(app, &format!("/api/v2/matches/CN/{id}")).await).unwrap()
}

async fn admin_detail(app: &Router, id: i64) -> MatchDetailResponse {
    serde_json::from_value(admin_get(app, &format!("/api/v2/matches/CN/{id}")).await).unwrap()
}

fn slot(game: &MatchDetailResponse, id: i32) -> &ParticipantRatingDelta {
    game.deltas.iter().find(|d| d.participant_id == id).unwrap()
}

async fn ingest(app: &Router, games: &[MatchIngestPayload]) -> IngestResponse {
    serde_json::from_value(call(app, "POST", INGEST, "member", json!({"matches":games}), 200).await)
        .unwrap()
}

async fn preview(app: &Router, config: Option<ScoringConfig>) -> (String, RunDiff) {
    let mut request = json!({"reason":"核对试算结果"});
    if let Some(cfg) = config {
        request["config"] = json!(cfg);
    }
    let run: RatingRun =
        serde_json::from_value(call(app, "POST", RUNS, "admin", request, 200).await).unwrap();
    await_preview(app, &run.id).await;
    let diff =
        serde_json::from_value(admin_get(app, &format!("{RUNS}/{}/diff", run.id)).await).unwrap();
    (run.id, diff)
}

async fn await_preview(app: &Router, id: &str) {
    let path = format!("{RUNS}/{id}");
    timeout(Duration::from_secs(10), async {
        loop {
            let status: RatingRun = serde_json::from_value(admin_get(app, &path).await).unwrap();
            assert_eq!(status.id, id);
            assert!(!status.active);
            match status.status.as_str() {
                "ready" => break,
                "queued" | "running" => sleep(Duration::from_millis(10)).await,
                _ => panic!("试算异常: {status:?}"),
            }
        }
    })
    .await
    .expect("等待试算完成超时");
}

async fn publish(app: &Router, id: &str) {
    let result: RatingRun = serde_json::from_value(
        call(
            app,
            "POST",
            &format!("{RUNS}/{id}/publish"),
            "admin",
            json!({"reason":"已确认变更"}),
            200,
        )
        .await,
    )
    .unwrap();
    assert_eq!(result.id, id);
    assert!(result.active);
    assert_eq!(result.status, "published");
    assert_eq!(roster(app).await.run_id, id);
}

fn account(i: i32) -> Value {
    json!({"puuid":format!("p{i}"),"platformId":"CN","gameName":format!("G{i}"),"tagLine":"123"})
}

async fn add(app: &Router, i: i32) -> PlayerProfile {
    let mut body = account(i);
    body["displayName"] = json!(format!("P{i}"));
    serde_json::from_value(call(app, "POST", "/api/v2/roster/players", "member", body, 200).await)
        .unwrap()
}

async fn seed(app: &Router) -> Vec<String> {
    let mut ids = vec![];
    for i in [1, 2, 3, 6, 7, 8] {
        ids.push(add(app, i).await.id);
    }
    ids
}

fn game(id: i64) -> MatchIngestPayload {
    let participants = (1..=10)
        .map(|i| IngestParticipant {
            participant_id: i,
            team_id: if i <= 5 { 100 } else { 200 },
            win: i <= 5,
            puuid: format!("p{i}"),
            champion_id: i,
            kills: i,
            assists: 1,
            deaths: 2,
            gold_earned: 10_000,
            total_damage_to_champions: i * 3000,
            total_damage_taken: 12_000,
            ..Default::default()
        })
        .collect();
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: 1_700_000_000_000 + id * 2_000_000,
        game_duration: 1800,
        game_mode: "CLASSIC".into(),
        game_type: "MATCHED_GAME".into(),
        participants,
        ..Default::default()
    }
}

fn kiwi(id: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        queue_id: 3270,
        map_id: 12,
        collector_version: COLLECTOR_VERSION,
        ..game(id)
    }
}

fn final_fight(id: i64) -> MatchIngestPayload {
    let mut g = kiwi(id);
    for p in &mut g.participants {
        p.kills = if p.participant_id == 1 { 5 } else { 0 };
        p.assists = if p.participant_id == 2 { 5 } else { 0 };
        p.deaths = i32::from(!p.win);
        p.capture.time_ccing_others = Some(p.participant_id * 3);
    }
    g.game_ended_in_surrender = Some(false);
    g.timeline = Some(MatchTimeline {
        end_ms: 1_800_000,
        kills: (0..5)
            .map(|i| ChampionKill {
                timestamp_ms: 1_770_000 + [0, 4_000, 6_000, 8_000, 10_000][i],
                killer_id: 1,
                victim_id: 6 + i as i32,
                assists: vec![2],
            })
            .collect(),
        buildings: vec![BuildingKill {
            timestamp_ms: 1_789_000,
            killer_id: 2,
            team_id: 200,
            ..Default::default()
        }],
    });
    g
}

async fn v3_candidate(app: &Router) -> (String, RunDiff) {
    let request = json!({"reason":"核对第五版","ratingProtocol":3,"config":{"algorithm":"v3"}});
    let run: RatingRun =
        serde_json::from_value(call(app, "POST", RUNS, "admin", request, 200).await).unwrap();
    assert!(run.rule_version.starts_with("rating-v3."));
    await_preview(app, &run.id).await;
    let diff =
        serde_json::from_value(admin_get(app, &format!("{RUNS}/{}/diff", run.id)).await).unwrap();
    (run.id, diff)
}

async fn confirm_v3(app: &Router, id: &str, status: u16) {
    call(
        app,
        "POST",
        &format!("{RUNS}/{id}/publish"),
        "admin",
        json!({"ratingProtocol":3,"reason":"核对结果"}),
        status,
    )
    .await;
}

#[test]
fn old_snapshots_default_to_v2_and_v3_parameters_are_frozen() {
    let old: ScoringConfig = serde_json::from_value(json!({"minDurationSecs":525})).unwrap();
    assert_eq!(old.algorithm, RatingAlgorithm::V2);
    assert!(serde_json::to_value(&old)
        .unwrap()
        .get("algorithm")
        .is_none());
    assert_eq!(
        serde_json::from_value::<PlayerRating>(json!({"gamesCount":10}))
            .unwrap()
            .streak_points,
        0
    );
    let old_event: SkillEvent = serde_json::from_value(json!({
        "muBefore":25,"muAfter":26,"sigmaBefore":8,"sigmaAfter":7,
        "personalResidual":0,"outcomeResidual":0,"personalDelta":0,"outcomeDelta":40
    }))
    .unwrap();
    assert!(old_event.v3.is_none());
    let mut v3 = ScoringConfig {
        min_duration_secs: 525,
        ..ScoringConfig::v3()
    };
    assert!(v3.validate().is_ok());
    v3.outcome_min = 0.40;
    assert!(v3.validate().is_err());
    assert!(serde_json::from_value::<ScoringConfig>(json!({"algorithm":"v4"})).is_err());
}

#[tokio::test]
async fn v3_empty_database_health_and_preview_do_not_activate_rules() {
    let app = router(Config {
        member_token: "member".into(),
        admin_token: "admin".into(),
        database_path: ":memory:".into(),
        bind_addr: "127.0.0.1:0".parse().unwrap(),
    })
    .unwrap();
    let health = call(&app, "GET", "/api/health", "", Value::Null, 200).await;
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(health["apiVersion"], API_VERSION);
    assert_eq!(health["ratingState"], "active");
    let old = roster(&app).await;
    let (id, diff) = v3_candidate(&app).await;
    assert_eq!(diff.v3, Some(V3Coverage::default()));
    assert_eq!(roster(&app).await, old);
    let rules: Vec<RatingRuleVersion> =
        serde_json::from_value(admin_get(&app, "/api/v2/admin/rating-rules").await).unwrap();
    assert_eq!(rules.len(), 2);
    assert!(rules
        .iter()
        .all(|rule| rule.active == (rule.id == old.rule_version)
            && rule_algorithm(&rule.id) == Some(rule.config.algorithm)));
    call(
        &app,
        "POST",
        &format!("{RUNS}/{id}/publish"),
        "member",
        json!({"reason":"成员不能发布","ratingProtocol":3}),
        403,
    )
    .await;
    assert_eq!(roster(&app).await, old);
}

#[tokio::test]
async fn v3_preview_isolated_auto_replay_restart_and_revert_keep_new_games() {
    let (tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[final_fight(1), kiwi(2)]).await;
    let original = roster(&app).await;
    assert!(original.rule_version.starts_with("rating-v2."));
    let legacy = json!({"reason":"旧版请求"});
    call(
        &app,
        "POST",
        RUNS,
        "admin",
        json!({"reason":"无能力声明","config":{"algorithm":"v3"}}),
        400,
    )
    .await;
    let mixed = json!({"reason":"混入旧权重","ratingProtocol":3,
        "config":{"algorithm":"v3","outcomeMax":0.4}});
    call(&app, "POST", RUNS, "admin", mixed, 400).await;
    let (stale, _) = v3_candidate(&app).await;
    assert_eq!(roster(&app).await, original);
    assert!(slot(&admin_detail(&app, 1).await, 1)
        .contribution
        .as_ref()
        .unwrap()
        .v3
        .is_none());
    call(&app, "POST", RUNS, "admin", legacy.clone(), 400).await;
    call(
        &app,
        "POST",
        &format!("{RUNS}/{stale}/publish"),
        "admin",
        legacy.clone(),
        400,
    )
    .await;
    let mut incomplete = kiwi(3);
    incomplete.participants[0].capture.assists = FieldQuality::Missing;
    ingest(&app, &[incomplete]).await;
    let v2 = roster(&app).await;
    assert_eq!(v2.rule_version, original.rule_version);
    confirm_v3(&app, &stale, 409).await;
    let (candidate, diff) = v3_candidate(&app).await;
    assert_eq!(
        diff.v3,
        Some(V3Coverage {
            rated: 3,
            timeline: 1,
            control: 1,
            outcome_only: 1,
            late_penalties: 1
        })
    );
    assert!(diff
        .players
        .iter()
        .any(|p| p.before_streak_points == 0 && p.after_streak_points == 2));
    confirm_v3(&app, &candidate, 200).await;
    let published = roster(&app).await;
    assert_eq!(published.config, ScoringConfig::v3());
    assert_eq!(published.run_id, candidate);
    let first = admin_detail(&app, 1).await;
    let c = |slot_id| {
        slot(&first, slot_id)
            .contribution
            .as_ref()
            .unwrap()
            .v3
            .as_ref()
            .unwrap()
    };
    assert_eq!(c(6).late_penalty, 0.35);
    assert_eq!(c(2).evidence.as_ref().unwrap().pushes, 1);
    assert!((c(2).event_bonus - 0.15).abs() < 1e-12);
    assert_eq!(
        first.deltas.iter().map(|d| d.delta.unwrap()).sum::<i32>(),
        0
    );
    assert!(first
        .deltas
        .iter()
        .all(|d| d.event.as_ref().unwrap().v3.is_some()));
    assert!(slot(&detail(&app, 1).await, 4).event.is_none()); // 访客仍不公开能力。
    let second = admin_detail(&app, 2).await;
    for code in ["TIMELINE_UNAVAILABLE", "CONTROL_UNAVAILABLE"] {
        assert!(second.decision.reason_codes.iter().any(|s| s == code));
    }
    let third = admin_detail(&app, 3).await;
    assert!(third.deltas.iter().all(|d| d.contribution.is_none()
        && d.event.as_ref().unwrap().v3.as_ref().unwrap().adjustment == 0.0));
    drop(app);
    let app = router(test_config(&tmp)).unwrap();
    assert_eq!(roster(&app).await, published);
    let (repeat, diff) = v3_candidate(&app).await;
    assert!(diff.players.is_empty() && diff.matches.is_empty());
    confirm_v3(&app, &repeat, 200).await;
    assert_eq!(roster(&app).await.rule_version, published.rule_version);
    assert_eq!(admin_detail(&app, 1).await.deltas, first.deltas);
    ingest(&app, &[final_fight(4)]).await;
    let current = roster(&app).await;
    assert_eq!(current.rule_version, published.rule_version);
    assert_eq!(
        slot(&admin_detail(&app, 4).await, 1)
            .event
            .as_ref()
            .unwrap()
            .v3
            .as_ref()
            .unwrap()
            .streak,
        4
    );
    let rollback = format!("{RUNS}/{}/rollback", v2.run_id);
    call(&app, "POST", &rollback, "admin", legacy, 400).await;
    let response = call(
        &app,
        "POST",
        &rollback,
        "admin",
        json!({"reason":"回退规则","ratingProtocol":3}),
        200,
    )
    .await;
    let id = response["id"].as_str().unwrap();
    await_preview(&app, id).await;
    assert_eq!(roster(&app).await, current);
    confirm_v3(&app, id, 200).await;
    let restored = roster(&app).await;
    assert_eq!(restored.rule_version, v2.rule_version);
    assert_eq!(restored.valid_matches, 4);
    assert!(slot(&admin_detail(&app, 4).await, 1)
        .event
        .as_ref()
        .unwrap()
        .v3
        .is_none());
}

#[tokio::test]
async fn v3_corrupt_pool_cannot_replace_active_board() {
    let (tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[final_fight(1)]).await;
    let old = roster(&app).await;
    let (id, _) = v3_candidate(&app).await;
    let db = rusqlite::Connection::open(test_config(&tmp).database_path).unwrap();
    let changed = db
        .execute(
            "UPDATE rating_events SET delta_json=json_set(delta_json,'$.delta',-51)
         WHERE run_id=?1 AND participant_id=1",
            [&id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    confirm_v3(&app, &id, 400).await;
    assert_eq!(roster(&app).await, old);
}

#[tokio::test]
async fn legacy_routes_require_upgrade_even_with_valid_token() {
    let (_tmp, app) = setup();
    for (method, path) in [
        ("GET", "/api/auth/whoami"),
        ("GET", "/api/roster"),
        ("POST", "/api/roster/players"),
        ("POST", "/api/matches/known-ids"),
        ("POST", "/api/matches/ingest"),
        ("GET", "/api/players/p1/record"),
        ("GET", "/api/matches/CN/1"),
        ("POST", "/api/lobby/resolve"),
        ("PUT", "/api/admin/config"),
        ("POST", "/api/admin/recompute"),
        ("PATCH", "/api/admin/matches/CN/1/override"),
    ] {
        let error = call(&app, method, path, "admin", json!({}), 426).await;
        assert_eq!(error["code"], "CLIENT_UPGRADE_REQUIRED");
        assert!(error["minClientVersion"].is_string());
    }
    assert_eq!(roster(&app).await.api_version, API_VERSION);
}

#[tokio::test]
async fn role_boundaries() {
    let (_tmp, app) = setup();
    call(&app, "GET", "/api/health", "", Value::Null, 200).await;
    let mut req = account(1);
    req["displayName"] = json!("New player");
    for token in ["", "wrong"] {
        call(&app, "GET", "/api/v2/roster", token, Value::Null, 401).await;
        call(
            &app,
            "POST",
            "/api/v2/roster/players",
            token,
            req.clone(),
            401,
        )
        .await;
    }
    let player: PlayerProfile = serde_json::from_value(
        call(&app, "POST", "/api/v2/roster/players", "member", req, 200).await,
    )
    .unwrap();
    assert!(uuid::Uuid::parse_str(&player.id).is_ok());
    assert_eq!(player.display_name, "New player");
    assert_eq!(player.accounts[0].puuid, "p1");

    let player_path = format!("/api/v2/roster/players/{}", player.id);
    let accounts_path = format!("{player_path}/accounts");
    for (method, path) in [
        ("PATCH", player_path.as_str()),
        ("DELETE", player_path.as_str()),
        ("POST", accounts_path.as_str()),
        ("DELETE", "/api/v2/roster/accounts/abc"),
        ("GET", "/api/v2/admin/reviews"),
        ("GET", "/api/v2/admin/guests"),
        ("GET", "/api/v2/admin/audit"),
        ("GET", "/api/v2/admin/rating-rules"),
        ("POST", RUNS),
        ("GET", "/api/v2/admin/rating-runs/id"),
        ("GET", "/api/v2/admin/rating-runs/id/diff"),
        ("POST", "/api/v2/admin/rating-runs/id/publish"),
        ("POST", "/api/v2/admin/rating-runs/id/rollback"),
        ("PATCH", "/api/v2/admin/matches/CN/1/decision"),
        ("PUT", "/api/v2/admin/matches/CN/1/participants/1/identity"),
    ] {
        call(&app, method, path, "member", json!({}), 403).await;
    }
    for token in ["member", "admin"] {
        assert_eq!(
            call(&app, "GET", "/api/v2/auth/whoami", token, Value::Null, 200).await["role"],
            token
        );
    }
}

#[tokio::test]
async fn ingest_alias_replay_and_history() {
    let (_tmp, app) = setup();
    let id = seed(&app).await.remove(0);
    let replacement = add(&app, 11).await;
    let mut games = [kiwi(1), kiwi(2)];
    for g in &mut games {
        g.participants[0].puuid = "alt".into();
    }
    let inserted = ingest(&app, &games).await;
    assert_eq!((inserted.inserted, inserted.valid_custom), (2, 0));
    let before = roster(&app).await;
    assert_eq!(detail(&app, 1).await.decision.status, RatingStatus::Review);
    let mut alias = account(1);
    alias["puuid"] = json!("alt");
    alias["isPrimary"] = json!(true);
    let binding: PlayerProfile = serde_json::from_value(
        call(
            &app,
            "POST",
            &format!("/api/v2/roster/players/{id}/accounts"),
            "admin",
            alias,
            200,
        )
        .await,
    )
    .unwrap();
    assert!(!binding.pending_review);
    let task = queued(&binding.auto_recalculation);
    let staged = roster(&app).await;
    assert_eq!(staged.run_id, before.run_id);
    assert_eq!(staged.valid_matches, 0);
    assert!(staged
        .players
        .iter()
        .flat_map(|p| &p.accounts)
        .all(|a| a.puuid != "alt"));
    let run = await_recalculation(&app, &task.task_id).await.run_id;
    assert_ne!(run, before.run_id);
    assert_eq!(roster(&app).await.valid_matches, 2);
    assert!(detail(&app, 1).await.is_valid_custom);
    let rated = admin_detail(&app, 2).await;
    assert_eq!(rated.run_id, run);
    assert_eq!(rated.matched_roster_count, 6);
    assert_eq!(rated.deltas.len(), 10);
    assert!(rated
        .deltas
        .iter()
        .all(|p| p.event.is_some() && p.contribution.is_some() && p.delta.is_some()));
    assert_eq!(slot(&rated, 1).player_id.as_deref(), Some(id.as_str()));
    assert!(!slot(&rated, 10).is_roster_member);
    assert_eq!(
        slot(&rated, 10).score_before,
        slot(&admin_detail(&app, 1).await, 10).score_after
    );
    let public = detail(&app, 2).await;
    let public_guest = slot(&public, 10);
    assert!(
        public_guest.event.is_none()
            && public_guest.delta.is_none()
            && public_guest.contribution.is_some()
    );

    let history: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/alt/record?champion_id=1&page=2&page_size=1",
        )
        .await,
    )
    .unwrap();
    assert_eq!(history.run_id, run);
    assert_eq!(history.player.id, id);
    assert_eq!(history.player.accounts[0].puuid, "alt");
    assert!(history.player.accounts[0].is_primary);
    assert_eq!(history.player.rating.games_count, 2);
    assert_eq!(
        (history.total_matches, history.page, history.page_size),
        (2, 2, 1)
    );
    assert_eq!(history.matches.len(), 1);
    assert_eq!(history.matches[0].game_id, 1);
    assert_eq!(history.entries.len(), 2);
    assert_eq!(
        history.samples.iter().map(|s| s.limit).collect::<Vec<_>>(),
        [0, 100, 50, 20]
    );
    assert!(history.samples.iter().all(|s| s.stats.games_count == 2));

    let repeated = ingest(&app, &games).await;
    assert_eq!(repeated.skipped_existing, 2);
    assert!(!repeated.recomputed);
    assert_eq!(roster(&app).await.run_id, run);
    let known = call(
        &app,
        "POST",
        "/api/v2/matches/known-ids",
        "member",
        json!({"platformId":"CN","gameIds":[1,2,2,3]}),
        200,
    )
    .await;
    assert_eq!(known["knownGameIds"], json!([1, 2]));
    let lobby:LobbyResolveResponse = serde_json::from_value(call(&app,"POST","/api/v2/lobby/resolve","member",json!({"members":[
        {"puuid":"alt","gameName":"Alias","tagLine":"1"},{"puuid":"new","gameName":"New","tagLine":"2"},
        {"puuid":"p10","gameName":"Guest","tagLine":"3"}]}),200).await).unwrap();
    assert_eq!(lobby.run_id, run);
    assert_eq!(lobby.members[0].player_id.as_deref(), Some(id.as_str()));
    assert!(!lobby.members[1].is_roster_member);
    assert_eq!(lobby.members[1].score, lobby.display_base);
    assert_eq!(lobby.members[2].games_count, 2);
    assert_eq!(Some(lobby.members[2].score), slot(&rated, 10).score_after);

    let accounts = format!("/api/v2/roster/players/{id}/accounts");
    call(&app, "POST", &accounts, "admin", account(10), 409).await;
    assert_eq!(roster(&app).await.run_id, run);
    assert_eq!(rating_status(&app).await.auto_recalculation.status, "idle");

    call(
        &app,
        "DELETE",
        "/api/v2/roster/accounts/alt",
        "admin",
        Value::Null,
        400,
    )
    .await;
    call(
        &app,
        "DELETE",
        "/api/v2/roster/accounts/alt?expectedPlayerId=wrong",
        "admin",
        Value::Null,
        409,
    )
    .await;
    call(
        &app,
        "DELETE",
        &format!("/api/v2/roster/accounts/alt?expectedPlayerId={id}"),
        "admin",
        Value::Null,
        204,
    )
    .await;
    // 编辑区虽已解绑，正式批次仍将 alt 绑定到原成员。新的归属不能自动应用。
    let mixed: PlayerProfile = serde_json::from_value(
        call(
            &app,
            "POST",
            &format!("/api/v2/roster/players/{}/accounts", replacement.id),
            "admin",
            json!({"puuid":"alt","platformId":"CN","gameName":"Alt","tagLine":"123"}),
            200,
        )
        .await,
    )
    .unwrap();
    assert!(mixed.pending_review);
    assert!(mixed.auto_recalculation.is_none());
    assert_eq!(rating_status(&app).await.auto_recalculation.status, "idle");
    assert_eq!(
        slot(&detail(&app, 2).await, 1).player_id.as_deref(),
        Some(id.as_str())
    );
    call(
        &app,
        "DELETE",
        &format!(
            "/api/v2/roster/accounts/alt?expectedPlayerId={}",
            replacement.id
        ),
        "admin",
        Value::Null,
        204,
    )
    .await;
    let (unbind, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (2, 0));
    assert_eq!(roster(&app).await.valid_matches, 2);
    publish(&app, &unbind).await;
    let after = read(&app, &format!("/api/v2/players/{id}/record")).await;
    assert_eq!(after["totalMatches"], 0);
    assert_eq!(after["player"]["accounts"][0]["isPrimary"], true);
}

#[tokio::test]
async fn guest_history_moves_after_recalculation_but_archived_matches_do_not_block_enrollment() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut archived = game(1);
    archived.participants[9].puuid = "p11".into();
    ingest(&app, &[archived, kiwi(2), kiwi(3)]).await;
    let unrelated = add(&app, 11).await;
    assert!(!unrelated.pending_review);
    assert!(unrelated.auto_recalculation.is_none());
    let before = roster(&app).await;
    assert!(before
        .players
        .iter()
        .any(|p| p.id == unrelated.id && p.rating.games_count == 0));
    let guests: Vec<GuestSummary> =
        serde_json::from_value(admin_get(&app, "/api/v2/admin/guests").await).unwrap();
    let guest = guests.iter().find(|g| g.subject_id == "guest:p10").unwrap();
    assert_eq!(guest.games_count, 2);
    let enrolled = add(&app, 10).await;
    assert!(!enrolled.pending_review);
    let task = queued(&enrolled.auto_recalculation);
    let during = roster(&app).await;
    assert_eq!(during.run_id, before.run_id);
    assert_eq!(during.players, before.players);
    assert_eq!(during.recalculating_puuids, ["p10"]);
    assert_eq!(queued(&during.auto_recalculation).task_id, task.task_id);
    assert_eq!(
        slot(&admin_detail(&app, 3).await, 10).subject_id,
        guest.subject_id
    );
    let done = await_recalculation(&app, &task.task_id).await;
    let after = roster(&app).await;
    assert_eq!(after.run_id, done.run_id);
    assert_eq!(after.roster_revision, done.roster_revision);
    assert_ne!(after.run_id, before.run_id);
    assert_eq!(after.valid_matches, before.valid_matches);
    assert!(after.recalculating_puuids.is_empty());
    let official = after.players.iter().find(|p| p.id == enrolled.id).unwrap();
    assert_eq!(official.rating.games_count, 2);
    assert_eq!(official.rating.display_score, guest.display_score);
    for id in [2, 3] {
        let d = detail(&app, id).await;
        assert_eq!(slot(&d, 10).subject_id, enrolled.id);
        assert_eq!(d.deltas.len(), 10);
    }
    let guests: Vec<GuestSummary> =
        serde_json::from_value(admin_get(&app, "/api/v2/admin/guests").await).unwrap();
    assert!(guests.iter().all(|g| g.subject_id != "guest:p10"));
}

#[tokio::test]
async fn qualification_and_single_game_identity_are_staged_not_global() {
    let (_tmp, app) = setup();
    let players = seed(&app).await;
    let substitute = add(&app, 11).await;
    let mut insufficient = kiwi(1);
    insufficient.participants[0].puuid = "outside".into();
    ingest(&app, &[insufficient, kiwi(2), kiwi(3)]).await;
    let reviews: Vec<ReviewItem> =
        serde_json::from_value(admin_get(&app, "/api/v2/admin/reviews").await).unwrap();
    assert!(reviews
        .iter()
        .any(|m| m.game_id == 1 && m.blue_roster == 2 && m.red_roster == 3));
    let decision = "/api/v2/admin/matches/CN/1/decision";
    let identity = "/api/v2/admin/matches/CN/2/participants/1/identity";
    let change = json!({"subjectId":substitute.id,"reason":"本场借号"});
    let include = json!({"manualOverride":true,"reason":"核实为替补内战"});
    call(&app, "PATCH", decision, "member", include.clone(), 403).await;
    call(&app, "PUT", identity, "member", change.clone(), 403).await;
    call(
        &app,
        "PATCH",
        decision,
        "admin",
        json!({"manualOverride":true,"reason":" "}),
        400,
    )
    .await;
    let pending: MatchDetailResponse =
        serde_json::from_value(call(&app, "PATCH", decision, "admin", include, 200).await).unwrap();
    assert!(!pending.is_valid_custom);
    // 旧管理员的单局审核 PATCH 不带 autoApply，继续只暂存决定。
    assert!(pending.auto_recalculation.is_none());
    assert_eq!(rating_status(&app).await.auto_recalculation.status, "idle");
    call(&app, "PUT", identity, "admin", change, 200).await;
    let (run, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (2, 3));
    assert_eq!(slot(&detail(&app, 2).await, 1).subject_id, players[0]);
    assert!(!detail(&app, 1).await.is_valid_custom);
    publish(&app, &run).await;
    assert_eq!(detail(&app, 1).await.manual_override, Some(true));
    assert!(detail(&app, 1).await.is_valid_custom);
    let corrected = detail(&app, 2).await;
    assert_eq!(slot(&corrected, 1).subject_id, substitute.id);
    assert_eq!(slot(&corrected, 1).puuid, "p1");
    assert_eq!(slot(&detail(&app, 3).await, 1).subject_id, players[0]);
    for (flag, expected) in [
        (Some(false), RatingStatus::Archived),
        (None, RatingStatus::Review),
    ] {
        let before = detail(&app, 1).await;
        let current: MatchDetailResponse = serde_json::from_value(
            call(
                &app,
                "PATCH",
                decision,
                "admin",
                json!({"manualOverride":flag,"reason":"调整判定"}),
                200,
            )
            .await,
        )
        .unwrap();
        assert_eq!(current.manual_override, before.manual_override);
        let (run, _) = preview(&app, None).await;
        publish(&app, &run).await;
        let result = detail(&app, 1).await;
        assert_eq!(result.manual_override, flag);
        assert_eq!(result.decision.status, expected);
        assert!(result.deltas.iter().all(|p| p.delta.is_none()));
    }
    call(
        &app,
        "PUT",
        identity,
        "admin",
        json!({"subjectId":null,"reason":"恢复账号原主人"}),
        200,
    )
    .await;
    let (run, _) = preview(&app, None).await;
    publish(&app, &run).await;
    assert_eq!(slot(&detail(&app, 2).await, 1).subject_id, players[0]);
}

#[tokio::test]
async fn admin_cannot_force_invalid_games_into_the_pool() {
    let (_tmp, app) = setup();
    let mut games = (1..=6).map(kiwi).collect::<Vec<_>>();
    games[0].queue_id = 2400;
    games[1].game_duration = 419;
    games[2].participants[0].early_surrender = true;
    games[3]
        .participants
        .retain(|p| !matches!(p.participant_id, 5 | 10));
    games[4].participants[0].win = false;
    games[5].game_type.clear();
    ingest(&app, &games).await;
    for g in games {
        let path = format!("/api/v2/admin/matches/CN/{}/decision", g.game_id);
        call(
            &app,
            "PATCH",
            &path,
            "admin",
            json!({"manualOverride":true,"reason":"不允许绕开硬条件"}),
            400,
        )
        .await;
        assert_eq!(detail(&app, g.game_id).await.manual_override, None);
    }
    assert_eq!(roster(&app).await.valid_matches, 0);
}

#[tokio::test]
async fn batch_is_atomic_and_platform_scoped() {
    let (_tmp, app) = setup();
    let mut invalid = game(2);
    invalid.participants[1].participant_id = 1;
    let path = "/api/v2/matches/ingest";
    call(
        &app,
        "POST",
        path,
        "member",
        json!({"matches":[game(1),invalid]}),
        409,
    )
    .await;
    assert_eq!(read(&app, "/api/v2/roster").await["totalMatches"], 0);
    let mut other = game(1);
    other.platform_id = "EUW1".into();
    let result = call(
        &app,
        "POST",
        path,
        "member",
        json!({"matches":[game(1),other]}),
        200,
    )
    .await;
    assert_eq!(result["inserted"], 2);
}

#[tokio::test]
async fn invalid_config_and_duplicate_account_roll_back() {
    let (_tmp, app) = setup();
    let mut data = account(1);
    data["displayName"] = json!("Alpha");
    let profile = call(
        &app,
        "POST",
        "/api/v2/roster/players",
        "admin",
        data.clone(),
        200,
    )
    .await;
    data["displayName"] = json!("Beta");
    call(&app, "POST", "/api/v2/roster/players", "admin", data, 409).await;
    call(
        &app,
        "POST",
        RUNS,
        "admin",
        json!({"reason":"无效权重", "config":{"outcomeMax":0.51}}),
        400,
    )
    .await;
    let roster = read(&app, "/api/v2/roster").await;
    assert_eq!(roster["players"].as_array().unwrap().len(), 1);
    assert_eq!(roster["config"], json!(ScoringConfig::default()));
    let path = format!("/api/v2/roster/players/{}", profile["id"].as_str().unwrap());
    let updated = call(
        &app,
        "PATCH",
        &path,
        "admin",
        json!({"note":"changed"}),
        200,
    )
    .await;
    assert_eq!(updated["note"], "changed");
    let (run, _) = preview(&app, None).await;
    publish(&app, &run).await;
    call(&app, "DELETE", &path, "admin", Value::Null, 204).await;
    assert_eq!(read(&app, "/api/v2/roster").await["players"], json!([]));
}

#[tokio::test]
async fn backfills_missing_augments_and_returns_unfiltered_champion_counts() {
    let (_tmp, app) = setup();
    let mut req = account(1);
    req["displayName"] = json!("P1");
    let player = call(&app, "POST", "/api/v2/roster/players", "admin", req, 200).await;
    let id = player["id"].as_str().unwrap().to_string();
    let accounts = format!("/api/v2/roster/players/{id}/accounts");
    let mut alias = account(1);
    alias["puuid"] = json!("alt");
    alias["isPrimary"] = json!(true);
    call(&app, "POST", &accounts, "admin", alias, 200).await;

    // 1. 先入库一场缺失海克斯（即使已有英雄等级）的旧 KIWI 对局，以及两场不同英雄的对局
    let mut old_kiwi = game(100);
    old_kiwi.participants[0].puuid = "alt".into();
    old_kiwi.game_mode = "KIWI".into();
    old_kiwi.queue_id = 3270;
    old_kiwi.map_id = 12;
    old_kiwi.participants[0].champion_id = 103;
    old_kiwi.participants[0].champ_level = 17;
    old_kiwi.participants[0].gold_earned = 10_000;
    old_kiwi.participants[0].total_damage_to_champions = 20_000;
    old_kiwi.participants[0].total_minions_killed = 60;
    old_kiwi.participants[1].total_minions_killed = 40;

    let mut m2 = game(101);
    m2.participants[0].puuid = "alt".into();
    m2.participants[0].champion_id = 103;
    m2.participants[0].champ_level = 16;

    let mut m3 = game(102);
    m3.participants[0].puuid = "alt".into();
    m3.participants[0].champion_id = 222;
    m3.participants[0].champ_level = 15;

    let first = call(
        &app,
        "POST",
        "/api/v2/matches/ingest",
        "member",
        json!({ "matches": [old_kiwi.clone(), m2, m3] }),
        200,
    )
    .await;
    assert_eq!(first["inserted"], 3);

    // 2. known-ids 应识别出旧 KIWI 对局需回填，其它对局为已知
    let known = call(
        &app,
        "POST",
        "/api/v2/matches/known-ids",
        "member",
        json!({ "platformId": "CN", "gameIds": [100, 101, 102] }),
        200,
    )
    .await;
    assert_eq!(known["knownGameIds"], json!([101, 102]));

    // 3. 重新上报含真实海克斯的 KIWI 对局，应安全回填 raw_detail_json 且不重复插行
    let mut fresh_kiwi = old_kiwi.clone();
    fresh_kiwi.participants[0].champ_level = 18;
    fresh_kiwi.participants[0].augments = [1205, 1141, 1002, 0, 0, 0];
    let backfill = call(
        &app,
        "POST",
        "/api/v2/matches/ingest",
        "member",
        json!({ "matches": [fresh_kiwi] }),
        200,
    )
    .await;
    assert_eq!(backfill["inserted"], 0);
    assert_eq!(backfill["updatedExisting"], 1);
    assert_eq!(backfill["skippedExisting"], 0);

    let detail = read(&app, "/api/v2/matches/CN/100").await;
    assert_eq!(detail["matchData"]["participants"][0]["champLevel"], 17);
    assert_eq!(
        detail["matchData"]["participants"][0]["augments"],
        json!([1205, 1141, 1002, 0, 0, 0])
    );

    // 4. 按槽位回填后续补充的海克斯，且已知判定不再反复重拉
    let mut extra_slot = old_kiwi;
    extra_slot.participants[0].augments = [1205, 1141, 1002, 2046, 0, 0];
    let backfill_extra = call(
        &app,
        "POST",
        "/api/v2/matches/ingest",
        "member",
        json!({ "matches": [extra_slot] }),
        200,
    )
    .await;
    assert_eq!(backfill_extra["updatedExisting"], 1);
    let detail2 = read(&app, "/api/v2/matches/CN/100").await;
    assert_eq!(
        detail2["matchData"]["participants"][0]["augments"],
        json!([1205, 1141, 1002, 2046, 0, 0])
    );

    // 5. 回填完成后，known-ids 应将该局判为已知，防止重复拉取
    let known_after = call(
        &app,
        "POST",
        "/api/v2/matches/known-ids",
        "member",
        json!({ "platformId": "CN", "gameIds": [100, 101, 102] }),
        200,
    )
    .await;
    assert_eq!(known_after["knownGameIds"], json!([100, 101, 102]));

    // 5. 即使按单个英雄筛选，championCounts 仍应返回全量英雄使用次数（按次数降序）
    let filtered = read(
        &app,
        &format!("/api/v2/players/{id}/record?champion_id=222"),
    )
    .await;
    assert_eq!(filtered["totalMatches"], 1);
    assert_eq!(
        filtered["championCounts"],
        json!([
            { "championId": 103, "count": 2 },
            { "championId": 222, "count": 1 }
        ])
    );
}

fn lineup() -> Value {
    json!({"platformId":"CN","puuids":(1..=10).rev().map(|n| format!("p{n}")).collect::<Vec<_>>()})
}

#[tokio::test]
async fn registration_is_single_use_platform_scoped_and_matches_start_not_upload() {
    let (_tmp, app) = setup();
    let reg = call(&app, "POST", REGISTER, "member", lineup(), 200).await;
    let reg: LobbyRegistration = serde_json::from_value(reg).unwrap();
    assert_eq!(reg.expires_at - reg.created_at, 30 * 60_000);
    let status = format!("{REGISTER}/{}", reg.id);
    assert_eq!(read(&app, &status).await, json!(reg));
    call(&app, "GET", &status, "", Value::Null, 401).await;
    let mut reordered = lineup();
    reordered["puuids"].as_array_mut().unwrap().reverse();
    assert_eq!(
        call(&app, "POST", REGISTER, "admin", reordered, 200).await["id"],
        reg.id
    );
    let mut wrong_platform = kiwi(1);
    wrong_platform.platform_id = "EUW1".into();
    wrong_platform.game_creation_ms = reg.created_at;
    let mut prior = kiwi(2);
    prior.game_creation_ms = reg.created_at - 1;
    let mut substituted = kiwi(3);
    substituted.game_creation_ms = reg.created_at;
    substituted.participants[0].puuid = "substitute".into();
    let mut swapped = kiwi(4);
    swapped.game_creation_ms = reg.created_at;
    for p in &mut swapped.participants {
        p.team_id = 300 - p.team_id;
    }
    let mut after = kiwi(5);
    after.game_creation_ms = reg.created_at;
    let res = ingest(&app, &[after, substituted, swapped, wrong_platform, prior]).await;
    assert_eq!((res.valid_custom, res.pending_review), (1, 4));
    let d = detail(&app, 4).await.decision;
    assert_eq!(d.reason_codes[0], "REGISTERED");
    assert_eq!(d.prediction.unwrap().outcome_weight, 0.30);
    let matched = read(&app, &status).await;
    assert_eq!(matched["state"], "matched");
    assert_eq!(matched["gameId"], 4);
    assert_eq!(detail(&app, 5).await.decision.status, RatingStatus::Review);
    call(
        &app,
        "DELETE",
        &format!("{REGISTER}/{}", reg.id),
        "member",
        Value::Null,
        409,
    )
    .await;
}

#[tokio::test]
async fn expiry_uses_opening_timestamp_and_repaired_report_claims_only_after_recalculation() {
    let (tmp, app) = setup();
    let reg: LobbyRegistration =
        serde_json::from_value(call(&app, "POST", REGISTER, "member", lineup(), 200).await)
            .unwrap();
    let prior = reg.created_at - 40 * 60_000;
    {
        let db = rusqlite::Connection::open(tmp.path().join("test.sqlite3")).unwrap();
        db.execute(
            "UPDATE lobby_registrations SET created_at=?1,expires_at=?2 WHERE id=?3",
            rusqlite::params![prior, prior + 30 * 60_000, reg.id],
        )
        .unwrap();
    }
    let mut expired = kiwi(1);
    let status = format!("{REGISTER}/{}", reg.id);
    assert_eq!(read(&app, &status).await["state"], "expired");
    call(&app, "DELETE", &status, "member", Value::Null, 409).await;
    expired.game_creation_ms = prior + 30 * 60_000;
    let mut initial = kiwi(2);
    initial.game_creation_ms = prior + 1;
    initial.game_type.clear();
    let result = ingest(&app, &[expired, initial.clone()]).await;
    assert_eq!((result.valid_custom, result.pending_review), (0, 2));
    initial.game_type = "CUSTOM_GAME".into();
    let repair = ingest(&app, &[initial]).await;
    assert_eq!(
        (
            repair.updated_existing,
            repair.pending_review,
            repair.recomputed
        ),
        (1, 0, false)
    );
    let task = queued(&repair.auto_recalculation);
    assert_eq!(detail(&app, 2).await.decision.status, RatingStatus::Review);
    assert_eq!(read(&app, &status).await["state"], "expired");
    assert_eq!(roster(&app).await.valid_matches, 0);
    await_recalculation(&app, &task.task_id).await;
    assert_eq!(roster(&app).await.valid_matches, 1);
    assert_eq!(detail(&app, 2).await.decision.reason_codes[0], "REGISTERED");
    assert_eq!(read(&app, &status).await["state"], "matched");
    assert!(!detail(&app, 1).await.is_valid_custom);
    call(
        &app,
        "DELETE",
        &format!("{REGISTER}/{}", reg.id),
        "member",
        Value::Null,
        409,
    )
    .await;
}

#[tokio::test]
async fn registration_status_reflects_cancellation_by_another_client() {
    let (_tmp, app) = setup();
    let reg = call(&app, "POST", REGISTER, "member", lineup(), 200).await;
    let path = format!("{REGISTER}/{}", reg["id"].as_str().unwrap());
    call(&app, "DELETE", &path, "admin", Value::Null, 204).await;
    assert_eq!(read(&app, &path).await["state"], "cancelled");
    call(
        &app,
        "GET",
        &format!("{REGISTER}/unknown"),
        "member",
        Value::Null,
        404,
    )
    .await;
    let mut game = kiwi(1);
    game.game_creation_ms = reg["createdAt"].as_i64().unwrap();
    assert_eq!(ingest(&app, &[game]).await.valid_custom, 0);
}

#[tokio::test]
async fn balance_uses_published_identities_and_does_not_store_simulated_adjustments() {
    let (_tmp, app) = setup();
    let ids = seed(&app).await;
    let initial = roster(&app).await;
    let members = (1..=10)
        .map(|n| json!({"puuid":format!("p{n}"),"gameName":format!("G{n}"),"tagLine":""}))
        .collect::<Vec<_>>();
    let req = json!({"runId":initial.run_id,"rosterRevision":initial.roster_revision,"members":members,"constraints":{"lockedBlue":[ids[0]],"lockedRed":["p10"]},"adjustments":{ "p10":25 }});
    let res: BalanceResponse =
        serde_json::from_value(call(&app, "POST", BALANCE, "member", req.clone(), 200).await)
            .unwrap();
    assert_eq!(res.run_id, initial.run_id);
    assert_eq!(res.rule_version, initial.rule_version);
    assert_eq!(res.roster_revision, initial.roster_revision);
    assert!(!res.plans.is_empty());
    assert_eq!(res.plans.iter().filter(|p| p.most_balanced).count(), 1);
    assert_eq!(res.plans.iter().filter(|p| p.recommended).count(), 1);
    for plan in res.plans {
        assert!(plan.simulated);
        assert!(plan.blue.members.iter().any(|m| m.id == ids[0]));
        assert!(plan
            .red
            .members
            .iter()
            .any(|m| m.id == "p10" && m.score == 1525));
    }
    assert_eq!(roster(&app).await, initial);
    add(&app, 11).await;
    assert_eq!(roster(&app).await.run_id, initial.run_id);
    call(&app, "POST", BALANCE, "member", req.clone(), 409).await;
    ingest(&app, &[kiwi(1)]).await;
    call(&app, "POST", BALANCE, "member", req, 409).await;
}

#[tokio::test]
async fn late_history_and_backfill_are_isolated_and_idempotent() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let substitute = add(&app, 11).await;
    let mut latest = kiwi(3);
    latest.participants[0].capture.assists = FieldQuality::Missing;
    let immediate = ingest(&app, &[latest]).await;
    assert_eq!((immediate.valid_custom, immediate.recomputed), (1, true));
    assert!(immediate.auto_recalculation.is_none());
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    let baseline = roster(&app).await;
    // 同场补传可重算正式证据，但不能顺带应用借号草稿和新规则。
    let identity = "/api/v2/admin/matches/CN/3/participants/1/identity";
    call(
        &app,
        "PUT",
        identity,
        "admin",
        json!({"subjectId":substitute.id,"reason":"核对单局借号"}),
        200,
    )
    .await;
    let config = ScoringConfig {
        display_base: 1600,
        ..Default::default()
    };
    let (candidate, _) = preview(&app, Some(config.clone())).await;
    let late = ingest(&app, &[kiwi(1)]).await;
    assert_eq!(
        (late.pending_review, late.valid_custom, late.recomputed),
        (0, 1, false)
    );
    let task = queued(&late.auto_recalculation);
    let pending = detail(&app, 1).await;
    assert_eq!(queued(&pending.auto_recalculation).task_id, task.task_id);
    assert!(pending.deltas.iter().all(|p| p.event.is_none()));
    let mut repair = kiwi(3);
    repair.participants[0].capture.assists = FieldQuality::Verified;
    let backfill = ingest(&app, std::slice::from_ref(&repair)).await;
    assert_eq!(
        (
            backfill.updated_existing,
            backfill.pending_review,
            backfill.recomputed
        ),
        (1, 0, false)
    );
    assert_eq!(queued(&backfill.auto_recalculation).task_id, task.task_id);
    let duplicate = ingest(&app, &[repair]).await;
    assert_eq!(duplicate.skipped_existing, 1);
    assert!(!duplicate.recomputed);
    assert!(!detail(&app, 1).await.is_valid_custom);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    // 有积压时，顺序新局也随同一任务发布，不能抢先切换正式榜单。
    let res = ingest(&app, &[kiwi(4)]).await;
    assert_eq!(
        (res.valid_custom, res.pending_review, res.recomputed),
        (1, 0, false)
    );
    assert_eq!(queued(&res.auto_recalculation).task_id, task.task_id);
    let during = roster(&app).await;
    assert_eq!(during.run_id, baseline.run_id);
    assert_eq!(during.valid_matches, 1);
    assert!(!detail(&app, 1).await.is_valid_custom);
    assert_eq!(detail(&app, 1).await.decision, pending.decision);
    let history: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record").await).unwrap();
    assert_eq!(history.matches.len(), 3);
    for id in [1, 4] {
        assert!(
            history
                .matches
                .iter()
                .find(|g| g.game_id == id)
                .unwrap()
                .recalculating
        );
    }
    assert_eq!(history.entries.len(), 1);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    call(
        &app,
        "POST",
        RUNS,
        "admin",
        json!({"reason":"自动重算期间不能试算历史"}),
        409,
    )
    .await;
    call(
        &app,
        "POST",
        &format!("{RUNS}/{candidate}/publish"),
        "admin",
        json!({"reason":"旧结果"}),
        409,
    )
    .await;
    let done = await_recalculation(&app, &task.task_id).await;
    let after = roster(&app).await;
    assert_eq!(after.run_id, done.run_id);
    assert_ne!(after.run_id, baseline.run_id);
    assert_eq!(after.valid_matches, 3);
    assert_eq!(after.config, baseline.config);
    assert!(detail(&app, 1).await.is_valid_custom);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::Full
    );
    let history: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record").await).unwrap();
    assert_eq!(history.entries.len(), 3);
    assert!(history.matches.iter().all(|g| !g.recalculating));
    let published_owner = baseline
        .players
        .iter()
        .find(|p| p.display_name == "P1")
        .unwrap();
    assert_eq!(
        slot(&admin_detail(&app, 3).await, 1).subject_id,
        published_owner.id
    );
    let (fresh, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (3, 3));
    publish(&app, &fresh).await;
    assert_eq!(roster(&app).await.config, config);
    assert_eq!(
        slot(&admin_detail(&app, 3).await, 1).subject_id,
        substitute.id
    );
}

#[tokio::test]
async fn rollback_replays_latest_approved_input_and_preserves_new_games() {
    let (_tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[kiwi(1)]).await;
    let target = roster(&app).await;
    let revised = ScoringConfig {
        display_base: 1600,
        ..Default::default()
    };
    let (changed, _) = preview(&app, Some(revised)).await;
    publish(&app, &changed).await;
    ingest(&app, &[kiwi(2)]).await;
    let rollback = call(
        &app,
        "POST",
        &format!("{RUNS}/{}/rollback", target.run_id),
        "admin",
        json!({"reason":"回到原评分规则"}),
        200,
    )
    .await;
    let id = rollback["id"].as_str().unwrap();
    await_preview(&app, id).await;
    assert_eq!(roster(&app).await.config.display_base, 1600);
    publish(&app, id).await;
    let restored = roster(&app).await;
    assert_eq!(restored.config, target.config);
    assert_eq!((restored.total_matches, restored.valid_matches), (2, 2));
    assert!(detail(&app, 2).await.is_valid_custom);
}

#[tokio::test]
async fn v1_bootstrap_is_idempotent_and_only_an_explicit_publication_replaces_the_board() {
    let tmp = tempfile::tempdir().unwrap();
    let config = test_config(&tmp);
    {
        // 原库没有 V2 字段。用偏离初始值的存量分数，证明启动时没有偷偷重放。
        let db = rusqlite::Connection::open(&config.database_path).unwrap();
        db.execute_batch(include_str!("../migrations/001_init.sql"))
            .unwrap();
        db.execute_batch("INSERT INTO server_settings VALUES('scoring','{\"minDurationSecs\":300,\"minRosterMatches\":5}');
            INSERT INTO players VALUES('legacy','老玩家','',1,1);
            INSERT INTO player_accounts VALUES('p1','legacy','CN','Alpha','1',1,1);").unwrap();
        db.execute(
            "INSERT INTO player_ratings VALUES('legacy',26,7,1540,'provisional',1,1,0,40,?1,1)",
            [json!(PlayerStats {
                games_count: 1,
                wins: 1,
                ..Default::default()
            })
            .to_string()],
        )
        .unwrap();
        let mut old = kiwi(1);
        old.participants
            .retain(|p| !matches!(p.participant_id, 5 | 10));
        let mut raw = json!(old);
        raw.as_object_mut().unwrap().remove("collectorVersion");
        for p in raw["participants"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("capture");
        }
        db.execute("INSERT INTO matches VALUES('CN',1,?1,1800,'KIWI','CUSTOM_GAME',3270,12,?2,1,1,1,NULL,1)",
            rusqlite::params![old.game_creation_ms,raw.to_string()]).unwrap();
        for p in &old.participants {
            db.execute(
                "INSERT INTO match_participants VALUES('CN',1,?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    p.participant_id,
                    p.puuid,
                    (p.participant_id == 1).then_some("legacy"),
                    p.team_id,
                    p.champion_id,
                    p.win,
                    p.kills,
                    p.deaths,
                    p.assists,
                    p.gold_earned,
                    p.total_damage_to_champions
                ],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO match_rating_deltas VALUES('CN',1,'legacy',1500,1540,40,26,7)",
            [],
        )
        .unwrap();
    }
    let first = router(config.clone()).unwrap();
    let baseline = roster(&first).await;
    assert_eq!(
        read(&first, "/api/health").await["ratingState"],
        "legacy_snapshot"
    );
    assert_eq!(baseline.rule_version, "rating-v1");
    let unavailable = call(
        &first,
        "POST",
        "/api/v2/matchups",
        "member",
        account(1),
        400,
    )
    .await;
    assert_eq!(unavailable["code"], LEGACY_SNAPSHOT_UNSUPPORTED);
    assert!(unavailable["error"]
        .as_str()
        .unwrap()
        .contains("V1 只读快照"));
    assert_eq!(baseline.players[0].rating.display_score, 1540);
    assert_eq!(slot(&detail(&first, 1).await, 1).delta, Some(40));
    drop(first);
    let app = router(config.clone()).unwrap();
    assert_eq!(roster(&app).await, baseline);
    let (id, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (1, 0));
    assert_eq!(roster(&app).await, baseline);
    publish(&app, &id).await;
    let v2 = roster(&app).await;
    assert_eq!(read(&app, "/api/health").await["ratingState"], "active");
    assert_eq!(v2.config.min_duration_secs, 420);
    assert_eq!(v2.config.min_roster_matches, 6);
    assert_eq!(v2.players[0].rating.display_score, 1500);
    let archived = detail(&app, 1).await;
    assert_eq!(archived.decision.status, RatingStatus::Archived);
    assert!(archived
        .deltas
        .iter()
        .all(|d| d.event.is_none() && d.contribution.is_some()));
    let record: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/legacy/record").await).unwrap();
    assert_eq!((record.entries.len(), record.total_matches), (0, 1));
    assert!(record.matches[0].contribution_score.is_some());
    drop(app);
    let app = router(config.clone()).unwrap();
    assert_eq!(roster(&app).await, v2);
    let db = rusqlite::Connection::open(config.database_path).unwrap();
    let preserved:(i32,i32,i32)=db.query_row("SELECT (SELECT display_score FROM player_ratings),(SELECT delta FROM match_rating_deltas),
        (SELECT count(*) FROM rating_runs WHERE kind='bootstrap')",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(preserved, (1540, 40, 1));
}

#[test]
fn failed_migration_rolls_back_rating_and_recalculation_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let config = test_config(&tmp);
    let db = rusqlite::Connection::open(&config.database_path).unwrap();
    db.execute_batch(include_str!("../migrations/001_init.sql"))
        .unwrap();
    db.execute_batch(
        "INSERT INTO players VALUES('id','保留原始数据','',1,1);
        INSERT INTO server_settings VALUES('scoring','not-json');",
    )
    .unwrap();
    assert!(router(config.clone()).is_err());
    let state: (i32, i32) = db
        .query_row(
            "SELECT (SELECT count(*) FROM players), (SELECT count(*) FROM sqlite_master WHERE name IN (
                'rating_publications','roster_people','rating_runs','client_accounts','custom_match_history',
                'auto_recalculations','auto_recalculation_items','automatic_changes','auto_recalculation_migrations'))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, (1, 0));
    db.execute("UPDATE server_settings SET value_json='{}'", [])
        .unwrap();
    assert!(router(config).is_ok());
    assert_eq!(
        db.query_row("SELECT count(*) FROM auto_recalculations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn conflict_resolution_is_explicit_and_scoped_to_reviewed_reports() {
    let (_tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[kiwi(1)]).await;
    let mut conflicting = kiwi(1);
    conflicting.participants[0].kills = 20;
    assert_eq!(
        ingest(&app, std::slice::from_ref(&conflicting))
            .await
            .conflicts,
        1
    );
    assert_eq!(
        ingest(&app, std::slice::from_ref(&conflicting))
            .await
            .skipped_existing,
        1
    );
    assert_eq!(detail(&app, 1).await.match_data.participants[0].kills, 1);
    assert!(admin_detail(&app, 1)
        .await
        .decision
        .reason_codes
        .iter()
        .any(|c| c == "INGEST_CONFLICT"));
    let path = "/api/v2/admin/matches/CN/1/decision";
    let decision = json!({"manualOverride":true,"reason":"核实原战报正确"});
    call(&app, "PATCH", path, "admin", decision.clone(), 200).await;
    let (stale, _) = preview(&app, None).await;
    conflicting.participants[0].kills = 21;
    assert_eq!(ingest(&app, &[conflicting]).await.conflicts, 1);
    call(
        &app,
        "POST",
        &format!("{RUNS}/{stale}/publish"),
        "admin",
        json!({"reason":"拒绝过期候选"}),
        409,
    )
    .await;
    let (first, diff) = preview(&app, None).await;
    assert!(diff.matches[0].reason.contains("补传冲突"));
    publish(&app, &first).await;
    let reviews = "/api/v2/admin/reviews";
    assert_eq!(admin_get(&app, reviews).await.as_array().unwrap().len(), 1);
    call(&app, "PATCH", path, "admin", decision, 200).await;
    let (second, diff) = preview(&app, None).await;
    assert_eq!(diff.matches.len(), 1);
    assert_eq!(admin_get(&app, reviews).await.as_array().unwrap().len(), 1);
    publish(&app, &second).await;
    assert_eq!(admin_get(&app, reviews).await, json!([]));
    assert_eq!(detail(&app, 1).await.match_data.participants[0].kills, 1);
}

#[tokio::test]
async fn candidate_missing_contribution_cannot_replace_active_board() {
    let (tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[kiwi(1)]).await;
    let current = roster(&app).await;
    let (candidate, _) = preview(&app, None).await;
    let db = rusqlite::Connection::open(test_config(&tmp).database_path).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM match_contributions WHERE run_id=?1 AND participant_id=1",
            [&candidate]
        )
        .unwrap(),
        1
    );
    call(
        &app,
        "POST",
        &format!("{RUNS}/{candidate}/publish"),
        "admin",
        json!({"reason":"模拟候选存储损坏"}),
        400,
    )
    .await;
    assert_eq!(roster(&app).await, current);
    assert_eq!(
        admin_detail(&app, 1)
            .await
            .deltas
            .iter()
            .filter(|d| d.contribution.is_some())
            .count(),
        10
    );
}

#[tokio::test]
async fn invalid_capture_cannot_enter_through_the_first_upload() {
    let (_tmp, app) = setup();
    for mutate in [
        |g: &mut MatchIngestPayload| g.participants[0].puuid = " p1".into(),
        |g: &mut MatchIngestPayload| g.participants[0].puuid = "p2".into(),
        |g: &mut MatchIngestPayload| g.participants[0].puuid = "guest:temporary:other".into(),
        |g: &mut MatchIngestPayload| g.participants[0].kills = -1,
        |g: &mut MatchIngestPayload| g.participants.clear(),
    ] {
        let mut invalid = kiwi(2);
        mutate(&mut invalid);
        call(
            &app,
            "POST",
            INGEST,
            "member",
            json!({"matches":[kiwi(1),invalid]}),
            400,
        )
        .await;
    }
    assert_eq!(roster(&app).await.total_matches, 0);
}

#[tokio::test]
async fn record_reports_only_the_players_full_match_honors() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut full = kiwi(1);
    for p in &mut full.participants {
        p.capture.time_ccing_others = Some(0);
    }
    let first = &mut full.participants[0];
    first.gold_earned = 20_000;
    first.total_minions_killed = 140;
    first.neutral_minions_killed = 22;
    first.kills = 9;
    first.assists = 9;
    first.total_damage_taken = 20_002;
    first.capture.time_ccing_others = Some(61);
    first.total_heal = 4_000;
    // 对手（且不在名单内）并列经济第一、独占击杀第一。
    full.participants[9].gold_earned = 20_000;
    full.participants[9].kills = 10;
    // 即使该参赛者不是可能的第一名，缺少其治疗数据也不能判定全场最高。
    full.participants[8].capture.total_heal = FieldQuality::Missing;
    let mut partial = kiwi(2);
    partial.participants.pop();
    ingest(&app, &[full, partial]).await;

    let raw = read(&app, "/api/v2/players/p1/record").await;
    let record: PlayerRecordResponse = serde_json::from_value(raw.clone()).unwrap();
    let complete = record.matches.iter().find(|row| row.game_id == 1).unwrap();
    assert_eq!(
        complete
            .honors
            .iter()
            .map(|h| (h.kind, h.value, h.tied))
            .collect::<Vec<_>>(),
        [
            (HonorKind::Gold, 20_000, true),
            (HonorKind::Farm, 162, false),
            (HonorKind::Assists, 9, false),
            (HonorKind::DamageTaken, 20_002, false),
            (HonorKind::Control, 61, false),
        ]
    );
    let incomplete = record.matches.iter().find(|row| row.game_id == 2).unwrap();
    assert!(incomplete.honors.is_empty());
    let filtered: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/p1/record?champion_id=1&page=2&page_size=1",
        )
        .await,
    )
    .unwrap();
    let [summary] = filtered.matches.as_slice() else {
        panic!("expected exactly one match on the second page");
    };
    assert_eq!(summary.game_id, complete.game_id);
    let full_detail = detail(&app, summary.game_id).await;
    let by_slot = match_honors(&full_detail.match_data.participants);
    assert_eq!(
        summary.honors,
        by_slot[&summary.my_participant.participant_id]
    );
    assert_eq!(summary.honors, complete.honors);
    let row = raw["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["gameId"] == 1)
        .unwrap();
    assert_eq!(
        row["honors"][3],
        json!({"kind": "damageTaken", "value": 20_002, "tied": false})
    );
}

#[test]
fn old_record_response_without_honors_defaults_to_empty() {
    let row = PlayerMatchSummary {
        game_id: 1,
        my_participant: game(1).participants.remove(0),
        ..Default::default()
    };
    let mut old = serde_json::to_value(PlayerRecordResponse {
        matches: vec![row.clone()],
        total_matches: 1,
        ..Default::default()
    })
    .unwrap();
    assert!(old["matches"][0]
        .as_object_mut()
        .unwrap()
        .remove("honors")
        .is_some());
    let parsed: PlayerRecordResponse = serde_json::from_value(old).unwrap();
    assert_eq!(parsed.matches[0], row);
    assert!(parsed.matches[0].honors.is_empty());
}

#[tokio::test]
async fn partial_samples_do_not_mix_kda_denominators_or_turn_missing_into_zero() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut games = [kiwi(1), kiwi(2)];
    for g in &mut games {
        g.participants[1].capture.total_heal = FieldQuality::Missing;
    }
    games[1].participants[0].capture.deaths = FieldQuality::Missing;
    games[1].participants[0].assists = 90;
    ingest(&app, &games).await;
    let record: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record").await).unwrap();
    for sample in record.samples {
        let counts = sample.stats.sample_counts.unwrap();
        assert_eq!(
            (sample.stats.games_count, counts.kda, counts.heal, counts.cs),
            (2, 1, 0, 2)
        );
        assert_eq!(sample.stats.kda, 1.0);
    }
    let initial = roster(&app).await;
    let before = admin_detail(&app, 1).await;
    let mut supplement = kiwi(1);
    supplement.participants[1].capture.total_heal = FieldQuality::Verified;
    supplement.participants[1].total_heal = 20;
    let response = ingest(&app, &[supplement]).await;
    assert_eq!(
        (
            response.updated_existing,
            response.pending_review,
            response.recomputed
        ),
        (1, 0, false)
    );
    let after = roster(&app).await;
    assert_eq!(after.run_id, initial.run_id);
    assert!(after.roster_revision > initial.roster_revision);
    assert_eq!(before.deltas, admin_detail(&app, 1).await.deltas);
    let record: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p2/record").await).unwrap();
    let lobby = call(
        &app,
        "POST",
        "/api/v2/lobby/resolve",
        "member",
        json!({"members":[]}),
        200,
    )
    .await;
    for response in [json!(&record), json!(detail(&app, 1).await), lobby] {
        assert_eq!(response["runId"], after.run_id);
        assert_eq!(response["rosterRevision"], after.roster_revision);
        assert_eq!(response["ruleVersion"], after.rule_version);
    }
    for sample in record.samples {
        assert_eq!(sample.stats.sample_counts.unwrap().heal, 1);
        assert_eq!(sample.stats.avg_heal_share, 1.0);
    }
    let (_, diff) = preview(&app, None).await;
    assert!(diff.players.is_empty() && diff.matches.is_empty());
}

#[tokio::test]
async fn concurrent_duplicate_uploads_publish_once_and_queued_enrollment_remains_isolated() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let games = [kiwi(1)];
    let (left, right) = tokio::join!(ingest(&app, &games), ingest(&app, &games));
    assert_eq!(left.inserted + right.inserted, 1);
    assert_eq!(left.skipped_existing + right.skipped_existing, 1);
    assert_ne!(left.recomputed, right.recomputed);
    let original = roster(&app).await;
    let (preview_id, _) = preview(&app, None).await;
    let enrolled = add(&app, 10).await;
    assert!(!enrolled.pending_review);
    let task = queued(&enrolled.auto_recalculation);
    let after_pending = roster(&app).await;
    assert_eq!(after_pending.run_id, original.run_id);
    assert_eq!(after_pending.players, original.players);
    assert_eq!(after_pending.recalculating_puuids, ["p10"]);
    let next = [kiwi(2)];
    let (read_during, sequential) = tokio::join!(roster(&app), ingest(&app, &next));
    assert_eq!((sequential.valid_custom, sequential.recomputed), (1, false));
    assert_eq!(queued(&sequential.auto_recalculation).task_id, task.task_id);
    let current = roster(&app).await;
    assert_eq!(current.run_id, original.run_id);
    assert!(read_during == after_pending || read_during == current);
    assert_eq!(current.players.len(), original.players.len());
    assert_eq!(current.recalculating_puuids, ["p10"]);
    assert_eq!(
        slot(&admin_detail(&app, 2).await, 10).subject_id,
        "guest:p10"
    );
    assert_eq!(
        admin_get(&app, &format!("{RUNS}/{preview_id}")).await["status"],
        "stale"
    );
    await_recalculation(&app, &task.task_id).await;
    assert!(roster(&app).await.recalculating_puuids.is_empty());
    let record: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p10/record").await).unwrap();
    assert_eq!(record.player.id, enrolled.id);
    assert_eq!(
        (record.entries.len(), record.player.rating.games_count),
        (2, 2)
    );
}

#[tokio::test]
async fn temporary_identity_never_credits_the_account_owner_or_other_matches() {
    let (_tmp, app) = setup();
    seed(&app).await;
    add(&app, 4).await;
    ingest(&app, &[kiwi(1), kiwi(2)]).await;
    call(
        &app,
        "PUT",
        "/api/v2/admin/matches/CN/1/participants/1/identity",
        "admin",
        json!({"subjectId":"temporary","reason":"本局借号，不确定实际归属"}),
        200,
    )
    .await;
    let (id, diff) = preview(&app, None).await;
    assert_eq!(diff.after_matches, 2);
    publish(&app, &id).await;
    let peers = matchups(&app, "p1").await;
    assert_eq!(peers.players.len(), 9);
    assert!(peers
        .players
        .iter()
        .all(|p| p.ally.games + p.enemy.games == 1));
    let corrected = admin_detail(&app, 1).await;
    assert_eq!(slot(&corrected, 1).subject_id, "guest:temporary:CN:1:1");
    assert!(!slot(&corrected, 1).is_roster_member);
    assert!(slot(&corrected, 1).event.is_some());
    assert!(slot(&admin_detail(&app, 2).await, 1).is_roster_member);
    let history = read(&app, "/api/v2/players/p1/record").await;
    assert_eq!(history["totalMatches"], 1);
    assert_eq!(history["matches"][0]["gameId"], 2);
    assert!(!admin_get(&app, "/api/v2/admin/guests")
        .await
        .to_string()
        .contains("guest:temporary:"));
}

#[tokio::test]
async fn rollback_restores_prior_decision_and_identity_when_input_is_unchanged() {
    let (_tmp, app) = setup();
    let players = seed(&app).await;
    let substitute = add(&app, 11).await;
    ingest(&app, &[kiwi(1), kiwi(2)]).await;
    let original = roster(&app).await;
    call(
        &app,
        "PUT",
        "/api/v2/admin/matches/CN/1/participants/1/identity",
        "admin",
        json!({"subjectId":substitute.id,"reason":"借用账号"}),
        200,
    )
    .await;
    call(
        &app,
        "PATCH",
        "/api/v2/admin/matches/CN/2/decision",
        "admin",
        json!({"manualOverride":false,"reason":"排除第二局"}),
        200,
    )
    .await;
    let (changed, _) = preview(&app, None).await;
    publish(&app, &changed).await;
    assert_eq!(slot(&detail(&app, 1).await, 1).subject_id, substitute.id);
    assert_eq!(roster(&app).await.valid_matches, 1);
    let rollback = call(
        &app,
        "POST",
        &format!("{RUNS}/{}/rollback", original.run_id),
        "admin",
        json!({"reason":"撤销两处已发布的更正"}),
        200,
    )
    .await;
    let id = rollback["id"].as_str().unwrap();
    await_preview(&app, id).await;
    let diff = admin_get(&app, &format!("{RUNS}/{id}/diff")).await;
    assert_eq!(diff["afterMatches"], 2);
    assert_eq!(roster(&app).await.run_id, changed);
    publish(&app, id).await;
    assert_eq!(roster(&app).await.players, original.players);
    assert_eq!(slot(&detail(&app, 1).await, 1).subject_id, players[0]);
    assert_eq!(detail(&app, 2).await.manual_override, None);
    ingest(&app, &[kiwi(3)]).await;
    assert_eq!(roster(&app).await.valid_matches, 3);
    assert_eq!(slot(&detail(&app, 1).await, 1).subject_id, players[0]);
}

#[tokio::test]
async fn rating_trend_includes_older_games_without_expanding_recent_samples() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut games = (1..=102).rev().map(kiwi).collect::<Vec<_>>();
    games.last_mut().unwrap().participants[0].kills = 103;
    ingest(&app, &games).await;
    let record: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record?page=6&pageSize=20").await)
            .unwrap();
    assert_eq!(
        (
            record.entries.len(),
            record.total_matches,
            record.matches.len()
        ),
        (102, 102, 2)
    );
    assert_eq!(record.entries[0].game_id, 102);
    assert_eq!(record.entries.last().unwrap().game_id, 1);
    assert_eq!(record.matches[1].game_id, 1);
    assert_eq!(record.matches[1].badge.as_deref(), Some("MVP"));
    assert_eq!(record.matches[1].delta, Some(record.entries[101].delta));
    assert_eq!(record.samples[0].stats.avg_kills, 2.0);
    for s in &record.samples[1..] {
        assert_eq!(s.stats.games_count, s.limit);
        assert_eq!(s.stats.avg_kills, 1.0);
    }
}

#[tokio::test]
async fn record_rated_only_filters_unrated_matches_and_champion_counts() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut rated1 = kiwi(2);
    rated1.participants[0].champion_id = 103;
    let mut rated2 = kiwi(3);
    rated2.participants[0].champion_id = 103;
    let mut archived_game = game(4);
    archived_game.participants[0].champion_id = 51;
    ingest(&app, &[rated1, rated2, archived_game]).await;
    // 自动重算完成前，晚到的合格对局不应被 rated_only 返回。
    let mut review_game = kiwi(1);
    review_game.participants[0].champion_id = 222;
    let late = ingest(&app, &[review_game]).await;
    let task = queued(&late.auto_recalculation);

    let all: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record").await).unwrap();
    assert_eq!(all.total_matches, 4);
    assert_eq!(all.matches.len(), 4);
    assert_eq!(
        serde_json::to_value(&all.champion_counts).unwrap(),
        json!([
            { "championId": 103, "count": 2 },
            { "championId": 51, "count": 1 },
            { "championId": 222, "count": 1 }
        ])
    );
    assert!(all
        .matches
        .iter()
        .any(|m| m.game_id == 1 && m.recalculating));
    assert!(all
        .matches
        .iter()
        .any(|m| m.game_id == 4 && m.rating_status == RatingStatus::Archived));

    let page1: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/p1/record?rated_only=true&page=1&pageSize=1",
        )
        .await,
    )
    .unwrap();
    assert_eq!(page1.total_matches, 2);
    assert_eq!(page1.matches.len(), 1);
    assert_eq!(page1.matches[0].game_id, 3);
    assert_eq!(page1.matches[0].rating_status, RatingStatus::Rated);
    assert_eq!(
        serde_json::to_value(&page1.champion_counts).unwrap(),
        json!([{ "championId": 103, "count": 2 }])
    );

    let page2: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/p1/record?ratedOnly=true&page=2&pageSize=1",
        )
        .await,
    )
    .unwrap();
    assert_eq!(page2.total_matches, 2);
    assert_eq!(page2.matches.len(), 1);
    assert_eq!(page2.matches[0].game_id, 2);
    assert_eq!(page2.matches[0].rating_status, RatingStatus::Rated);

    let filtered_empty: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/p1/record?rated_only=true&champion_id=222",
        )
        .await,
    )
    .unwrap();
    assert_eq!(filtered_empty.total_matches, 0);
    assert!(filtered_empty.matches.is_empty());
    assert_eq!(
        serde_json::to_value(&filtered_empty.champion_counts).unwrap(),
        json!([{ "championId": 103, "count": 2 }])
    );
    await_recalculation(&app, &task.task_id).await;
    let rated: PlayerRecordResponse = serde_json::from_value(
        read(
            &app,
            "/api/v2/players/p1/record?rated_only=true&champion_id=222",
        )
        .await,
    )
    .unwrap();
    assert_eq!(rated.total_matches, 1);
    assert_eq!(rated.matches[0].game_id, 1);
    assert_eq!(rated.matches[0].rating_status, RatingStatus::Rated);
    assert!(!rated.matches[0].recalculating);
}

#[tokio::test]
async fn pending_guest_reenrollment_is_idempotent_and_conflicts_are_specific() {
    let (_tmp, app) = setup();
    seed(&app).await;
    ingest(&app, &[kiwi(1)]).await;

    let mut req = account(10);
    req["displayName"] = json!("GuestTen");
    let first: PlayerProfile = serde_json::from_value(
        call(
            &app,
            "POST",
            "/api/v2/roster/players",
            "member",
            req.clone(),
            200,
        )
        .await,
    )
    .unwrap();
    assert!(!first.pending_review);
    let task = queued(&first.auto_recalculation);

    let pending_roster = roster(&app).await;
    assert_eq!(pending_roster.players.len(), 6);
    assert_eq!(pending_roster.recalculating_puuids, ["p10"]);

    let second: PlayerProfile = serde_json::from_value(
        call(
            &app,
            "POST",
            "/api/v2/roster/players",
            "member",
            req.clone(),
            200,
        )
        .await,
    )
    .unwrap();
    assert!(!second.pending_review);
    assert_eq!(second.id, first.id);
    assert_eq!(queued(&second.auto_recalculation).task_id, task.task_id);

    let mut diff_name = req.clone();
    diff_name["displayName"] = json!("OtherName");
    let conflict_pending = call(
        &app,
        "POST",
        "/api/v2/roster/players",
        "member",
        diff_name,
        409,
    )
    .await;
    let err_msg = conflict_pending["error"].as_str().unwrap();
    assert!(err_msg.contains("GuestTen") && err_msg.contains("重算"));

    let mut dup_active_name = account(99);
    dup_active_name["displayName"] = json!("P1");
    let active_name_err = call(
        &app,
        "POST",
        "/api/v2/roster/players",
        "member",
        dup_active_name,
        409,
    )
    .await;
    let err_msg = active_name_err["error"].as_str().unwrap();
    assert!(err_msg.contains("P1") && err_msg.contains("已被名单成员占用"));

    let mut dup_pending_name = account(99);
    dup_pending_name["displayName"] = json!("GuestTen");
    let pending_name_err = call(
        &app,
        "POST",
        "/api/v2/roster/players",
        "member",
        dup_pending_name,
        409,
    )
    .await;
    let err_msg = pending_name_err["error"].as_str().unwrap();
    assert!(err_msg.contains("GuestTen") && err_msg.contains("重算"));

    await_recalculation(&app, &task.task_id).await;
    let after = roster(&app).await;
    assert!(after.pending_puuids.is_empty());
    assert!(after.recalculating_puuids.is_empty());
    assert_eq!(after.players.len(), 7);

    let post_publish = call(&app, "POST", "/api/v2/roster/players", "member", req, 409).await;
    let err_msg = post_publish["error"].as_str().unwrap();
    assert!(err_msg.contains("已绑定到名单成员") && err_msg.contains("GuestTen"));
}

async fn matchups(app: &Router, puuid: &str) -> MatchupsResponse {
    serde_json::from_value(
        call(
            app,
            "POST",
            "/api/v2/matchups",
            "member",
            json!({"puuid":puuid}),
            200,
        )
        .await,
    )
    .unwrap()
}

#[tokio::test]
async fn client_seen_is_account_scoped_persistent_and_does_not_enroll_or_replay() {
    let (tmp, app) = setup();
    let path = "/api/v2/client-accounts/seen";
    for url in [path, "/api/v2/matchups"] {
        call(&app, "POST", url, "", account(1), 401).await;
        call(
            &app,
            "POST",
            url,
            "member",
            json!({"puuid":"guest:p1"}),
            400,
        )
        .await;
    }
    call(&app, "GET", "/api/v2/matches/custom", "", Value::Null, 401).await;
    let before = roster(&app).await;
    call(&app, "POST", path, "member", account(1), 204).await;
    assert_eq!(roster(&app).await, before);
    let id = add(&app, 1).await.id;
    call(
        &app,
        "POST",
        &format!("/api/v2/roster/players/{id}/accounts"),
        "admin",
        account(2),
        200,
    )
    .await;
    let published = roster(&app).await;
    assert_eq!(published.client_puuids, ["p1"]);
    call(&app, "POST", path, "member", account(1), 204).await;
    drop(app);
    let restored = router(test_config(&tmp)).unwrap();
    assert_eq!(roster(&restored).await, published);
}

#[tokio::test]
async fn matchups_use_login_outcome_and_published_peer_identity_only() {
    let (_tmp, app) = setup();
    let ids = seed(&app).await;
    for (id, alias) in [(&ids[0], 11), (&ids[1], 12)] {
        call(
            &app,
            "POST",
            &format!("/api/v2/roster/players/{id}/accounts"),
            "admin",
            account(alias),
            200,
        )
        .await;
    }
    let mut second = kiwi(3);
    second.participants[1].puuid = "p6".into();
    second.participants[5].puuid = "p12".into();
    for p in &mut second.participants {
        p.win = !p.win;
    }
    let mut alt = kiwi(4);
    alt.participants[0].puuid = "p11".into();
    assert_eq!(
        ingest(&app, &[kiwi(2), second, alt, game(5)])
            .await
            .valid_custom,
        3
    );
    let late = ingest(&app, &[kiwi(1)]).await;
    assert_eq!(
        (late.valid_custom, late.pending_review, late.recomputed),
        (1, 0, false)
    );
    let task = queued(&late.auto_recalculation);
    let before = matchups(&app, "p1").await;
    assert_eq!(before.run_id, roster(&app).await.run_id);
    assert_eq!(before.players.len(), 9);
    let peer = before
        .players
        .iter()
        .find(|p| p.player_id.as_ref() == Some(&ids[1]))
        .unwrap();
    assert_eq!(
        (peer.ally.games, peer.ally.wins, peer.ally.win_rate),
        (1, 1, Some(1.0))
    );
    assert_eq!(
        (peer.enemy.games, peer.enemy.wins, peer.enemy.win_rate),
        (1, 0, Some(0.0))
    );
    let guest = before
        .players
        .iter()
        .find(|p| p.guest_puuid.as_deref() == Some("p4"))
        .unwrap();
    assert_eq!(guest.ally.win_rate, Some(0.5));
    assert_eq!(guest.enemy.win_rate, None);
    assert_eq!(matchups(&app, "p4").await.players.len(), 9);
    assert!(matchups(&app, "p99").await.players.is_empty());
    let done = await_recalculation(&app, &task.task_id).await;
    let after = matchups(&app, "p1").await;
    assert_eq!(after.run_id, done.run_id);
    let peer = after
        .players
        .iter()
        .find(|p| p.player_id.as_ref() == Some(&ids[1]))
        .unwrap();
    assert_eq!(
        (peer.ally.games, peer.ally.wins, peer.enemy.games),
        (2, 2, 1)
    );
}

#[tokio::test]
async fn custom_history_filters_before_pagination_and_never_counts_a_match_twice() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut classic = game(3);
    classic.game_type = "CUSTOM_GAME".into();
    classic.participants[3].game_name = "Sample".into();
    classic.participants[3].tag_line = "123".into();
    let mut other = kiwi(2);
    other.platform_id = "NA1".into();
    ingest(&app, &[kiwi(2), other, classic, game(4)]).await;
    let mut insufficient = kiwi(1);
    insufficient.participants[0].puuid = "outside".into();
    let review = ingest(&app, &[insufficient]).await;
    assert_eq!((review.valid_custom, review.pending_review), (0, 1));
    assert!(review.auto_recalculation.is_none());
    let list = |q: &str| format!("/api/v2/matches/custom?{q}");
    let page: CustomMatchesResponse =
        serde_json::from_value(read(&app, &list("keyword=P&pageSize=2")).await).unwrap();
    assert_eq!(page.total_matches, 4);
    assert_eq!(page.matches[0].game_id, 3);
    assert_eq!(page.matches[0].blue[0], "P1");
    assert_eq!(page.matches[0].winning_team, Some(100));
    assert_eq!(page.matches[1].platform_id, "NA1");
    assert_eq!(
        read(&app, &list("pageSize=2&page=2")).await["matches"][0]["platformId"],
        "CN"
    );
    let empty = read(&app, &list("pageSize=2&page=3")).await;
    assert_eq!(empty["totalMatches"], 4);
    assert_eq!(empty["matches"], json!([]));
    for (q, n) in [
        ("keyword=sample%23123", 1),
        ("keyword=%25", 0),
        ("status=archived", 1),
        ("status=review", 1),
        ("status=rated", 2),
        ("keyword=2&status=rated", 2),
        ("sinceMs=1700006000000", 1),
    ] {
        assert_eq!(read(&app, &list(q)).await["totalMatches"], n, "{q}");
    }
    call(
        &app,
        "PATCH",
        "/api/v2/admin/matches/CN/1/decision",
        "admin",
        json!({"manualOverride":true,"reason":"核实确为内战"}),
        200,
    )
    .await;
    let (candidate, _) = preview(&app, None).await;
    assert_eq!(read(&app, &list("status=rated")).await["totalMatches"], 2);
    publish(&app, &candidate).await;
    assert_eq!(read(&app, &list("status=rated")).await["totalMatches"], 3);
}

#[tokio::test]
async fn custom_history_only_searches_and_displays_published_guest_identities() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut first = kiwi(1);
    first.participants[3].game_name = "Visitor".into();
    first.participants[3].tag_line = "123".into();
    let mut second = kiwi(2);
    second.participants[3].puuid = "p14".into();
    for (slot, name) in [(4, "OwnerA"), (5, "OwnerB")] {
        second.participants[slot - 1].game_name = name.into();
        second.participants[slot - 1].tag_line = "456".into();
    }
    assert_eq!(ingest(&app, &[first, second]).await.valid_custom, 2);
    for (slot, subject) in [(4, "guest:p4"), (5, "temporary")] {
        call(
            &app,
            "PUT",
            &format!("/api/v2/admin/matches/CN/2/participants/{slot}/identity"),
            "admin",
            json!({"subjectId":subject,"reason":"本局借号"}),
            200,
        )
        .await;
    }
    let (id, _) = preview(&app, None).await;
    let owners = "/api/v2/matches/custom?keyword=owner";
    let visitor = "/api/v2/matches/custom?keyword=visitor%23123";
    assert_eq!(read(&app, owners).await["totalMatches"], 1);
    assert_eq!(read(&app, visitor).await["totalMatches"], 1);
    publish(&app, &id).await;
    assert_eq!(read(&app, owners).await["totalMatches"], 0);
    let history = read(&app, visitor).await;
    assert_eq!(history["totalMatches"], 2);
    let corrected = &history["matches"][0];
    assert_eq!(corrected["gameId"], 2);
    assert_eq!(corrected["blue"][3], "Visitor#123");
    assert_eq!(corrected["blue"][4], "单局临时访客");
    assert!(!corrected.to_string().contains("guest:"));
    assert!(!corrected.to_string().contains("Owner"));
}

#[tokio::test]
async fn custom_history_preserves_corrected_guest_without_rated_samples() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut first = kiwi(1);
    first.participants[3].game_name = "Visitor".into();
    first.participants[3].tag_line = "123".into();
    let mut second = kiwi(2);
    second.participants[3].puuid = "p14".into();
    second.participants[3].game_name = "Lender".into();
    let mut third = kiwi(3);
    third.participants[3].game_name = "SomeoneElse".into();
    let mut blank = kiwi(4);
    blank.participants[3].game_name = "\t\u{3000} ".into();
    blank.participants[3].tag_line = "456".into();
    third.participants[3].tag_line = "\u{3000} ".into();
    assert_eq!(
        ingest(&app, &[first, second, third, blank])
            .await
            .valid_custom,
        4
    );
    // 最近一局的名字只有空白，已计分的访客快照应沿用再上一局的有效名字，不拼空标签。
    let peers = matchups(&app, "p1").await;
    let guest = peers
        .players
        .iter()
        .find(|p| p.guest_puuid.as_deref() == Some("p4"))
        .unwrap();
    assert_eq!(guest.display_name, "SomeoneElse");
    for (id, subject) in [(2, "guest:p4"), (3, "temporary")] {
        call(
            &app,
            "PUT",
            &format!("/api/v2/admin/matches/CN/{id}/participants/4/identity"),
            "admin",
            json!({"subjectId":subject,"reason":"核实本局借号"}),
            200,
        )
        .await;
    }
    for id in 1..=4 {
        call(
            &app,
            "PATCH",
            &format!("/api/v2/admin/matches/CN/{id}/decision"),
            "admin",
            json!({"manualOverride":false,"reason":"只留作复盘"}),
            200,
        )
        .await;
    }
    let (id, diff) = preview(&app, None).await;
    assert_eq!(diff.after_matches, 0);
    let visitor = "/api/v2/matches/custom?keyword=visitor%23123";
    assert_eq!(read(&app, visitor).await["totalMatches"], 1);
    publish(&app, &id).await;
    assert!(matchups(&app, "p4").await.players.is_empty());
    let history = read(&app, visitor).await;
    assert_eq!(history["totalMatches"], 2);
    assert_eq!(history["matches"][0]["gameId"], 2);
    assert_eq!(history["matches"][0]["blue"][3], "Visitor#123");
    // 只浏览借号局这一页，仍应回查到筛选时间窗之外的本人名称。
    let page = read(
        &app,
        "/api/v2/matches/custom?sinceMs=1700004000000&pageSize=1&page=3",
    )
    .await;
    assert_eq!(page["totalMatches"], 3);
    assert_eq!(page["matches"][0]["gameId"], 2);
    assert_eq!(page["matches"][0]["blue"][3], "Visitor#123");
    for name in ["Lender", "SomeoneElse"] {
        assert_eq!(
            read(&app, &format!("/api/v2/matches/custom?keyword={name}")).await["totalMatches"],
            0
        );
    }
    // 补录已有公开战报，但自动重算前不能改写已纠正槽位的访客名。
    let mut latest = kiwi(6);
    latest.participants[3].puuid = "p15".into();
    assert_eq!(ingest(&app, &[latest]).await.valid_custom, 1);
    let mut pending = kiwi(5);
    pending.participants[3].game_name = "PendingName".into();
    let late = ingest(&app, &[pending]).await;
    assert_eq!(
        (late.valid_custom, late.pending_review, late.recomputed),
        (1, 0, false)
    );
    let task = queued(&late.auto_recalculation);
    assert_eq!(read(&app, visitor).await["totalMatches"], 2);
    assert_eq!(
        read(&app, "/api/v2/matches/custom?keyword=PendingName").await["totalMatches"],
        1
    );
    await_recalculation(&app, &task.task_id).await;
    assert!(detail(&app, 5).await.is_valid_custom);
    assert_eq!(slot(&admin_detail(&app, 2).await, 4).subject_id, "guest:p4");
}

#[tokio::test]
async fn custom_search_uses_visible_fallback_names_and_no_empty_riot_id() {
    let (_tmp, app) = setup();
    let mut game = kiwi(1);
    game.participants[0].game_name = " \t\u{3000}".into();
    game.participants[0].tag_line = "123".into();
    game.participants[1].game_name = " NoTag\u{3000}".into();
    game.participants[1].tag_line = "\u{3000}\t ".into();
    ingest(&app, &[game]).await;
    assert_eq!(
        read(&app, "/api/v2/matches/custom?keyword=%23").await["totalMatches"],
        0
    );
    let history = read(
        &app,
        "/api/v2/matches/custom?keyword=%E8%AE%BF%E5%AE%A2%201",
    )
    .await;
    assert_eq!(history["matches"][0]["blue"][0], "访客 1");
    assert_eq!(history["matches"][0]["blue"][1], "NoTag");
}

#[tokio::test]
async fn custom_history_retains_other_teams_and_requires_consistent_win_evidence() {
    let (_tmp, app) = setup();
    let mut missing = kiwi(1);
    for p in &mut missing.participants {
        p.win = !p.win;
    }
    missing.participants[0].capture.win = FieldQuality::Missing;
    let mut same_team = kiwi(2);
    same_team.participants[0].win = false;
    let mut two_winners = kiwi(3);
    for p in &mut two_winners.participants {
        p.win = true;
    }
    let mut other = kiwi(4);
    other.participants[0].team_id = 300;
    other.participants[0].game_name = "Third".into();
    ingest(&app, &[missing, same_team, two_winners, other]).await;
    let history: CustomMatchesResponse =
        serde_json::from_value(read(&app, "/api/v2/matches/custom").await).unwrap();
    assert_eq!(history.total_matches, 4);
    for game in &history.matches {
        assert_eq!(game.winning_team, None);
        assert_eq!(game.blue.len() + game.red.len() + game.other.len(), 10);
    }
    assert_eq!(history.matches[0].other, ["Third"]);
}

#[tokio::test]
async fn trace_logs_omit_keywords_account_paths_and_rejected_parameters() {
    use std::io::{Read, Seek};
    use tracing_subscriber::{filter::filter_fn, fmt::format::FmtSpan, prelude::*};

    let (_tmp, app) = setup();
    let mut log = tempfile::tempfile().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("trace,axum::rejection=trace")
        .with_span_events(FmtSpan::NEW)
        .with_writer(std::sync::Mutex::new(log.try_clone().unwrap()))
        .finish()
        .with(filter_fn(zhenxin_server::safe_log_metadata));
    let _guard = tracing::subscriber::set_default(subscriber);
    read(&app, "/api/v2/matches/custom?keyword=SyntheticName%23123").await;
    call(
        &app,
        "GET",
        "/api/v2/players/SyntheticAccount/record",
        "member",
        Value::Null,
        404,
    )
    .await;
    for uri in [
        "/api/v2/matches/custom?status=SyntheticStatus",
        "/api/v2/matches/CN/SyntheticGameId",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("authorization", "Bearer member")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
    log.rewind().unwrap();
    let mut text = String::new();
    log.read_to_string(&mut text).unwrap();
    assert!(text.contains("/matches/custom"));
    assert!(
        !text.contains("keyword")
            && !text.contains("Synthetic")
            && !text.contains("rejecting request")
    );
}
