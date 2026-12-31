#[allow(dead_code)]
#[path = "seasons/support.rs"]
mod support;

use axum::Router;
use serde_json::{json, Value};
use support::{
    await_recalculation, detail, get, ingest, json_request, kiwi, player, puuid, roster, seed,
    Sandbox,
};
use support::{ADMIN, MEMBER, RUNS, STEP};
use zhenxin_core::*;
use zhenxin_server::{
    db::{now, Database},
    recalculation::process_due,
};

const STATUS: &str = "/api/v2/rating-status";
const RETRY: &str = "/api/v2/admin/rating-status/retry";
const INGEST: &str = "/api/v2/matches/ingest";
const PLAYERS: &str = "/api/v2/roster/players";
const REVIEWS: &str = "/api/v2/admin/reviews";
const ROSTER_SIX: [i32; 6] = [1, 2, 3, 6, 7, 8];

fn game(id: i64) -> MatchIngestPayload {
    let mut game = kiwi(id, 1_700_000_000_000 + id * STEP);
    // 让顺序影响能力、贡献和预测，不以同质战报验证重放。
    for p in &mut game.participants {
        p.win = (p.team_id == 100) == (id % 3 != 0);
        p.kills += ((id + i64::from(p.participant_id)) % 3) as i32;
    }
    game
}

fn games(ids: std::ops::RangeInclusive<i64>) -> Vec<MatchIngestPayload> {
    ids.map(game).collect()
}

fn database(sandbox: &Sandbox) -> Database {
    let sqlite = sandbox.sqlite();
    Database::open(sqlite.path().expect("隔离库应有路径").as_ref()).unwrap()
}

async fn status(app: &Router) -> RatingStatusResponse {
    get(app, STATUS).await
}

fn pending(task: &Option<AutoRecalculation>) -> &AutoRecalculation {
    let task = task.as_ref().expect("响应应携带自动重算任务");
    assert!(task.is_pending(), "{task:?}");
    assert!(!task.task_id.is_empty(), "{task:?}");
    assert!(task.pending_count > 0, "{task:?}");
    task
}

fn assert_idle(state: &RatingStatusResponse) {
    let task = &state.auto_recalculation;
    assert_eq!(task.status, "idle", "{state:?}");
    assert_eq!(task.pending_count, 0, "{state:?}");
    assert!(task.error.is_none(), "{state:?}");
}

async fn finish(app: &Router, db: &Database) -> RatingStatusResponse {
    process_due(db, now() + 12_000).await.unwrap();
    let state = status(app).await;
    let state = if state.auto_recalculation.is_pending() {
        // 路由自带的 worker 可能先认领同一个任务。
        await_recalculation(app, &state.auto_recalculation.task_id).await
    } else {
        state
    };
    assert_idle(&state);
    state
}

async fn admin_get<T: serde::de::DeserializeOwned>(app: &Router, path: &str) -> T {
    json_request(app, "GET", path, ADMIN, Value::Null, 200).await
}

async fn admin_detail(app: &Router, id: i64) -> MatchDetailResponse {
    admin_get(app, &format!("/api/v2/matches/CN/{id}")).await
}

async fn record(app: &Router, n: i32) -> PlayerRecordResponse {
    get(
        app,
        &format!("/api/v2/players/{}/record?pageSize=100", puuid(n)),
    )
    .await
}

fn event_count(sandbox: &Sandbox, run: &str) -> i64 {
    sandbox
        .sqlite()
        .query_row(
            "SELECT count(*) FROM rating_events WHERE run_id=?1",
            [run],
            |row| row.get(0),
        )
        .unwrap()
}

fn account(n: i32) -> Value {
    json!({"puuid":puuid(n), "platformId":"CN", "gameName":format!("Synthetic{n}"),
        "tagLine":"TEST"})
}

async fn enroll(app: &Router, n: i32, name: &str) -> PlayerProfile {
    let mut body = account(n);
    body["displayName"] = json!(name);
    json_request(app, "POST", PLAYERS, MEMBER, body, 200).await
}

fn slot(game: &MatchDetailResponse, id: i32) -> &ParticipantRatingDelta {
    game.deltas.iter().find(|d| d.participant_id == id).unwrap()
}

fn decision_path(id: i64) -> String {
    format!("/api/v2/admin/matches/CN/{id}/decision")
}

