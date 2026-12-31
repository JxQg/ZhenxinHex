use super::*;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use tower::ServiceExt;

const ROOT: &str = "/api/v2/rooms";

struct Test {
    app: Router,
    db: Database,
    now: Arc<AtomicI64>,
}

impl Test {
    fn new() -> Self {
        let db = Database::open(std::path::Path::new(":memory:")).unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000));
        let time = now.clone();
        let cfg = Arc::new(crate::Config {
            database_path: ":memory:".into(),
            member_token: "member-test".into(),
            admin_token: "admin-test".into(),
            bind_addr: "127.0.0.1:0".parse().unwrap(),
        });
        let app = Router::new()
            .nest(
                "/api/v2",
                routes_with_clock(db.clone(), move || time.load(Ordering::Relaxed)).route_layer(
                    middleware::from_fn_with_state((cfg, false), crate::auth::authorize),
                ),
            )
            .with_state(db.clone());
        Self { app, db, now }
    }

    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::Relaxed);
    }

    async fn request(&self, method: &str, url: &str, token: &str, body: Value) -> (u16, Value) {
        self.send(method, url, "member-test", token, "", body).await
    }

    async fn send(
        &self,
        method: &str,
        url: &str,
        bearer: &str,
        token: &str,
        key: &str,
        body: Value,
    ) -> (u16, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{ROOT}{url}"));
        if !bearer.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        if !token.is_empty() {
            req = req.header(ROOM_SESSION_HEADER, token);
        }
        if !key.is_empty() {
            req = req.header("idempotency-key", key);
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        };
        let response = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let code = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn session(&self, platform: &str, no: usize) -> String {
        let (status, body) = self
            .request(
                "POST",
                "/sessions",
                "",
                json!(RoomIdentity {
                    platform_id: platform.into(),
                    member: member(no)
                }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_value::<RoomSessionToken>(body)
            .unwrap()
            .token
    }

    async fn room(&self, method: &str, url: &str, token: &str, body: Value) -> RoomInfo {
        let (status, body) = self.request(method, url, token, body).await;
        assert_eq!(status, 200, "{method} {url}: {body}");
        serde_json::from_value(body).unwrap()
    }

    async fn publish(&self, host: &str, hb: &RoomHeartbeat) -> String {
        let room = self.room("POST", "", host, json!(hb)).await;
        format!("/{}", room.id)
    }

    async fn heartbeat(&self, path: &str, token: &str, hb: &RoomHeartbeat) -> RoomInfo {
        self.room("PUT", &format!("{path}/heartbeat"), token, json!(hb))
            .await
    }

    async fn queue(&self, path: &str, token: &str) -> RoomInfo {
        self.room("POST", &format!("{path}/queue"), token, Value::Null)
            .await
    }

    async fn balance(&self, room: &RoomInfo) -> RoomBalance {
        let active = self.db.read(db::active).await.unwrap();
        RoomBalance {
            round: room.round,
            revision: room.revision,
            request: BalanceRequest {
                members: room.snapshot.members.clone(),
                run_id: active.id,
                roster_revision: active.roster_revision,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

fn member(i: usize) -> LobbyMemberQuery {
    LobbyMemberQuery {
        puuid: format!("account-{i}"),
        game_name: format!("Player {i}"),
        tag_line: "TEST".into(),
    }
}

fn snapshot(n: usize) -> RoomHeartbeat {
    RoomHeartbeat {
        lobby_id: "lobby-one".into(),
        name: "测试房间".into(),
        seq: 1,
        members: (0..n).map(member).collect(),
        blue: (0..n.min(5)).map(|i| member(i).puuid).collect(),
        red: (5..n).map(|i| member(i).puuid).collect(),
        ..Default::default()
    }
}

#[tokio::test]
async fn signing_out_releases_identity_and_removes_only_owned_state() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let guest = t.session("CN", 20).await;
    let p = t.publish(&host, &snapshot(10)).await;
    t.queue(&p, &guest).await;
    assert_eq!(
        t.request("DELETE", "/sessions/me", &guest, Value::Null)
            .await
            .0,
        204
    );
    assert!(t.room("GET", &p, &host, Value::Null).await.queue.is_empty());
    assert_eq!(t.request("GET", "", &guest, Value::Null).await.0, 403);
    let next = t.session("CN", 20).await;
    assert_eq!(
        t.request("DELETE", "/sessions/me", &host, Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(t.request("GET", &p, &next, Value::Null).await.0, 404);
    assert_ne!(t.session("CN", 0).await, host);
}

#[tokio::test]
async fn auth_platform_isolation_sessions_and_expiration() {
    let t = Test::new();
    let host = t.session("cn", 0).await;
    let guest = t.session("CN", 20).await;
    let foreign = t.session("JP", 0).await;
    let other = Test::new();
    let p = t.publish(&host, &snapshot(2)).await;
    assert_eq!(other.request("GET", "", &host, Value::Null).await.0, 403);
    assert_eq!(t.send("GET", "", "", &host, "", Value::Null).await.0, 401);
    let denied = t.request("GET", "", "", Value::Null).await;
    assert_eq!(denied.0, 403);
    assert_eq!(denied.1["code"], "ROOM_SESSION_INVALID");
    assert_eq!(t.request("GET", &p, &foreign, Value::Null).await.0, 404);
    assert_eq!(
        t.request("GET", "", &foreign, Value::Null).await.1["rooms"],
        json!([])
    );
    let dir = t.request("GET", "", &guest, Value::Null).await.1;
    assert_eq!(dir["rooms"][0]["host"]["puuid"], "account-0");
    assert!(!dir.to_string().contains(&host));
    let denied = t
        .send("DELETE", &p, "admin-test", &guest, "", Value::Null)
        .await;
    assert_eq!(denied.0, 403);
    assert_eq!(denied.1["code"], "ROOM_PERMISSION_DENIED");
    assert_eq!(
        t.request("PUT", &format!("{p}/heartbeat"), &guest, json!(snapshot(2)))
            .await
            .0,
        403
    );
    assert_eq!(
        t.request("POST", "", &guest, json!(snapshot(2))).await.0,
        409
    );
    assert_eq!(
        t.request(
            "POST",
            "/sessions",
            "",
            json!({"platformId":"CN","member":member(0)})
        )
        .await
        .0,
        409
    );
    t.queue(&p, &guest).await;
    t.advance(15_000);
    assert!(!t.room("GET", &p, &guest, Value::Null).await.online);
    assert_eq!(
        t.request("POST", &format!("{p}/call"), &host, Value::Null)
            .await
            .0,
        409
    );
    t.advance(75_000);
    assert_eq!(t.request("GET", &p, &guest, Value::Null).await.0, 404);
    t.advance(45_000);
    assert_eq!(t.request("GET", "", &host, Value::Null).await.0, 403);
    assert_eq!(t.request("GET", "", &guest, Value::Null).await.0, 200);
    assert_ne!(t.session("CN", 0).await, host);
}

#[tokio::test]
async fn fifo_manual_fill_confirmation_timeouts_and_real_seating() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let a = t.session("CN", 20).await;
    let b = t.session("CN", 21).await;
    let c = t.session("CN", 22).await;
    let mut hb = snapshot(9);
    let p = t.publish(&host, &hb).await;
    for token in [&a, &b, &c] {
        assert!(t
            .queue(&p, token)
            .await
            .queue
            .iter()
            .all(|e| e.offer_id.is_none()));
    }
    let call = format!("{p}/call");
    let offer = format!("{p}/offer");
    assert_eq!(t.request("POST", &call, &a, Value::Null).await.0, 403);
    let info = t.room("POST", &call, &host, Value::Null).await;
    assert_eq!(
        info.queue.iter().filter(|e| e.offer_id.is_some()).count(),
        1
    );
    let first = json!(RoomOfferReply {
        offer_id: info.queue[0].offer_id.clone().unwrap(),
        accept: true
    });
    assert_eq!(t.request("PUT", &offer, &b, first.clone()).await.0, 403);
    t.advance(14_000);
    let accepted = t.room("PUT", &offer, &a, first.clone()).await;
    let retry = t.room("PUT", &offer, &a, first).await;
    assert_eq!(accepted.revision, retry.revision);
    assert_eq!(accepted.queue[0].expires_at, 1_104_000);
    for seq in 2..=7 {
        t.advance(14_000);
        hb.seq = seq;
        t.heartbeat(&p, &host, &hb).await;
    }
    t.advance(6_000);
    let timed_out = t.room("GET", &p, &b, Value::Null).await;
    assert_eq!(timed_out.queue.len(), 2);
    assert!(timed_out.queue[0].offer_id.is_none());
    let info = t.room("POST", &call, &host, Value::Null).await;
    assert_eq!(info.queue[0].member.puuid, member(21).puuid);
    let second = json!({"offerId":info.queue[0].offer_id,"accept":true});
    t.advance(14_000);
    hb.seq += 1;
    t.heartbeat(&p, &host, &hb).await;
    // Keep candidate C online while B misses its confirmation deadline.
    assert_eq!(t.request("GET", &p, &c, Value::Null).await.0, 200);
    for _ in 0..2 {
        t.advance(8_000);
        hb.seq += 1;
        t.heartbeat(&p, &host, &hb).await;
    }
    assert_eq!(t.request("PUT", &offer, &b, second).await.0, 409);
    let info = t.room("POST", &call, &host, Value::Null).await;
    assert_eq!(info.queue[0].member.puuid, member(22).puuid);
    let third = json!({"offerId":info.queue[0].offer_id,"accept":true});
    assert!(t.room("PUT", &offer, &c, third).await.queue[0].accepted);
    hb.seq += 1;
    hb.red.push(member(22).puuid);
    hb.members.push(member(22));
    let seated = t.heartbeat(&p, &host, &hb).await;
    assert!(seated.ever_full);
    assert!(seated.queue.is_empty());
}

#[tokio::test]
async fn spectators_keep_their_original_seat_until_real_departure_or_rest() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let guest = t.session("CN", 20).await;
    let mut hb = snapshot(10);
    let p = t.publish(&host, &hb).await;
    let queued = t.queue(&p, &guest).await;
    let req = t.balance(&queued).await;
    let shared = t
        .room("POST", &format!("{p}/balance"), &host, json!(req))
        .await;
    assert!(shared.plan.is_some());
    hb.spectators.push(member(31));
    hb.spectators.push(hb.members.pop().unwrap());
    hb.red.pop();
    for _ in 0..6 {
        hb.seq += 1;
        t.advance(10_000);
        let info = t.heartbeat(&p, &host, &hb).await;
        assert_eq!(info.plan, shared.plan);
        assert!(info.queue[0].offer_id.is_none());
    }
    hb.seq += 1;
    hb.spectators.pop();
    t.heartbeat(&p, &host, &hb).await;
    for _ in 0..2 {
        hb.seq += 1;
        t.advance(14_000);
        let info = t.heartbeat(&p, &host, &hb).await;
        assert!(info.queue[0].offer_id.is_none());
        assert_eq!(info.plan, shared.plan);
    }
    t.advance(2_000);
    let called = t.room("GET", &p, &guest, Value::Null).await;
    assert!(called.queue[0].offer_id.is_some());
    assert!(called.plan.is_none());
}

#[tokio::test]
async fn automatic_fill_waits_for_departure_and_postgame_return() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let a = t.session("CN", 20).await;
    let b = t.session("CN", 21).await;
    let mut hb = snapshot(10);
    let p = t.publish(&host, &hb).await;
    t.queue(&p, &a).await;
    t.queue(&p, &b).await;
    hb.seq += 1;
    std::mem::swap(&mut hb.blue, &mut hb.red);
    let swapped = t.heartbeat(&p, &host, &hb).await;
    assert!(swapped.queue.iter().all(|e| e.offer_id.is_none()));
    hb.seq += 1;
    hb.blue.pop();
    hb.members.pop();
    let departed = t.heartbeat(&p, &host, &hb).await;
    for _ in 0..2 {
        t.advance(14_000);
        hb.seq += 1;
        assert!(t.heartbeat(&p, &host, &hb).await.queue[0]
            .offer_id
            .is_none());
    }
    t.advance(2_000);
    let called = t.room("GET", &p, &a, Value::Null).await;
    assert!(called.queue[0].offer_id.is_some());
    assert!(called.queue[1].offer_id.is_none());
    assert!(called.revision > departed.revision);
    let mut in_game = RoomHeartbeat {
        phase: RoomPhase::Selecting,
        seq: hb.seq + 1,
        members: vec![],
        blue: vec![],
        red: vec![],
        ..hb.clone()
    };
    assert_eq!(
        t.heartbeat(&p, &host, &in_game)
            .await
            .snapshot
            .members
            .len(),
        9
    );
    in_game.seq += 1;
    in_game.phase = RoomPhase::InGame;
    t.heartbeat(&p, &host, &in_game).await;
    assert_eq!(
        t.request("POST", &format!("{p}/call"), &host, Value::Null)
            .await
            .0,
        409
    );
    for _ in 0..2 {
        t.advance(14_000);
        in_game.seq += 1;
        t.heartbeat(&p, &host, &in_game).await;
    }
    t.advance(2_000);
    let playing = t.room("GET", &p, &b, Value::Null).await;
    assert_eq!(playing.queue.len(), 1);
    assert!(playing.queue[0].offer_id.is_none());
    hb.seq = in_game.seq + 1;
    hb.lobby_id = "postgame-lobby".into();
    let back = t.heartbeat(&p, &host, &hb).await;
    assert_eq!(back.id, swapped.id);
    assert_eq!(back.round, 2);
    for _ in 0..4 {
        t.advance(14_000);
        hb.seq += 1;
        assert!(t.heartbeat(&p, &host, &hb).await.queue[0]
            .offer_id
            .is_none());
    }
    t.advance(4_000);
    assert!(t.room("GET", &p, &b, Value::Null).await.queue[0]
        .offer_id
        .is_some());
}

#[tokio::test]
async fn server_generated_plans_versioned_and_idempotent() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let guest = t.session("CN", 1).await;
    let mut hb = snapshot(10);
    let p = t.publish(&host, &hb).await;
    let before = t.room("GET", &p, &guest, Value::Null).await;
    hb.seq += 1;
    hb.members.reverse();
    let unchanged = t.heartbeat(&p, &host, &hb).await;
    assert_eq!(unchanged.revision, before.revision);
    assert_eq!(t.heartbeat(&p, &host, &hb).await.revision, before.revision);
    let req = t.balance(&before).await;
    let balance = format!("{p}/balance");
    let plan = format!("{p}/plan");
    assert_eq!(t.request("POST", &balance, &guest, json!(req)).await.0, 403);
    let original = req.request.clone();
    let expected =
        t.db.read(move |c| lobby::balance(c, original))
            .await
            .unwrap();
    let (a, b) = tokio::join!(
        t.room("POST", &balance, &host, json!(req)),
        t.room("POST", &balance, &host, json!(req))
    );
    assert_eq!(a.revision, b.revision);
    assert_eq!(
        a.plan.as_ref().unwrap().plan,
        *expected.plans.iter().find(|p| p.recommended).unwrap()
    );
    assert_eq!(a.plan.as_ref().unwrap().accounts["account-0"], "account-0");
    let manual = RoomBalance {
        revision: a.revision,
        index: Some(1),
        ..req
    };
    let manually = t.room("PUT", &plan, &host, json!(manual)).await;
    assert_eq!(manually.plan.as_ref().unwrap().plan, expected.plans[1]);
    assert_eq!(
        t.room("PUT", &plan, &host, json!(manual)).await.revision,
        manually.revision
    );
    hb.seq += 1;
    std::mem::swap(&mut hb.blue, &mut hb.red);
    assert_eq!(t.heartbeat(&p, &host, &hb).await.plan, manually.plan);
    let mut fake = json!(manual);
    fake["plan"] = json!({"totalScore":999999});
    assert_eq!(t.request("PUT", &plan, &host, fake).await.0, 422);
    let mut changed = hb.clone();
    changed.seq += 1;
    changed.members[0] = member(99);
    changed.blue[4] = member(99).puuid;
    let after = t.heartbeat(&p, &host, &changed).await;
    assert!(after.plan.is_none());
    assert_eq!(t.request("PUT", &plan, &host, json!(manual)).await.0, 409);
    let mut wrong = t.balance(&after).await;
    wrong.request.members[0] = member(54);
    assert_eq!(
        t.request("POST", &balance, &host, json!(wrong)).await.0,
        409
    );
}

#[tokio::test]
async fn cached_balance_is_rejected_after_the_rating_run_changes() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let path = t.publish(&host, &snapshot(10)).await;
    let room = t.room("GET", &path, &host, Value::Null).await;
    let balance = format!("{path}/balance");
    let body = json!(t.balance(&room).await);
    let first = t.room("POST", &balance, &host, body.clone()).await;
    assert!(first.plan.is_some());
    t.db.run(crate::rating_jobs::automatic).await.unwrap();
    assert_eq!(t.request("POST", &balance, &host, body).await.0, 409);
    let fresh = json!(t.balance(&first).await);
    assert_eq!(t.request("POST", &balance, &host, fresh).await.0, 200);
}

#[tokio::test]
async fn cross_room_queue_concurrency_and_retry_keys() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let other = t.session("CN", 1).await;
    let actor = t.session("CN", 20).await;
    let p = t.publish(&host, &snapshot(1)).await;
    let q = t
        .publish(
            &other,
            &RoomHeartbeat {
                lobby_id: "lobby-two".into(),
                ..snapshot(1)
            },
        )
        .await;
    let pq = format!("{p}/queue");
    let qq = format!("{q}/queue");
    let (a, b) = tokio::join!(
        t.request("POST", &pq, &actor, Value::Null),
        t.request("POST", &qq, &actor, Value::Null)
    );
    let active = match (a.0, b.0) {
        (200, 409) => p,
        (409, 200) => q,
        pair => panic!("{pair:?}"),
    };
    let join = format!("{active}/queue");
    let leave = format!("{active}/queue/me");
    assert_eq!(
        t.send("POST", &join, "member-test", &actor, "join-1", Value::Null)
            .await
            .0,
        200
    );
    assert!(t
        .room("DELETE", &leave, &actor, Value::Null)
        .await
        .queue
        .is_empty());
    assert_eq!(
        t.send("POST", &join, "member-test", &actor, "join-1", Value::Null)
            .await
            .1["queue"],
        json!([])
    );
    assert_eq!(
        t.send(
            "DELETE",
            &leave,
            "member-test",
            &actor,
            "join-1",
            Value::Null
        )
        .await
        .0,
        409
    );
}

#[tokio::test]
async fn resting_releases_departure_hold_and_idle_queue_entries_expire() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let player = t.session("CN", 9).await;
    let a = t.session("CN", 20).await;
    let stale = t.session("CN", 21).await;
    let mut hb = snapshot(10);
    let p = t.publish(&host, &hb).await;
    t.queue(&p, &a).await;
    t.queue(&p, &stale).await;
    let rest = format!("{p}/rest");
    let req = json!(RoomRest {
        puuid: member(9).puuid,
        resting: true,
        round: 1
    });
    assert_eq!(t.request("PUT", &rest, &a, req.clone()).await.0, 403);
    let requested = t.room("PUT", &rest, &player, req.clone()).await;
    assert_eq!(requested.resting, [member(9).puuid]);
    assert!(
        requested.queue[0].offer_id.is_none(),
        "physical seat still occupied"
    );
    assert_eq!(
        requested.revision,
        t.room("PUT", &rest, &host, req).await.revision
    );
    hb.seq += 1;
    hb.members.pop();
    hb.red.pop();
    let departed = t.heartbeat(&p, &host, &hb).await;
    assert!(
        departed.queue[0].offer_id.is_some(),
        "explicit rest skips the departure hold"
    );
    assert!(departed.queue[1].offer_id.is_none());
    hb.seq += 1;
    hb.members.push(member(23));
    hb.red.push(member(23).puuid);
    assert!(t
        .heartbeat(&p, &host, &hb)
        .await
        .queue
        .iter()
        .all(|e| e.offer_id.is_none()));
    for _ in 0..9 {
        t.advance(14_000);
        hb.seq += 1;
        t.heartbeat(&p, &host, &hb).await;
        assert_eq!(t.request("GET", "", &a, Value::Null).await.0, 200);
    }
    let current = t.room("GET", &p, &a, Value::Null).await;
    assert_eq!(current.queue.len(), 1);
    assert_eq!(current.queue[0].member.puuid, member(20).puuid);
    assert_eq!(t.request("GET", "", &stale, Value::Null).await.0, 403);
    assert_eq!(
        t.request(
            "PUT",
            &rest,
            &host,
            json!({"puuid":member(0).puuid,"resting":true,"round":0})
        )
        .await
        .0,
        409
    );
}

