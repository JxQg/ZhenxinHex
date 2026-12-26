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
    call(
        &app,
        "POST",
        &format!("/api/v2/roster/players/{id}/accounts"),
        "admin",
        alias,
        200,
    )
    .await;
    let (run, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (0, 2));
    assert_eq!(diff.matches.len(), 2);
    let staged = roster(&app).await;
    assert_eq!(staged.run_id, before.run_id);
    assert_eq!(staged.valid_matches, 0);
    assert!(staged
        .players
        .iter()
        .flat_map(|p| &p.accounts)
        .all(|a| a.puuid != "alt"));
    publish(&app, &run).await;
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
    let (unbind, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (2, 0));
    assert_eq!(roster(&app).await.valid_matches, 2);
    publish(&app, &unbind).await;
    let after = read(&app, &format!("/api/v2/players/{id}/record")).await;
    assert_eq!(after["totalMatches"], 0);
    assert_eq!(after["player"]["accounts"][0]["isPrimary"], true);
}

#[tokio::test]
async fn guest_history_moves_only_after_publish_but_archived_matches_do_not_block_enrollment() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let mut archived = game(1);
    archived.participants[9].puuid = "p11".into();
    ingest(&app, &[archived, kiwi(2), kiwi(3)]).await;
    let unrelated = add(&app, 11).await;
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
    let (run, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (2, 2));
    assert!(diff
        .matches
        .iter()
        .any(|m| m.game_id == 2 && m.was_rated && m.is_rated));
    assert_eq!(roster(&app).await.players, before.players);
    assert_eq!(
        slot(&admin_detail(&app, 3).await, 10).subject_id,
        guest.subject_id
    );
    publish(&app, &run).await;
    let after = roster(&app).await;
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
async fn expiry_uses_opening_timestamp_and_repaired_report_claims_only_at_publish() {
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
    assert_eq!(ingest(&app, &[initial]).await.pending_review, 1);
    let (candidate, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (0, 1));
    assert_eq!(detail(&app, 2).await.decision.status, RatingStatus::Review);
    publish(&app, &candidate).await;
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
    let mut latest = kiwi(3);
    latest.participants[0].capture.assists = FieldQuality::Missing;
    ingest(&app, &[latest.clone()]).await;
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    let late = ingest(&app, &[kiwi(1)]).await;
    assert_eq!((late.pending_review, late.valid_custom), (1, 0));
    let pending_decision = detail(&app, 1).await.decision;
    let mut repair = kiwi(3);
    repair.participants[0].capture.assists = FieldQuality::Verified;
    assert_eq!(
        ingest(&app, std::slice::from_ref(&repair))
            .await
            .pending_review,
        1
    );
    let (candidate, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (1, 2));
    assert_eq!(ingest(&app, &[repair]).await.skipped_existing, 1);
    assert!(!detail(&app, 1).await.is_valid_custom);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    // Adding an unrelated sequential match must not publish the draft or revive an old preview.
    let res = ingest(&app, &[kiwi(4)]).await;
    assert_eq!(res.valid_custom, 1);
    assert_eq!(roster(&app).await.valid_matches, 2);
    assert!(!detail(&app, 1).await.is_valid_custom);
    assert_eq!(detail(&app, 1).await.decision, pending_decision);
    let history: PlayerRecordResponse =
        serde_json::from_value(read(&app, "/api/v2/players/p1/record").await).unwrap();
    assert_eq!(history.matches.len(), 3);
    assert!(
        history
            .matches
            .iter()
            .find(|g| g.game_id == 1)
            .unwrap()
            .pending_publication
    );
    assert_eq!(history.entries.len(), 2);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    call(
        &app,
        "POST",
        &format!("{RUNS}/{candidate}/publish"),
        "admin",
        json!({"reason":"旧结果"}),
        409,
    )
    .await;
    let (fresh, diff) = preview(&app, None).await;
    assert_eq!((diff.before_matches, diff.after_matches), (2, 3));
    publish(&app, &fresh).await;
    assert!(detail(&app, 1).await.is_valid_custom);
    assert_eq!(
        detail(&app, 3).await.decision.contribution_quality,
        ContributionQuality::Full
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
fn failed_migration_rolls_back_all_v2_tables() {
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
    let state:(i32,i32)=db.query_row("SELECT (SELECT count(*) FROM players),
        (SELECT count(*) FROM sqlite_master WHERE name IN ('rating_publications','roster_people','rating_runs'))",
        [],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(state, (1, 0));
    db.execute("UPDATE server_settings SET value_json='{}'", [])
        .unwrap();
    assert!(router(config).is_ok());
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
async fn concurrent_duplicate_uploads_publish_once_and_pending_enrollment_remains_isolated() {
    let (_tmp, app) = setup();
    seed(&app).await;
    let games = [kiwi(1)];
    let (left, right) = tokio::join!(ingest(&app, &games), ingest(&app, &games));
    assert_eq!(left.inserted + right.inserted, 1);
    assert_eq!(left.skipped_existing + right.skipped_existing, 1);
    assert_ne!(left.recomputed, right.recomputed);
    let original = roster(&app).await;
    let enrolled = add(&app, 10).await;
    assert!(enrolled.pending_review);
    let after_pending = roster(&app).await;
    assert_eq!(after_pending.run_id, original.run_id);
    assert_eq!(after_pending.players, original.players);
    assert_eq!(after_pending.pending_puuids, vec!["p10"]);
    let (preview_id, _) = preview(&app, None).await;
    let next = [kiwi(2)];
    let (read_during, _) = tokio::join!(roster(&app), ingest(&app, &next));
    let current = roster(&app).await;
    assert_ne!(current.run_id, original.run_id);
    assert!(read_during == after_pending || read_during == current);
    assert_eq!(current.players.len(), original.players.len());
    assert_eq!(current.pending_puuids, vec!["p10"]);
    assert_eq!(
        slot(&admin_detail(&app, 2).await, 10).subject_id,
        "guest:p10"
    );
    assert_eq!(
        admin_get(&app, &format!("{RUNS}/{preview_id}")).await["status"],
        "stale"
    );
    let (final_id, _) = preview(&app, None).await;
    publish(&app, &final_id).await;
    assert!(roster(&app).await.pending_puuids.is_empty());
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
    // 晚到上传的早先自定义对局进入待审核（Review）状态，不应被 rated_only 返回
    let mut review_game = kiwi(1);
    review_game.participants[0].champion_id = 222;
    ingest(&app, &[review_game]).await;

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
        .any(|m| m.game_id == 1 && m.rating_status == RatingStatus::Review));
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
    assert!(first.pending_review);

    let pending_roster = roster(&app).await;
    assert_eq!(pending_roster.players.len(), 6);
    assert_eq!(pending_roster.pending_puuids, vec!["p10"]);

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
    assert!(second.pending_review);
    assert_eq!(second.id, first.id);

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
    assert!(err_msg.contains("GuestTen") && err_msg.contains("等待管理员试算并发布"));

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
    assert!(err_msg.contains("GuestTen") && err_msg.contains("待管理员发布"));

    let (run_id, _) = preview(&app, None).await;
    publish(&app, &run_id).await;
    let after = roster(&app).await;
    assert!(after.pending_puuids.is_empty());
    assert_eq!(after.players.len(), 7);

    let post_publish = call(&app, "POST", "/api/v2/roster/players", "member", req, 409).await;
    let err_msg = post_publish["error"].as_str().unwrap();
    assert!(err_msg.contains("已绑定到名单成员") && err_msg.contains("GuestTen"));
}