fn decision_request(detail: &MatchDetailResponse, manual_override: Option<bool>) -> Value {
    json!({"manualOverride":manual_override, "reason":"已核对合成战报", "autoApply":true,
        "runId":detail.run_id, "rosterRevision":detail.roster_revision,
        "reviewRevision":detail.review_revision.expect("管理员详情缺少审核版本")})
}

#[tokio::test]
async fn backfill_twenty_after_ten_matches_chronological_replay() {
    compare_replay(false).await;
}

#[tokio::test]
async fn v3_backfill_matches_all_three_hundred_events_and_contributions() {
    compare_replay(true).await;
}

async fn compare_replay(v3: bool) {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;

    if v3 {
        support::enable_v3(&app).await;
    }

    // 对照库从同一名单快照开始，保留决定评分聚合顺序的成员 UUID。
    let control = Sandbox::new();
    let control_path = control.sqlite().path().unwrap().to_owned();
    sandbox
        .sqlite()
        .execute("VACUUM INTO ?1", [&control_path])
        .unwrap();
    let reference = control.router();
    let reference_db = database(&control);
    let seeded = roster(&app).await;
    let cloned = roster(&reference).await;
    assert_eq!(seeded.run_id, cloned.run_id);
    assert_eq!((seeded.total_matches, cloned.total_matches), (0, 0));
    for n in ROSTER_SIX {
        assert_eq!(
            player(&seeded, n).id,
            player(&cloned, n).id,
            "成员 {n} 的 UUID"
        );
    }

    let recent = ingest(&app, &games(21..=30)).await;
    assert_eq!((recent.inserted, recent.valid_custom), (10, 10));
    assert!(recent.recomputed);
    assert!(recent.auto_recalculation.is_none());
    let before = roster(&app).await;
    assert_eq!((before.total_matches, before.valid_matches), (10, 10));
    assert_eq!(event_count(&sandbox, &before.run_id), 100);

    let mut old = games(1..=20);
    old.reverse();
    let report = ingest(&app, &old).await;
    assert_eq!(
        (report.inserted, report.valid_custom, report.pending_review),
        (20, 20, 0)
    );
    assert!(!report.recomputed);
    let task = pending(&report.auto_recalculation);
    assert_eq!(task.pending_count, 20);

    let waiting = roster(&app).await;
    assert_eq!(waiting.run_id, before.run_id);
    assert_eq!((waiting.total_matches, waiting.valid_matches), (30, 10));
    assert_eq!(pending(&waiting.auto_recalculation).task_id, task.task_id);
    assert_eq!(player(&waiting, 1).rating, player(&before, 1).rating);
    let new_detail = detail(&app, 1).await;
    assert_eq!(
        pending(&new_detail.auto_recalculation).task_id,
        task.task_id
    );
    assert!(new_detail.deltas.iter().all(|d| d.event.is_none()));
    let history = record(&app, 1).await;
    assert_eq!(history.entries.len(), 10);
    assert_eq!(history.matches.len(), 30);
    assert!(history
        .matches
        .iter()
        .all(|m| m.recalculating == (m.game_id <= 20)));

    let published = finish(&app, &db).await;
    assert_ne!(published.run_id, before.run_id);
    assert!(published.roster_revision > waiting.roster_revision);
    assert!(published.auto_recalculation.last_success_at.is_some());
    let actual = roster(&app).await;
    assert_eq!((actual.total_matches, actual.valid_matches), (30, 30));
    assert_eq!(event_count(&sandbox, &actual.run_id), 300);
    let actual_record = record(&app, 1).await;
    assert!(actual_record
        .matches
        .iter()
        .all(|m| !m.recalculating && m.is_valid_custom));

    let chronological = ingest(&reference, &games(1..=30)).await;
    assert_eq!(
        (chronological.inserted, chronological.valid_custom),
        (30, 30)
    );
    finish(&reference, &reference_db).await;
    let expected = roster(&reference).await;
    assert_eq!(expected.valid_matches, 30);
    assert_eq!(actual.rule_version, expected.rule_version);
    for n in ROSTER_SIX {
        let (a, b) = (player(&actual, n), player(&expected, n));
        assert_eq!(a.rating, b.rating, "成员 {n} 的能力快照");
        assert_eq!(a.stats, b.stats, "成员 {n} 的聚合统计");
    }
    let expected_record = record(&reference, 1).await;
    assert_eq!(actual_record.entries, expected_record.entries);
    assert_eq!(actual_record.samples, expected_record.samples);
    for id in 1..=30 {
        let a = admin_detail(&app, id).await;
        let b = admin_detail(&reference, id).await;
        assert_eq!(a.decision, b.decision, "对局 {id} 的资格和预测");
        assert_eq!((a.deltas.len(), b.deltas.len()), (10, 10));
        assert!(a.deltas.iter().all(|d| d.event.is_some()), "对局 {id}");
        assert_eq!(a.deltas, b.deltas, "对局 {id} 的十人事件");
    }
}