#[tokio::test]
async fn production_router_rejects_oversized_duplicate_and_stale_writes() {
    let db = ":memory:".into();
    let app = crate::router(crate::Config {
        database_path: db,
        member_token: "member-test".into(),
        admin_token: "admin-test".into(),
        bind_addr: "127.0.0.1:0".parse().unwrap(),
    })
    .unwrap();
    let t = Test { app, ..Test::new() };
    assert_eq!(
        t.send(
            "POST",
            "/sessions",
            "",
            "",
            "",
            json!({"platformId":"CN","member":member(0)})
        )
        .await
        .0,
        401
    );
    assert_eq!(t.request("POST", "/sessions", "", json!({"platformId":"CN","member":{"puuid":"fake","gameName":"x".repeat(40_000),"tagLine":""}})).await.0, 413);
    let host = t.session("CN", 0).await;
    let mut hb = snapshot(10);
    hb.red[0] = hb.blue[0].clone();
    assert_eq!(t.request("POST", "", &host, json!(hb)).await.0, 400);
    let mut hb = snapshot(10);
    let p = t.publish(&host, &hb).await;
    assert_eq!(t.publish(&host, &hb).await, p);
    hb.name = "changed without advancing seq".into();
    assert_eq!(
        t.request("PUT", &format!("{p}/heartbeat"), &host, json!(hb))
            .await
            .0,
        409
    );
    hb.seq += 1;
    t.heartbeat(&p, &host, &hb).await;
    assert_eq!(t.request("DELETE", &p, &host, Value::Null).await.0, 204);
    assert_eq!(t.request("DELETE", &p, &host, Value::Null).await.0, 204);
    assert_eq!(t.request("POST", "", &host, json!(hb)).await.0, 409);
    hb.seq += 1;
    assert_ne!(t.publish(&host, &hb).await, p);
}

