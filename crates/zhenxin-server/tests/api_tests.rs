use axum::{body::Body, http::Request, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use zhenxin_core::*;
use zhenxin_server::{router, Config};

fn setup() -> (tempfile::TempDir, Router) {
    let tmp = tempfile::tempdir().unwrap();
    let app = router(Config {
        member_token: "member".into(),
        admin_token: "admin".into(),
        database_path: tmp.path().join("test.sqlite3"),
        bind_addr: "127.0.0.1:0".parse().unwrap(),
    })
    .unwrap();
    (tmp, app)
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

fn account(i: i32) -> Value {
    json!({"puuid":format!("p{i}"),"platformId":"CN","gameName":format!("G{i}"),"tagLine":"123"})
}

fn game(id: i64, count: i32) -> MatchIngestPayload {
    let participants = (1..=10)
        .map(|i| IngestParticipant {
            participant_id: i,
            team_id: if i <= 5 { 100 } else { 200 },
            win: i <= 5,
            puuid: if i == 1 {
                "alt".into()
            } else if i <= count {
                format!("p{i}")
            } else {
                format!("guest{i}")
            },
            champion_id: i,
            kills: i,
            assists: 1,
            deaths: 2,
            ..Default::default()
        })
        .collect();
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: id * 1000,
        game_duration: 1800,
        game_mode: "CLASSIC".into(),
        game_type: "MATCHED_GAME".into(),
        participants,
        ..Default::default()
    }
}

#[tokio::test]
async fn role_boundaries() {
    let (_tmp, app) = setup();
    call(&app, "GET", "/api/health", "", Value::Null, 200).await;
    let mut req = account(1);
    req["displayName"] = json!("New player");
    for token in ["", "wrong"] {
        call(&app, "GET", "/api/roster", token, Value::Null, 401).await;
        call(&app, "POST", "/api/roster/players", token, req.clone(), 401).await;
    }
    let player: PlayerProfile =
        serde_json::from_value(call(&app, "POST", "/api/roster/players", "member", req, 200).await)
            .unwrap();
    assert!(uuid::Uuid::parse_str(&player.id).is_ok());
    assert_eq!(player.display_name, "New player");
    assert_eq!(player.accounts[0].puuid, "p1");

    let player_path = format!("/api/roster/players/{}", player.id);
    let accounts_path = format!("{player_path}/accounts");
    for (method, path) in [
        ("PATCH", player_path.as_str()),
        ("DELETE", player_path.as_str()),
        ("POST", accounts_path.as_str()),
        ("DELETE", "/api/roster/accounts/abc"),
        ("PUT", "/api/admin/config"),
        ("POST", "/api/admin/recompute"),
        ("PATCH", "/api/admin/matches/CN/1/override"),
    ] {
        call(&app, method, path, "member", json!({}), 403).await;
    }
    for token in ["member", "admin"] {
        assert_eq!(
            call(&app, "GET", "/api/auth/whoami", token, Value::Null, 200).await["role"],
            token
        );
    }
}

#[tokio::test]
async fn ingest_alias_replay_and_history() {
    let (_tmp, app) = setup();
    let mut id = String::new();
    for i in 1..=6 {
        let mut req = account(i);
        req["displayName"] = json!(format!("P{i}"));
        let player = call(&app, "POST", "/api/roster/players", "admin", req, 200).await;
        if i == 1 {
            id = player["id"].as_str().unwrap().to_string();
        }
    }
    let req = json!({"matches":[game(1,5),game(2,6)]});
    let path = "/api/matches/ingest";
    let before = call(&app, "POST", path, "member", req.clone(), 200).await;
    assert_eq!(before["inserted"], 2);
    assert_eq!(before["validCustom"], 0);
    let accounts = format!("/api/roster/players/{id}/accounts");
    let mut alias = account(1);
    alias["puuid"] = json!("alt");
    alias["isPrimary"] = json!(true);
    let p = call(&app, "POST", &accounts, "admin", alias, 200).await;
    assert_eq!(p["accounts"][0]["puuid"], "alt");
    assert_eq!(p["rating"]["gamesCount"], 1);
    assert_eq!(read(&app, "/api/roster").await["validMatches"], 1);
    let detail = read(&app, "/api/matches/CN/2").await;
    assert_eq!(detail["matchedRosterCount"], 6);
    assert!(detail["deltas"][0]["delta"].as_i64().unwrap() > 0);
    assert!(detail["deltas"][9]["delta"].is_null());
    let repeated = call(&app, "POST", path, "member", req, 200).await;
    assert_eq!(repeated["skippedExisting"], 2);
    assert_eq!(repeated["recomputed"].as_bool(), Some(false));
    let known = call(
        &app,
        "POST",
        "/api/matches/known-ids",
        "member",
        json!({"platformId":"CN","gameIds":[1,2,2,3]}),
        200,
    )
    .await;
    assert_eq!(known["knownGameIds"], json!([1, 2]));
    call(
        &app,
        "PUT",
        "/api/admin/config",
        "admin",
        json!({"minRosterMatches":5}),
        200,
    )
    .await;
    let history = read(
        &app,
        "/api/players/alt/record?champion_id=1&page=2&page_size=1",
    )
    .await;
    assert_eq!(history["player"]["id"], id);
    assert_eq!(history["totalMatches"], 2);
    assert_eq!(history["matches"][0]["gameId"], 1);
    assert_eq!(history["entries"].as_array().unwrap().len(), 2);
    for (index, limit) in [0, 100, 50, 20].into_iter().enumerate() {
        assert_eq!(history["samples"][index]["limit"], limit);
        assert_eq!(history["samples"][index]["stats"]["gamesCount"], 2);
    }
    for (flag, valid) in [(Some(false), false), (Some(true), true), (None, true)] {
        let detail = call(
            &app,
            "PATCH",
            "/api/admin/matches/CN/1/override",
            "admin",
            json!({"manualOverride":flag}),
            200,
        )
        .await;
        assert_eq!(detail["isValidCustom"], valid);
        assert_eq!(detail["deltas"][0]["delta"].is_number(), valid);
    }
    let lobby = call(&app, "POST", "/api/lobby/resolve", "member", json!({"members":[
        {"puuid":"alt","gameName":"Alias","tagLine":"1"},{"puuid":"new","gameName":"New","tagLine":"2"}]}), 200).await;
    assert_eq!(lobby["members"][0]["playerId"], id);
    assert_eq!(lobby["members"][1]["isRosterMember"].as_bool(), Some(false));
    assert_eq!(lobby["members"][1]["score"], lobby["displayBase"]);
    call(
        &app,
        "DELETE",
        "/api/roster/accounts/alt",
        "admin",
        Value::Null,
        204,
    )
    .await;
    let after = read(&app, &format!("/api/players/{id}/record")).await;
    assert_eq!(after["totalMatches"], 0);
    assert_eq!(
        after["player"]["accounts"][0]["isPrimary"].as_bool(),
        Some(true)
    );
}

#[tokio::test]
async fn batch_is_atomic_and_platform_scoped() {
    let (_tmp, app) = setup();
    let mut invalid = game(2, 5);
    invalid.participants[1].participant_id = 1;
    let path = "/api/matches/ingest";
    call(
        &app,
        "POST",
        path,
        "member",
        json!({"matches":[game(1,5),invalid]}),
        409,
    )
    .await;
    assert_eq!(read(&app, "/api/roster").await["totalMatches"], 0);
    let mut other = game(1, 5);
    other.platform_id = "EUW1".into();
    let result = call(
        &app,
        "POST",
        path,
        "member",
        json!({"matches":[game(1,5),other]}),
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
        "/api/roster/players",
        "admin",
        data.clone(),
        200,
    )
    .await;
    data["displayName"] = json!("Beta");
    call(&app, "POST", "/api/roster/players", "admin", data, 409).await;
    call(
        &app,
        "PUT",
        "/api/admin/config",
        "admin",
        json!({"perfWeight":0.31}),
        400,
    )
    .await;
    let roster = read(&app, "/api/roster").await;
    assert_eq!(roster["players"].as_array().unwrap().len(), 1);
    assert_eq!(roster["config"], json!(ScoringConfig::default()));
    let path = format!("/api/roster/players/{}", profile["id"].as_str().unwrap());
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
    call(
        &app,
        "POST",
        "/api/admin/recompute",
        "admin",
        Value::Null,
        200,
    )
    .await;
    call(&app, "DELETE", &path, "admin", Value::Null, 204).await;
    assert_eq!(read(&app, "/api/roster").await["players"], json!([]));
}

#[tokio::test]
async fn backfills_missing_augments_and_returns_unfiltered_champion_counts() {
    let (_tmp, app) = setup();
    let mut req = account(1);
    req["displayName"] = json!("P1");
    let player = call(&app, "POST", "/api/roster/players", "admin", req, 200).await;
    let id = player["id"].as_str().unwrap().to_string();
    let accounts = format!("/api/roster/players/{id}/accounts");
    let mut alias = account(1);
    alias["puuid"] = json!("alt");
    alias["isPrimary"] = json!(true);
    call(&app, "POST", &accounts, "admin", alias, 200).await;

    // 1. 先入库一场缺失海克斯（即使已有英雄等级）的旧 KIWI 对局，以及两场不同英雄的对局
    let mut old_kiwi = game(100, 1);
    old_kiwi.game_mode = "KIWI".into();
    old_kiwi.queue_id = 3270;
    old_kiwi.map_id = 12;
    old_kiwi.participants[0].champion_id = 103;
    old_kiwi.participants[0].champ_level = 17;
    old_kiwi.participants[0].gold_earned = 10_000;
    old_kiwi.participants[0].total_damage_to_champions = 20_000;
    old_kiwi.participants[0].total_minions_killed = 60;
    old_kiwi.participants[1].total_minions_killed = 40;

    let mut m2 = game(101, 1);
    m2.participants[0].champion_id = 103;
    m2.participants[0].champ_level = 16;

    let mut m3 = game(102, 1);
    m3.participants[0].champion_id = 222;
    m3.participants[0].champ_level = 15;

    let first = call(
        &app,
        "POST",
        "/api/matches/ingest",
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
        "/api/matches/known-ids",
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
        "/api/matches/ingest",
        "member",
        json!({ "matches": [fresh_kiwi] }),
        200,
    )
    .await;
    assert_eq!(backfill["inserted"], 0);
    assert_eq!(backfill["updatedExisting"], 1);
    assert_eq!(backfill["skippedExisting"], 0);

    let detail = read(&app, "/api/matches/CN/100").await;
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
        "/api/matches/ingest",
        "member",
        json!({ "matches": [extra_slot] }),
        200,
    )
    .await;
    assert_eq!(backfill_extra["updatedExisting"], 1);
    let detail2 = read(&app, "/api/matches/CN/100").await;
    assert_eq!(
        detail2["matchData"]["participants"][0]["augments"],
        json!([1205, 1141, 1002, 2046, 0, 0])
    );

    // 5. 回填完成后，known-ids 应将该局判为已知，防止重复拉取
    let known_after = call(
        &app,
        "POST",
        "/api/matches/known-ids",
        "member",
        json!({ "platformId": "CN", "gameIds": [100, 101, 102] }),
        200,
    )
    .await;
    assert_eq!(known_after["knownGameIds"], json!([100, 101, 102]));

    // 5. 即使按单个英雄筛选，championCounts 仍应返回全量英雄使用次数（按次数降序）
    let filtered = read(&app, &format!("/api/players/{id}/record?champion_id=222")).await;
    assert_eq!(filtered["totalMatches"], 1);
    assert_eq!(
        filtered["championCounts"],
        json!([
            { "championId": 103, "count": 2 },
            { "championId": 222, "count": 1 }
        ])
    );
}