#[tokio::test]
async fn ten_concurrent_uploaders_only_publish_one_set_of_events() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=10).await;
    let before = roster(&app).await;
    let mut uploads = tokio::task::JoinSet::new();
    for slot in 1..=10 {
        let app = app.clone();
        uploads.spawn(async move {
            json_request::<IngestResponse>(
                &app,
                "POST",
                INGEST,
                MEMBER,
                json!({"matches":[game(1)],"uploadedBy":puuid(slot)}),
                200,
            )
            .await
        });
    }
    let (mut inserted, mut skipped, mut publications) = (0, 0, 0);
    while let Some(response) = uploads.join_next().await {
        let response = response.unwrap();
        inserted += response.inserted;
        skipped += response.skipped_existing;
        publications += usize::from(response.recomputed);
    }
    assert_eq!((inserted, skipped, publications), (1, 9, 1));
    let after = roster(&app).await;
    assert_eq!(after.valid_matches, 1);
    assert_eq!(event_count(&sandbox, &after.run_id), 10);
    let run: RatingRun = admin_get(&app, &format!("{RUNS}/{}", after.run_id)).await;
    assert_eq!(run.parent_id.as_ref(), Some(&before.run_id));
    assert_idle(&status(&app).await);
}

#[tokio::test]
async fn overlapping_client_uploads_share_one_background_publication() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    ingest(&app, &[game(10)]).await;
    let initial = finish(&app, &db).await;

    let left = json!({"matches":games(1..=3), "uploadedBy":puuid(1)});
    let right = json!({"matches":games(2..=4), "uploadedBy":puuid(6)});
    let (a, b): (IngestResponse, IngestResponse) = tokio::join!(
        json_request(&app, "POST", INGEST, MEMBER, left, 200),
        json_request(&app, "POST", INGEST, MEMBER, right, 200),
    );
    assert_eq!(a.received + b.received, 6);
    assert_eq!(a.inserted + b.inserted, 4);
    assert_eq!(a.skipped_existing + b.skipped_existing, 2);
    assert_eq!(a.valid_custom + b.valid_custom, 4);
    assert_eq!(a.conflicts + b.conflicts, 0);
    assert!(!a.recomputed && !b.recomputed);
    let task_id = &pending(&a.auto_recalculation).task_id;
    assert_eq!(&pending(&b.auto_recalculation).task_id, task_id);
    // 积压期间，后续顺序新局也只能排到同一任务，不得先发布。
    let sequential = ingest(&app, &[game(11)]).await;
    assert_eq!((sequential.inserted, sequential.valid_custom), (1, 1));
    assert!(!sequential.recomputed);
    assert_eq!(&pending(&sequential.auto_recalculation).task_id, task_id);
    let queued = status(&app).await;
    assert_eq!(queued.run_id, initial.run_id);
    assert_eq!(queued.auto_recalculation.task_id, *task_id);
    assert_eq!(queued.auto_recalculation.pending_count, 5);

    // 这里不快进，验证真实路由启动的后台 worker 能完成发布。
    let published = await_recalculation(&app, task_id).await;
    assert_idle(&published);
    assert_ne!(published.run_id, initial.run_id);
    assert!(published.auto_recalculation.last_success_at.is_some());
    let board = roster(&app).await;
    assert_eq!((board.total_matches, board.valid_matches), (6, 6));
    assert_eq!(event_count(&sandbox, &published.run_id), 60);
    let run: RatingRun = admin_get(&app, &format!("{RUNS}/{}", published.run_id)).await;
    assert_eq!(run.parent_id.as_deref(), Some(initial.run_id.as_str()));
    assert!(run.active);

    let duplicate = ingest(&app, &games(1..=4)).await;
    assert_eq!(
        (
            duplicate.inserted,
            duplicate.skipped_existing,
            duplicate.valid_custom
        ),
        (0, 4, 0)
    );
    assert!(!duplicate.recomputed);
    assert_eq!(finish(&app, &db).await, published);
}