#[tokio::test]
async fn shared_plan_maps_published_player_id_to_actual_account() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let player =
        t.db.run(|db| {
            crate::service::create(
                db,
                CreatePlayerRequest {
                    platform_id: "CN".into(),
                    puuid: member(0).puuid,
                    display_name: "Registered Player".into(),
                    ..Default::default()
                },
                AuthRole::Member,
            )
        })
        .await
        .unwrap();
    let room = t.room("POST", "", &host, json!(snapshot(10))).await;
    let mut req = t.balance(&room).await;
    req.request.constraints.locked_blue.push(player.id.clone());
    let path = format!("/{}/balance", room.id);
    let shared = t.room("POST", &path, &host, json!(req)).await.plan.unwrap();
    assert_eq!(shared.accounts[&player.id], member(0).puuid);
    assert_eq!(shared.accounts.len(), 10);
    assert!(shared.plan.blue.members.iter().any(|m| m.id == player.id));
    assert!(!shared.accounts.contains_key(&member(0).puuid));
}

#[tokio::test]
async fn selecting_blocks_confirmation_and_cancellation_reopens_lobby() {
    let t = Test::new();
    let host = t.session("CN", 0).await;
    let guest = t.session("CN", 20).await;
    let mut hb = snapshot(9);
    let p = t.publish(&host, &hb).await;
    t.queue(&p, &guest).await;
    let called = t
        .room("POST", &format!("{p}/call"), &host, Value::Null)
        .await;
    let reply = json!({"offerId":called.queue[0].offer_id,"accept":true});
    hb.seq += 1;
    hb.phase = RoomPhase::Selecting;
    t.heartbeat(&p, &host, &hb).await;
    let offer = format!("{p}/offer");
    assert_eq!(t.request("PUT", &offer, &guest, reply.clone()).await.0, 409);
    hb.seq += 1;
    hb.phase = RoomPhase::Lobby;
    let back = t.heartbeat(&p, &host, &hb).await;
    assert_eq!(back.round, 1);
    assert!(t.room("PUT", &offer, &guest, reply).await.queue[0].accepted);
}