#[tokio::test]
async fn enrollment_promotes_two_plus_three_and_merges_fifteen_guest_games() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;

    let mut uploads = games(1..=15);
    let mut short_roster = game(16);
    short_roster.participants[2].puuid = puuid(11);
    uploads.push(short_roster);
    let result = ingest(&app, &uploads).await;
    assert_eq!(
        (result.inserted, result.valid_custom, result.pending_review),
        (16, 15, 1)
    );
    finish(&app, &db).await;
    let before = roster(&app).await;
    assert_eq!(before.valid_matches, 15);
    let review = detail(&app, 16).await;
    assert_eq!(review.decision.status, RatingStatus::Review);
    assert_eq!(
        (review.decision.blue_roster, review.decision.red_roster),
        (2, 3)
    );
    let old_guest_event = slot(&admin_detail(&app, 15).await, 4).clone();
    assert!(!old_guest_event.is_roster_member);
    assert!(old_guest_event.event.is_some());
    assert!(slot(&detail(&app, 15).await, 4).event.is_none());
    let guests: Vec<GuestSummary> = admin_get(&app, "/api/v2/admin/guests").await;
    assert_eq!(
        guests
            .iter()
            .find(|g| g.subject_id == old_guest_event.subject_id)
            .unwrap()
            .games_count,
        15
    );

    let joined = enroll(&app, 4, "合成访客转正").await;
    assert!(!joined.pending_review);
    let task = pending(&joined.auto_recalculation);
    let waiting = roster(&app).await;
    assert_eq!(waiting.run_id, before.run_id);
    assert!(waiting.players.iter().all(|p| p.id != joined.id));
    assert!(waiting.recalculating_puuids.contains(&puuid(4)));
    assert_eq!(pending(&waiting.auto_recalculation).task_id, task.task_id);
    let duplicate = enroll(&app, 4, "合成访客转正").await;
    assert_eq!(duplicate.id, joined.id);
    assert_eq!(pending(&duplicate.auto_recalculation).task_id, task.task_id);

    let complete = finish(&app, &db).await;
    let after = roster(&app).await;
    assert_eq!(after.run_id, complete.run_id);
    assert_ne!(after.run_id, before.run_id);
    assert_eq!(after.valid_matches, 16);
    assert_eq!(after.players.len(), before.players.len() + 1);
    assert!(!after.recalculating_puuids.contains(&puuid(4)));
    let member = player(&after, 4);
    assert_eq!(member.id, joined.id);
    assert!(!member.pending_review);
    assert_eq!(member.rating.games_count, 16);
    assert!(member.rating.rank.is_some());
    let history = record(&app, 4).await;
    assert_eq!((history.entries.len(), history.total_matches), (16, 16));
    let guest_history = admin_detail(&app, 15).await;
    let merged = slot(&guest_history, 4);
    assert_eq!(merged.subject_id, joined.id);
    let promoted = detail(&app, 16).await;
    assert!(promoted.is_valid_custom);
    assert_eq!(
        (promoted.decision.blue_roster, promoted.decision.red_roster),
        (3, 3)
    );
    assert_eq!(
        slot(&promoted, 4).player_id.as_deref(),
        Some(joined.id.as_str())
    );
    assert!(slot(&promoted, 4).event.is_some());
    let guests: Vec<GuestSummary> = admin_get(&app, "/api/v2/admin/guests").await;
    assert!(guests
        .iter()
        .all(|g| g.subject_id != old_guest_event.subject_id));
    assert_eq!(event_count(&sandbox, &after.run_id), 160);
}

#[tokio::test]
async fn bind_rejects_accounts_in_the_same_game_but_replays_a_disjoint_alias() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    let mut alias_game = game(2);
    alias_game.participants[0].puuid = puuid(11);
    ingest(&app, &[game(1), alias_game]).await;
    let before = finish(&app, &db).await;
    let board = roster(&app).await;
    let owner = &player(&board, 1).id;
    let path = format!("{PLAYERS}/{owner}/accounts");
    let failure: Value = json_request(&app, "POST", &path, ADMIN, account(4), 409).await;
    assert!(failure["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert_eq!(status(&app).await, before);
    assert_eq!(player(&roster(&app).await, 1).accounts.len(), 1);
    assert!(slot(&detail(&app, 1).await, 4).player_id.is_none());

    let bound: PlayerProfile = json_request(&app, "POST", &path, ADMIN, account(11), 200).await;
    pending(&bound.auto_recalculation);
    let published = finish(&app, &db).await;
    let after = roster(&app).await;
    assert_ne!(published.run_id, before.run_id);
    assert_eq!(after.valid_matches, 2);
    let member = player(&after, 1);
    assert_eq!(&member.id, owner);
    assert_eq!(member.accounts.len(), 2);
    assert!(member.accounts.iter().any(|a| a.puuid == puuid(11)));
    assert!(member.accounts.iter().all(|a| a.puuid != puuid(4)));
    assert_eq!(member.rating.games_count, 2);
    let resolved = detail(&app, 2).await;
    assert_eq!(
        slot(&resolved, 1).player_id.as_deref(),
        Some(owner.as_str())
    );
    assert_eq!(event_count(&sandbox, &after.run_id), 20);
}

#[tokio::test]
async fn automatic_replay_leaves_rules_identity_and_legacy_decisions_in_the_manual_draft() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    ingest(&app, &games(10..=11)).await;
    finish(&app, &db).await;
    let before = roster(&app).await;
    let first = detail(&app, 10).await;
    let second = admin_detail(&app, 11).await;
    let old_slot = slot(&second, 4);
    assert!(old_slot.subject_id.starts_with("guest:"));

    let staged: Value = json_request(
        &app,
        "PUT",
        "/api/v2/admin/matches/CN/11/participants/4/identity",
        ADMIN,
        json!({"subjectId":"temporary", "reason":"待核对的单局身份纠正"}),
        200,
    )
    .await;
    assert_eq!(staged, json!({"pendingReview":true}));
    let legacy: MatchDetailResponse = json_request(
        &app,
        "PATCH",
        &decision_path(10),
        ADMIN,
        json!({"manualOverride":false, "reason":"旧客户端暂存排除"}),
        200,
    )
    .await;
    assert_eq!(legacy.manual_override, None);
    assert_idle(&status(&app).await);
    let config = ScoringConfig {
        min_duration_secs: 600,
        ..before.config.clone()
    };
    let candidate =
        support::rating_preview(&app, json!({"config":config, "reason":"人工试算时长规则"})).await;
    assert_ne!(candidate.rule_version, before.rule_version);

    let mut early = game(1);
    early.game_duration = 500;
    let upload = ingest(&app, &[early]).await;
    assert_eq!((upload.valid_custom, upload.pending_review), (1, 0));
    pending(&upload.auto_recalculation);
    support::request(
        &app,
        "POST",
        RUNS,
        ADMIN,
        json!({"reason":"重算积压期间试算不得受理"}),
        409,
    )
    .await;
    let published = finish(&app, &db).await;
    let automatic = roster(&app).await;
    assert_ne!(automatic.run_id, before.run_id);
    assert_eq!(automatic.run_id, published.run_id);
    assert_eq!(automatic.rule_version, before.rule_version);
    assert_eq!(automatic.config, before.config);
    assert_eq!(automatic.valid_matches, 3);
    assert!(detail(&app, 1).await.is_valid_custom);
    let unchanged = detail(&app, 10).await;
    assert_eq!(unchanged.manual_override, first.manual_override);
    assert!(unchanged.is_valid_custom);
    assert_eq!(
        slot(&admin_detail(&app, 11).await, 4).subject_id,
        old_slot.subject_id
    );

    let publish_path = format!("{RUNS}/{}/publish", candidate.id);
    support::request(
        &app,
        "POST",
        &publish_path,
        ADMIN,
        json!({"reason":"旧试算"}),
        409,
    )
    .await;
    let refreshed = support::rating_preview(&app, json!({"reason":"重新核对人工草稿"})).await;
    assert_eq!(refreshed.rule_version, candidate.rule_version);
    support::publish(&app, &refreshed.id, json!({"reason":"确认发布人工草稿"})).await;
    let manual = roster(&app).await;
    assert_eq!(manual.config.min_duration_secs, 600);
    assert_eq!(manual.valid_matches, 1);
    assert!(!detail(&app, 1).await.is_valid_custom);
    assert_eq!(detail(&app, 10).await.manual_override, Some(false));
    assert_ne!(
        slot(&admin_detail(&app, 11).await, 4).subject_id,
        old_slot.subject_id
    );
    assert_eq!(event_count(&sandbox, &manual.run_id), 10);
}

#[tokio::test]
async fn verified_backfill_replays_but_conflicting_reports_stay_in_review() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    let mut incomplete = game(10);
    incomplete.participants[0].capture.assists = FieldQuality::Missing;
    ingest(&app, &[incomplete, game(11)]).await;
    let before = finish(&app, &db).await;
    assert_eq!(
        detail(&app, 10).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );

    let mut conflict = game(11);
    conflict.game_duration += 60;
    let conflict_report = ingest(&app, std::slice::from_ref(&conflict)).await;
    assert_eq!(conflict_report.conflicts, 1);
    assert_idle(&status(&app).await);
    let mut repaired = game(10);
    repaired.participants[0].capture.assists = FieldQuality::Verified;
    let repair = ingest(&app, std::slice::from_ref(&repaired)).await;
    assert_eq!((repair.updated_existing, repair.pending_review), (1, 0));
    assert!(!repair.recomputed);
    pending(&repair.auto_recalculation);
    assert_eq!(
        detail(&app, 10).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    let after = finish(&app, &db).await;
    assert_ne!(after.run_id, before.run_id);
    assert_ne!(
        detail(&app, 10).await.decision.contribution_quality,
        ContributionQuality::OutcomeOnly
    );
    let unchanged = admin_detail(&app, 11).await;
    assert_eq!(unchanged.match_data.game_duration, game(11).game_duration);
    assert!(unchanged
        .decision
        .reason_codes
        .iter()
        .any(|c| c == "INGEST_CONFLICT"));
    let reviews: Vec<ReviewItem> = admin_get(&app, REVIEWS).await;
    assert!(reviews.iter().any(|r| r.game_id == 11));
    assert_eq!(event_count(&sandbox, &after.run_id), 20);

    let duplicates = ingest(&app, &[repaired, conflict]).await;
    assert_eq!(
        (
            duplicates.conflicts,
            duplicates.updated_existing,
            duplicates.skipped_existing
        ),
        (0, 0, 2)
    );
    assert_eq!(finish(&app, &db).await, after);
}

#[tokio::test]
async fn single_game_approval_rejects_stale_versions_and_publishes_without_manual_run() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, [1, 2, 6, 7, 8]).await;
    let report = ingest(&app, &[game(1)]).await;
    assert_eq!((report.valid_custom, report.pending_review), (0, 1));
    let mut invalid = game(2);
    invalid.game_duration = 300;
    ingest(&app, &[invalid]).await;
    let invalid = admin_detail(&app, 2).await;
    support::request(
        &app,
        "PATCH",
        &decision_path(2),
        ADMIN,
        decision_request(&invalid, Some(true)),
        400,
    )
    .await;
    assert_eq!(admin_detail(&app, 2).await.manual_override, None);
    assert_idle(&status(&app).await);
    let old = admin_detail(&app, 1).await;
    assert_eq!(old.decision.status, RatingStatus::Review);
    assert_eq!(old.manual_override, None);

    let path = decision_path(1);
    let mut stale_run = decision_request(&old, Some(true));
    stale_run["runId"] = json!("synthetic-stale-run");
    support::request(&app, "PATCH", &path, ADMIN, stale_run, 409).await;
    let mut stale_roster = decision_request(&old, Some(true));
    stale_roster["rosterRevision"] = json!(old.roster_revision - 1);
    support::request(&app, "PATCH", &path, ADMIN, stale_roster, 409).await;

    let mut competing = game(1);
    competing.game_duration += 60;
    assert_eq!(ingest(&app, &[competing]).await.conflicts, 1);
    let fresh = admin_detail(&app, 1).await;
    assert_ne!(fresh.review_revision, old.review_revision);
    assert!(fresh
        .decision
        .reason_codes
        .iter()
        .any(|code| code == "INGEST_CONFLICT"));
    let fresh_body = decision_request(&fresh, Some(true));
    let mut stale_review = fresh_body.clone();
    stale_review["reviewRevision"] = json!(old.review_revision);
    support::request(&app, "PATCH", &path, ADMIN, stale_review, 409).await;
    assert_idle(&status(&app).await);
    assert_eq!(admin_detail(&app, 1).await.manual_override, None);

    support::request(&app, "PATCH", &path, MEMBER, fresh_body.clone(), 403).await;
    let approval: MatchDetailResponse =
        json_request(&app, "PATCH", &path, ADMIN, fresh_body.clone(), 200).await;
    let task = pending(&approval.auto_recalculation);
    assert_eq!(approval.run_id, fresh.run_id);
    assert_eq!(approval.manual_override, None);
    assert_eq!(status(&app).await.auto_recalculation.task_id, task.task_id);
    let published = finish(&app, &db).await;
    assert_ne!(published.run_id, fresh.run_id);
    let confirmed = admin_detail(&app, 1).await;
    assert_eq!(confirmed.run_id, published.run_id);
    assert_eq!(confirmed.manual_override, Some(true));
    assert_eq!(confirmed.decision.status, RatingStatus::Rated);
    assert!(!confirmed
        .decision
        .reason_codes
        .iter()
        .any(|code| code == "INGEST_CONFLICT"));
    assert_eq!(confirmed.match_data.game_duration, game(1).game_duration);
    let reviews: Vec<ReviewItem> = admin_get(&app, REVIEWS).await;
    assert!(reviews.iter().all(|r| r.game_id != 1));
    assert_eq!(event_count(&sandbox, &published.run_id), 10);
    support::request(&app, "PATCH", &path, ADMIN, fresh_body, 409).await;
    assert_eq!(finish(&app, &db).await, published);
}

#[tokio::test]
async fn single_game_exclusion_and_reset_each_publish_against_the_latest_detail() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    ingest(&app, &games(1..=2)).await;
    let before = finish(&app, &db).await;
    let first = admin_detail(&app, 1).await;
    let second = admin_detail(&app, 2).await;
    let before_player = record(&app, 1).await;
    assert!(first.is_valid_custom && second.is_valid_custom);
    assert_eq!(before_player.entries.len(), 2);

    let path = decision_path(1);
    let exclusion: MatchDetailResponse = json_request(
        &app,
        "PATCH",
        &path,
        ADMIN,
        decision_request(&first, Some(false)),
        200,
    )
    .await;
    pending(&exclusion.auto_recalculation);
    assert!(exclusion.is_valid_custom, "排队回执仍应使用正式判定");
    let excluded = finish(&app, &db).await;
    assert_ne!(excluded.run_id, before.run_id);
    let current = admin_detail(&app, 1).await;
    assert_eq!(current.manual_override, Some(false));
    assert_eq!(current.decision.status, RatingStatus::Archived);
    assert!(current.deltas.iter().all(|d| d.event.is_none()));
    assert_eq!(roster(&app).await.valid_matches, 1);
    assert_eq!(event_count(&sandbox, &excluded.run_id), 10);

    let reset: MatchDetailResponse = json_request(
        &app,
        "PATCH",
        &path,
        ADMIN,
        decision_request(&current, None),
        200,
    )
    .await;
    pending(&reset.auto_recalculation);
    assert_eq!(reset.manual_override, Some(false));
    let restored = finish(&app, &db).await;
    assert_ne!(restored.run_id, excluded.run_id);
    let first_restored = admin_detail(&app, 1).await;
    assert_eq!(first_restored.manual_override, None);
    assert_eq!(first_restored.decision, first.decision);
    assert_eq!(first_restored.deltas, first.deltas);
    assert_eq!(admin_detail(&app, 2).await.deltas, second.deltas);
    let after_player = record(&app, 1).await;
    assert_eq!(after_player.entries, before_player.entries);
    assert_eq!(after_player.player.rating, before_player.player.rating);
    assert_eq!(event_count(&sandbox, &restored.run_id), 20);
}

#[tokio::test]
async fn queued_backfill_survives_restart_without_a_retry_request() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, ROSTER_SIX).await;
    assert!(ingest(&app, &[game(3)]).await.recomputed);
    let before = status(&app).await;
    let before_enqueue = now();

    let report = ingest(&app, &games(1..=2)).await;
    let task_id = &pending(&report.auto_recalculation).task_id;
    assert_eq!(status(&app).await.run_id, before.run_id);
    drop(app);

    let restarted = sandbox.router();
    let recovered = status(&restarted).await;
    assert_eq!(recovered.run_id, before.run_id);
    assert_eq!(&recovered.auto_recalculation.task_id, task_id);
    assert!(recovered.auto_recalculation.is_pending());
    assert_eq!(recovered.auto_recalculation.pending_count, 2);
    assert_eq!(roster(&restarted).await.valid_matches, 1);

    let db = database(&sandbox);
    // 使用上传前的时间基准验证尚未到期，不依赖本机请求耗时。
    process_due(&db, before_enqueue + 1_000).await.unwrap();
    assert_eq!(status(&restarted).await, recovered);
    let published = finish(&restarted, &db).await;
    assert_ne!(published.run_id, before.run_id);
    assert_eq!(roster(&restarted).await.valid_matches, 3);
    assert_eq!(event_count(&sandbox, &published.run_id), 30);
    assert_eq!(finish(&restarted, &db).await, published);
}

#[tokio::test]
async fn failed_publication_keeps_the_old_board_and_recovers_once_after_restart() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let db = database(&sandbox);
    seed(&app, ROSTER_SIX).await;
    ingest(&app, &games(2..=3)).await;
    finish(&app, &db).await;
    let baseline = roster(&app).await;
    let sqlite = sandbox.sqlite();
    sqlite.execute_batch(
        "CREATE TRIGGER test_fail_auto_publication BEFORE UPDATE OF active_run_id ON rating_publications
         WHEN NEW.active_run_id <> OLD.active_run_id
         BEGIN SELECT RAISE(ABORT, 'synthetic auto publication fault'); END;",
    ).unwrap();

    let upload = ingest(&app, &[game(1)]).await;
    let task_id = &pending(&upload.auto_recalculation).task_id;
    let mut state = status(&app).await;
    let at = now();
    // 每次跨过退避时间；不依赖精确的退避间隔或最大次数。
    for step in 1..=16 {
        process_due(&db, at + step * 60_000).await.unwrap();
        state = status(&app).await;
        let task = &state.auto_recalculation;
        assert_eq!(state.run_id, baseline.run_id);
        assert_eq!(&task.task_id, task_id);
        assert_eq!(task.pending_count, 1);
        assert!(task.failures > 0 && task.error.is_some(), "{state:?}");
        if task.status == "failed" {
            break;
        }
        assert_eq!(task.status, "retrying", "{state:?}");
    }
    assert_eq!(state.auto_recalculation.status, "failed", "{state:?}");
    let failed_board = roster(&app).await;
    assert_eq!(
        (failed_board.total_matches, failed_board.valid_matches),
        (3, 2)
    );
    assert_eq!(player(&failed_board, 1).rating, player(&baseline, 1).rating);
    assert_eq!(event_count(&sandbox, &baseline.run_id), 20);
    let leaked: i64 = sqlite
        .query_row(
            "SELECT count(*) FROM rating_events WHERE run_id<>?1",
            [&baseline.run_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0, "发布失败不能留下半成品事件");
    assert!(detail(&app, 1)
        .await
        .deltas
        .iter()
        .all(|d| d.event.is_none()));

    drop(app);
    drop(db);
    sqlite
        .execute_batch("DROP TRIGGER test_fail_auto_publication")
        .unwrap();
    let restarted = sandbox.router();
    let db = database(&sandbox);
    assert_eq!(status(&restarted).await, state);
    let retry = json!({"taskId":task_id});
    support::request(&restarted, "POST", RETRY, MEMBER, retry.clone(), 403).await;
    let queued: RatingStatusResponse =
        json_request(&restarted, "POST", RETRY, ADMIN, retry, 200).await;
    assert_eq!(&queued.auto_recalculation.task_id, task_id);
    assert!(queued.auto_recalculation.is_pending());
    assert_eq!(queued.run_id, baseline.run_id);

    let published = finish(&restarted, &db).await;
    assert_ne!(published.run_id, baseline.run_id);
    assert!(published.auto_recalculation.last_success_at.is_some());
    assert_eq!(roster(&restarted).await.valid_matches, 3);
    assert_eq!(event_count(&sandbox, &published.run_id), 30);
    let run: RatingRun = admin_get(&restarted, &format!("{RUNS}/{}", published.run_id)).await;
    assert_eq!(run.parent_id.as_deref(), Some(baseline.run_id.as_str()));
    assert!(run.active);
    assert_eq!(ingest(&restarted, &[game(1)]).await.skipped_existing, 1);
    assert_eq!(finish(&restarted, &db).await, published);

    drop(restarted);
    drop(db);
    let again = sandbox.router();
    assert_eq!(status(&again).await, published);
    assert_eq!(event_count(&sandbox, &published.run_id), 30);
}
