#[path = "seasons/support.rs"]
mod support;

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::time::Duration;
use support::*;
use zhenxin_core::*;
use zhenxin_server::db::now;

fn without_protocol(body: &Value, name: &str) -> Value {
    let mut body = body.clone();
    body.as_object_mut().unwrap().remove(name);
    body
}

fn slot(report: &MatchDetailResponse, id: i32) -> &ParticipantRatingDelta {
    report
        .deltas
        .iter()
        .find(|seat| seat.participant_id == id)
        .unwrap()
}

fn another_lineup(game: &mut MatchIngestPayload, blue: usize, red: usize) {
    let red_account = game.participants[red].puuid.clone();
    game.participants[red].puuid =
        std::mem::replace(&mut game.participants[blue].puuid, red_account);
}

async fn wait_for_report_end(end: i64) {
    // 手动结束取真实墙钟；边界后 1 ms 的战报在结束前不能上传。
    tokio::time::timeout(Duration::from_secs(2), async {
        while now() < end {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("系统时间未越过赛季边界");
}

#[tokio::test]
async fn first_preview_requires_published_v3_and_isolates_legacy_views() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let start = now() - 4 * STEP;
    seed(&app, 1..=10).await;
    let legacy = roster(&app).await;
    assert_eq!(legacy.config.algorithm, RatingAlgorithm::V2);
    assert!(list(&app).await.is_empty());
    error(
        &app,
        "POST",
        PREVIEW,
        ADMIN,
        plan(&legacy.run_id, start, None),
        400,
        "V3",
    )
    .await;

    let reports = [kiwi(1, start - 1), kiwi(2, start + STEP)];
    assert_eq!(ingest(&app, &reports).await.valid_custom, 2);
    let draft_v3 = rating_preview(
        &app,
        json!({"reason":"试算第五版", "ratingProtocol":3, "config":{"algorithm":"v3"}}),
    )
    .await;
    let still_v2 = roster(&app).await;
    assert_eq!(still_v2.config.algorithm, RatingAlgorithm::V2);
    error(
        &app,
        "POST",
        PREVIEW,
        ADMIN,
        plan(&still_v2.run_id, start, None),
        400,
        "V3",
    )
    .await;
    publish(
        &app,
        &draft_v3.id,
        json!({"reason":"发布第五版", "ratingProtocol":3}),
    )
    .await;
    let before = roster(&app).await;
    let report_before = detail(&app, 1).await;
    let record_path = format!("/api/v2/players/{}/record", puuid(1));
    let record_before: PlayerRecordResponse = get(&app, &record_path).await;
    assert_eq!(before.season_id, None);
    assert_eq!(before.valid_matches, 2);
    assert_eq!(record_before.entries.len(), 2);
    assert_eq!(report_before.decision.status, RatingStatus::Rated);

    let candidate = preview(&app, start, None).await;
    let diff: RunDiff = json_request(
        &app,
        "GET",
        &format!("{RUNS}/{}/diff", candidate.id),
        ADMIN,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(ids(&diff.seasons), [0, 1]);
    assert_eq!(roster(&app).await, before);
    assert_eq!(detail(&app, 1).await, report_before);
    assert_eq!(
        get::<PlayerRecordResponse>(&app, &record_path).await,
        record_before
    );
    assert!(list(&app).await.is_empty());
    let publish_path = format!("{RUNS}/{}/publish", candidate.id);
    error(
        &app,
        "POST",
        &publish_path,
        ADMIN,
        without_protocol(&protocols(), "seasonProtocol"),
        400,
        "seasonProtocol",
    )
    .await;
    assert_eq!(roster(&app).await, before);
    publish(&app, &candidate.id, protocols()).await;

    let seasons = list(&app).await;
    assert_eq!(ids(&seasons), [0, 1]);
    assert_eq!(
        (seasons[0].season.start_ms, seasons[0].season.end_ms),
        (0, Some(start))
    );
    assert_eq!(
        (seasons[1].season.start_ms, seasons[1].season.end_ms),
        (start, None)
    );
    assert_eq!(
        seasons[1].season.min_duration_secs,
        before.config.min_duration_secs
    );
    assert!(seasons
        .iter()
        .all(|s| s.updated_at > 0 && !s.reason.is_empty()));
    assert_eq!(
        (
            seasons[0].total_matches,
            seasons[0].rated_matches,
            seasons[0].players,
            seasons[0].ranked
        ),
        (1, 0, 0, 0)
    );
    assert_eq!(
        (
            seasons[1].total_matches,
            seasons[1].rated_matches,
            seasons[1].players,
            seasons[1].ranked
        ),
        (1, 1, 10, 0)
    );
    let current = roster(&app).await;
    assert_eq!(current.season_id, Some(1));
    assert_eq!(current.seasons, seasons);
    assert_eq!((current.total_matches, current.valid_matches), (1, 1));
    assert_eq!(player(&current, 1).stats.games_count, 1);
    assert_eq!(player(&current, 1).rating.season_start_score, Some(1500));

    let recap = detail(&app, 1).await;
    assert_eq!(recap.run_id, candidate.id);
    assert_eq!(recap.season_id, Some(0));
    assert_eq!(recap.estimated_end_ms, Some(start - 1));
    assert_eq!(recap.match_data, report_before.match_data);
    assert_eq!(recap.decision.status, RatingStatus::Archived);
    assert!(recap
        .decision
        .reason_codes
        .iter()
        .any(|reason| reason == "PRESEASON"));
    assert!(!recap.is_valid_custom);
    assert!(recap.decision.prediction.is_none());
    assert_eq!(recap.deltas.len(), 10);
    assert!(recap.deltas.iter().all(|seat| seat.contribution.is_some()
        && seat.event.is_none()
        && seat.delta.is_none()
        && seat.score_before.is_none()
        && seat.score_after.is_none()));
    error(
        &app,
        "PATCH",
        "/api/v2/admin/matches/CN/1/decision",
        ADMIN,
        json!({"manualOverride":true, "reason":"验证预赛季不可计分"}),
        400,
        "预赛季战报不能改为正式计分局",
    )
    .await;
    assert_eq!(detail(&app, 1).await, recap);
}

#[tokio::test]
async fn planned_s1_can_be_replaced_and_only_explicit_null_cancels_its_deadline() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    enable_v3(&app).await;
    let start = now() + STEP;
    let end = start + STEP;
    enable_seasons(&app, start, Some(end)).await;
    let replacement = preview(&app, start - 2 * STEP, Some(end)).await;
    assert_eq!(ids(&list(&app).await), [0]);
    publish(&app, &replacement.id, protocols()).await;
    let schedule = format!("{ADMIN_SEASONS}/1/schedule");
    let mut body = edit(&replacement.id);
    error(&app, "PATCH", &schedule, ADMIN, body.clone(), 400, "endMs").await;
    assert_eq!(list(&app).await[1].season.end_ms, Some(end));
    body["endMs"] = Value::Null;
    let cancelled = write_published(&app, "PATCH", &schedule, body).await;
    assert_eq!(list(&app).await[1].season.end_ms, None);
    assert!(!sandbox.advance(end).await);
    assert_eq!(roster(&app).await.run_id, cancelled.id);
}

#[tokio::test]
async fn conflicting_reports_cannot_auto_publish_and_closed_season_keeps_its_threshold() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=10).await;
    enable_v3(&app).await;
    let start = now() - STEP;
    let s1 = enable_seasons(&app, start, None).await;
    write_published(
        &app,
        "POST",
        &format!("{ADMIN_SEASONS}/1/end"),
        edit(&s1.id),
    )
    .await;
    let mut cfg = protocols();
    cfg["config"] = json!({"algorithm":"v3", "minDurationSecs": DURATION + 1});
    let draft = rating_preview(&app, cfg).await;
    publish(&app, &draft.id, protocols()).await;
    let seasons = list(&app).await;
    assert_eq!(seasons[1].season.min_duration_secs, 420);
    assert_eq!(seasons[2].season.min_duration_secs, DURATION + 1);

    let old = kiwi(401, start);
    let mut different = old.clone();
    different.game_duration -= 1;
    different.game_creation_ms += 1000;
    let result = ingest(
        &app,
        &[
            old,
            different,
            kiwi(402, start + 1000),
            kiwi(403, seasons[2].season.start_ms),
        ],
    )
    .await;
    assert_eq!(
        (result.conflicts, result.pending_review, result.valid_custom),
        (1, 1, 1)
    );
    assert!(!result.recomputed);
    let task = queued(&result);
    let conflict = detail(&app, 401).await;
    assert_eq!(conflict.decision.status, RatingStatus::Review);
    assert!(conflict.deltas.iter().all(|seat| seat.event.is_none()));
    assert_eq!(standings(&app, 1).await.valid_matches, 0);
    await_recalculation(&app, &task.task_id).await;
    let conflict = detail(&app, 401).await;
    assert_eq!(conflict.decision.status, RatingStatus::Review);
    assert!(conflict.deltas.iter().all(|seat| seat.event.is_none()));
    assert_eq!(detail(&app, 402).await.decision.status, RatingStatus::Rated);
    assert_eq!(
        detail(&app, 403).await.decision.status,
        RatingStatus::Archived
    );
    assert_eq!(standings(&app, 1).await.valid_matches, 1);
    assert_eq!(standings(&app, 2).await.valid_matches, 0);
}

#[tokio::test]
async fn estimated_end_controls_both_boundaries_and_read_scopes() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=10).await;
    enable_v3(&app).await;
    let start = now() - 5 * STEP;
    let initial = enable_seasons(&app, start, None).await;
    let settled = write_published(
        &app,
        "POST",
        &format!("{ADMIN_SEASONS}/1/end"),
        edit(&initial.id),
    )
    .await;
    let schedule = list(&app).await;
    assert_eq!(ids(&schedule), [0, 1, 2]);
    let cutoff = schedule[1].season.end_ms.unwrap();
    assert_eq!(schedule[2].season.start_ms, cutoff);
    assert_eq!(schedule[2].season.end_ms, None);
    let mut games = [
        kiwi(10, start - 1),
        kiwi(11, start),
        kiwi(12, cutoff - 1),
        kiwi(13, cutoff),
        kiwi(14, cutoff + 1),
    ];
    another_lineup(&mut games[3], 3, 8);
    another_lineup(&mut games[4], 4, 9);
    assert!(games[4].game_creation_ms < cutoff);
    wait_for_report_end(cutoff + 1).await;
    let upload = ingest(&app, &games).await;
    assert_eq!(
        (upload.inserted, upload.valid_custom, upload.pending_review),
        (5, 4, 0)
    );
    assert!(!upload.recomputed);
    let task = queued(&upload);
    assert_eq!(roster(&app).await.run_id, settled.id);
    let done = await_recalculation(&app, &task.task_id).await;
    let current = roster(&app).await;
    assert_ne!(current.run_id, settled.id);
    assert_eq!(current.run_id, done.run_id);
    assert_eq!(current.season_id, Some(2));
    for ((game, id), end) in
        games
            .iter()
            .zip([0, 1, 1, 2, 2])
            .zip([start - 1, start, cutoff - 1, cutoff, cutoff + 1])
    {
        let report = detail(&app, game.game_id).await;
        assert_eq!(report.season_id, Some(id), "对局 {}", game.game_id);
        assert_eq!(report.estimated_end_ms, Some(end));
        assert_eq!(report.match_data.game_creation_ms, game.game_creation_ms);
        assert_eq!(report.match_data.game_duration, DURATION);
        assert_eq!(
            report.decision.status,
            if id == 0 {
                RatingStatus::Archived
            } else {
                RatingStatus::Rated
            }
        );
    }

    let past = standings(&app, 1).await;
    let active = standings(&app, 2).await;
    assert_eq!(active, current);
    assert_eq!((past.total_matches, past.valid_matches), (2, 2));
    assert_eq!((active.total_matches, active.valid_matches), (2, 2));
    assert_eq!(
        (player(&past, 4).stats.wins, player(&past, 4).stats.losses),
        (2, 0)
    );
    assert_eq!(
        (
            player(&active, 4).stats.wins,
            player(&active, 4).stats.losses
        ),
        (1, 1)
    );
    error(
        &app,
        "GET",
        &format!("{SEASONS}/0/standings"),
        MEMBER,
        Value::Null,
        400,
        "正式赛季",
    )
    .await;

    let path = format!("/api/v2/players/{}/record", puuid(1));
    for (season, expected) in [(0, vec![10]), (1, vec![12, 11]), (2, vec![14, 13])] {
        let record: PlayerRecordResponse = get(&app, &format!("{path}?seasonId={season}")).await;
        assert_eq!(record.season_id, Some(season));
        assert_eq!(record.total_matches, expected.len());
        assert_eq!(
            record.matches.iter().map(|m| m.game_id).collect::<Vec<_>>(),
            expected
        );
        assert!(record.matches.iter().all(|m| m.season_id == Some(season)));
        let expected_rated = if season == 0 { 0 } else { expected.len() };
        assert_eq!(record.player.stats.games_count, expected_rated);
        assert_eq!(record.entries.len(), expected_rated);
        if season == 0 {
            assert!(record
                .samples
                .iter()
                .all(|sample| sample.stats.games_count == 0));
            assert!(record.matches[0].contribution_score.is_some());
            assert_eq!(record.matches[0].delta, None);
        }
        let matchups: MatchupsResponse = json_request(
            &app,
            "POST",
            &format!("{MATCHUPS}?seasonId={season}"),
            MEMBER,
            json!({"puuid":puuid(1)}),
            200,
        )
        .await;
        assert_eq!(matchups.season_id, Some(season));
        if season == 0 {
            assert!(matchups.players.is_empty());
        } else {
            let peer = matchups
                .players
                .iter()
                .find(|p| p.player_id.as_deref() == Some(&player(&current, 4).id))
                .unwrap();
            assert_eq!(
                (peer.ally.games, peer.enemy.games),
                if season == 1 { (2, 0) } else { (1, 1) }
            );
        }
        let history: CustomMatchesResponse =
            get(&app, &format!("{CUSTOM}?seasonId={season}")).await;
        assert_eq!(history.season_id, Some(season));
        assert_eq!(history.total_matches, expected.len());
        assert_eq!(
            history
                .matches
                .iter()
                .map(|m| m.game_id)
                .collect::<Vec<_>>(),
            expected
        );
        assert!(history.matches.iter().all(|m| m.season_id == Some(season)));
    }
    assert_eq!(
        get::<PlayerRecordResponse>(&app, &path).await.season_id,
        Some(2)
    );
    let all: CustomMatchesResponse =
        get(&app, &format!("{CUSTOM}?seasonId=-1&pageSize=2&page=2")).await;
    assert_eq!((all.season_id, all.total_matches), (Some(-1), 5));
    assert_eq!(
        all.matches
            .iter()
            .map(|m| (m.game_id, m.season_id))
            .collect::<Vec<_>>(),
        [(12, Some(1)), (11, Some(1))]
    );
    error(
        &app,
        "GET",
        &format!("{path}?seasonId=-1"),
        MEMBER,
        Value::Null,
        400,
        "赛季不存在",
    )
    .await;
    error(
        &app,
        "POST",
        &format!("{MATCHUPS}?seasonId=-1"),
        MEMBER,
        json!({"puuid":puuid(1)}),
        400,
        "赛季不存在",
    )
    .await;
}

#[tokio::test]
async fn placement_threshold_opening_scores_and_history_survive_rollover() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=13).await;
    enable_v3(&app).await;
    let start = now() - 13 * STEP;
    enable_seasons(&app, start, None).await;
    let initial = standings(&app, 1).await;
    let dates = (1..=9)
        .map(|n| kiwi(100 + n, start + n * STEP))
        .collect::<Vec<_>>();
    assert_eq!(ingest(&app, &dates).await.valid_custom, 9);
    let nine = standings(&app, 1).await;
    let rating_nine = &player(&nine, 1).rating;
    assert_eq!(
        (
            rating_nine.games_count,
            rating_nine.confidence,
            rating_nine.rank
        ),
        (9, ConfidenceLevel::Settling, None)
    );
    assert_eq!(list(&app).await[1].ranked, 0);

    let mut tenth = kiwi(110, start + 10 * STEP);
    tenth.participants[4].puuid = puuid(11);
    tenth.participants[9].puuid = puuid(12);
    assert_eq!(ingest(&app, &[tenth]).await.valid_custom, 1);
    let final_board = standings(&app, 1).await;
    let rated_players = [1, 2, 3, 4, 6, 7, 8, 9];
    assert_eq!(list(&app).await[1].ranked, rated_players.len());
    for n in rated_players {
        let r = &player(&final_board, n).rating;
        assert_eq!(
            (r.games_count, r.confidence),
            (10, ConfidenceLevel::Established)
        );
        assert!(r.rank.is_some());
        assert_eq!(r.season_start_score, Some(1500));
        assert_eq!(r.season_net_delta, Some(r.display_score - 1500));
    }
    for n in [5, 10] {
        let r = &player(&final_board, n).rating;
        assert_eq!((r.games_count, r.rank), (9, None));
        assert_ne!(r.display_score, 1500, "未定级成员也有当季分数，但不继承");
    }

    let projection: Vec<SeasonProjection> = json_request(
        &app,
        "GET",
        &format!("{ADMIN_SEASONS}/1/projection"),
        ADMIN,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(projection.len(), final_board.players.len());
    write_published(
        &app,
        "POST",
        &format!("{ADMIN_SEASONS}/1/end"),
        edit(&final_board.run_id),
    )
    .await;
    let opening = standings(&app, 2).await;
    let history = standings(&app, 1).await;
    assert_eq!(history.players, final_board.players);
    let mut odd_signs = (false, false);
    for n in 1..=13 {
        let prev = &player(&history, n).rating;
        let p = player(&opening, n);
        let projected = projection
            .iter()
            .find(|row| row.display_name == p.display_name)
            .unwrap();
        assert_eq!(projected.final_score, prev.display_score);
        assert_eq!(projected.opening_score, p.rating.display_score);
        assert_eq!(
            p.rating.inherited_from_season,
            rated_players.contains(&n).then_some(1)
        );
        let difference = prev.display_score - 1500;
        let expected = if rated_players.contains(&n) {
            if difference % 2 != 0 {
                odd_signs.0 |= difference > 0;
                odd_signs.1 |= difference < 0;
            }
            1500 + (f64::from(difference) * 0.5).round() as i32
        } else {
            1500
        };
        assert_eq!(
            p.rating.previous_final_score,
            (prev.games_count != 0).then_some(prev.display_score)
        );
        assert_eq!(p.rating.season_start_score, Some(expected));
        assert_eq!(p.rating.display_score, expected);
        assert_eq!(p.rating.season_net_delta, Some(0));
        assert_eq!(
            (p.rating.games_count, p.rating.rank, p.rating.confidence),
            (0, None, ConfidenceLevel::Provisional)
        );
        assert_eq!(
            (
                p.rating.wins,
                p.rating.losses,
                p.rating.current_streak,
                p.rating.streak_points
            ),
            (0, 0, 0, 0)
        );
        assert_eq!(p.rating.sigma, player(&initial, n).rating.sigma);
        assert_eq!(p.stats.games_count, 0);
    }
    assert_eq!(
        odd_signs,
        (true, true),
        "夹具必须实际覆盖正负两个半分取整分支"
    );

    let cutoff = list(&app).await[2].season.start_ms;
    assert_eq!(ingest(&app, &[kiwi(111, cutoff)]).await.valid_custom, 1);
    let report = detail(&app, 111).await;
    let current = roster(&app).await;
    let p = player(&current, 1);
    let first = slot(&report, 1);
    assert_eq!(
        first.score_before,
        player(&opening, 1).rating.season_start_score
    );
    assert_eq!(first.score_after, Some(p.rating.display_score));
    assert_eq!(p.rating.season_net_delta, first.delta);
    assert_eq!(
        (p.rating.games_count, p.rating.rank, p.stats.games_count),
        (1, None, 1)
    );
    assert_eq!(standings(&app, 1).await.players, final_board.players);
}

#[tokio::test]
async fn old_season_first_reports_and_current_out_of_order_replay_together() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=10).await;
    enable_v3(&app).await;
    let start = now() - 13 * STEP;
    enable_seasons(&app, start, None).await;
    let first_nine = (2..=10)
        .map(|n| kiwi(200 + n, start + n * STEP))
        .collect::<Vec<_>>();
    assert_eq!(ingest(&app, &first_nine).await.valid_custom, 9);
    let first_run = roster(&app).await.run_id;
    write_published(
        &app,
        "POST",
        &format!("{ADMIN_SEASONS}/1/end"),
        edit(&first_run),
    )
    .await;
    let cutoff = list(&app).await[2].season.start_ms;
    wait_for_report_end(cutoff + 1).await;
    let newest = kiwi(212, cutoff + 1);
    let sequential = ingest(&app, std::slice::from_ref(&newest)).await;
    assert_eq!((sequential.valid_custom, sequential.recomputed), (1, true));
    assert_eq!(slot(&detail(&app, 212).await, 1).score_before, Some(1500));

    let candidate = rating_preview(&app, protocols()).await;
    let old_board = standings(&app, 1).await;
    let current_board = roster(&app).await;
    let mut late_current = kiwi(211, cutoff);
    another_lineup(&mut late_current, 4, 9);
    let late = ingest(&app, std::slice::from_ref(&late_current)).await;
    assert_eq!(
        (
            late.inserted,
            late.pending_review,
            late.valid_custom,
            late.recomputed
        ),
        (1, 0, 1, false)
    );
    let task = queued(&late);
    let pending = detail(&app, 211).await;
    assert_eq!(pending.season_id, Some(2));
    assert_eq!(
        pending.auto_recalculation.as_ref().unwrap().task_id,
        task.task_id
    );
    assert!(!pending.is_valid_custom);
    assert!(pending.deltas.iter().all(|d| d.event.is_none()));
    let reviews_path = "/api/v2/admin/reviews";
    error(
        &app,
        "GET",
        reviews_path,
        MEMBER,
        Value::Null,
        403,
        "需要管理员权限",
    )
    .await;
    let reviews: Vec<ReviewItem> =
        json_request(&app, "GET", reviews_path, ADMIN, Value::Null, 200).await;
    assert!(!reviews
        .iter()
        .any(|item| item.game_id == 211 && item.platform_id == "CN"));

    let old = kiwi(201, start + STEP);
    let backfill = ingest(&app, std::slice::from_ref(&old)).await;
    assert_eq!(
        (
            backfill.inserted,
            backfill.valid_custom,
            backfill.pending_review,
            backfill.recomputed
        ),
        (1, 1, 0, false)
    );
    assert_eq!(queued(&backfill).task_id, task.task_id);
    assert_eq!(roster(&app).await.run_id, current_board.run_id);
    assert_eq!(standings(&app, 1).await.valid_matches, 9);
    assert_eq!(slot(&detail(&app, 212).await, 1).score_before, Some(1500));
    request(&app, "POST", RUNS, ADMIN, protocols(), 409).await;
    request(
        &app,
        "POST",
        &format!("{RUNS}/{}/publish", candidate.id),
        ADMIN,
        protocols(),
        409,
    )
    .await;
    let done = await_recalculation(&app, &task.task_id).await;
    let updated_old = standings(&app, 1).await;
    let updated_current = roster(&app).await;
    assert_ne!(updated_current.run_id, current_board.run_id);
    assert_eq!(updated_current.run_id, done.run_id);
    assert_eq!(player(&old_board, 1).rating.games_count, 9);
    let final_score = &player(&updated_old, 1).rating;
    assert_eq!(
        (
            final_score.games_count,
            player(&updated_old, 1).stats.games_count
        ),
        (10, 10)
    );
    assert!(final_score.rank.is_some());
    let r = &player(&updated_current, 1).rating;
    assert_eq!(r.games_count, 2);
    assert_eq!(r.previous_final_score, Some(final_score.display_score));
    let new_opening = 1500 + (f64::from(final_score.display_score - 1500) / 2.0).round() as i32;
    assert_ne!(new_opening, 1500);
    assert_eq!(r.season_start_score, Some(new_opening));
    let earlier = detail(&app, 211).await;
    assert_eq!(earlier.decision.status, RatingStatus::Rated);
    assert_eq!(slot(&earlier, 1).score_before, Some(new_opening));
    assert_eq!(
        slot(&detail(&app, 212).await, 1).score_before,
        slot(&earlier, 1).score_after
    );
    assert_eq!(detail(&app, 201).await.decision.status, RatingStatus::Rated);

    let duplicate = ingest(&app, &[old, newest]).await;
    assert_eq!(
        (
            duplicate.skipped_existing,
            duplicate.inserted,
            duplicate.valid_custom,
            duplicate.recomputed
        ),
        (2, 0, 0, false)
    );
    assert_eq!(roster(&app).await, updated_current);
    assert_eq!(standings(&app, 1).await, updated_old);
    error(
        &app,
        "POST",
        &format!("{RUNS}/{}/publish", candidate.id),
        ADMIN,
        protocols(),
        409,
        "冲突",
    )
    .await;
    assert_eq!(roster(&app).await, updated_current);

    let fresh = rating_preview(&app, protocols()).await;
    assert_eq!(detail(&app, 211).await, earlier);
    let diff: RunDiff = json_request(
        &app,
        "GET",
        &format!("{RUNS}/{}/diff", fresh.id),
        ADMIN,
        Value::Null,
        200,
    )
    .await;
    assert!(diff.matches.is_empty());
    error(
        &app,
        "POST",
        &format!("{RUNS}/{}/publish", fresh.id),
        MEMBER,
        protocols(),
        403,
        "需要管理员权限",
    )
    .await;
    assert_eq!(detail(&app, 211).await, earlier);
    publish(&app, &fresh.id, protocols()).await;
    assert_eq!(detail(&app, 211).await.decision.status, RatingStatus::Rated);
    let reviews: Vec<ReviewItem> =
        json_request(&app, "GET", reviews_path, ADMIN, Value::Null, 200).await;
    assert!(!reviews
        .iter()
        .any(|item| item.game_id == 211 && item.platform_id == "CN"));
    assert_eq!(player(&roster(&app).await, 1).rating.games_count, 2);
    assert_eq!(standings(&app, 1).await.players, updated_old.players);

    // 重传修改时长会试图把已归属 S2 的对局移回 S1：保留底稿、边界和已发布能力。
    let before = detail(&app, 211).await;
    let before_run = roster(&app).await.run_id;
    late_current.game_duration -= 1;
    let conflict = ingest(&app, &[late_current]).await;
    assert_eq!(
        (conflict.conflicts, conflict.inserted, conflict.recomputed),
        (1, 0, false)
    );
    assert_eq!(detail(&app, 211).await, before);
    assert_eq!(roster(&app).await.run_id, before_run);
}

#[tokio::test]
async fn writes_require_permissions_protocols_and_the_current_plan() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    let v3 = enable_v3(&app).await;
    let start = now() - STEP;
    let cutoff = now() + STEP;
    let p = plan(&v3.id, start, None);
    error(&app, "GET", SEASONS, "", Value::Null, 401, "口令无效或缺失").await;
    error(
        &app,
        "GET",
        &format!("{SEASONS}/1/standings"),
        "",
        Value::Null,
        401,
        "口令无效或缺失",
    )
    .await;
    for protocol in ["ratingProtocol", "seasonProtocol"] {
        let missing = without_protocol(&p, protocol);
        // 直接赛季路由的协议字段必填，缺字段由 Axum Json 提取器返回文本 422。
        let text = request(&app, "POST", PREVIEW, ADMIN, missing, 422).await;
        assert!(text.contains(protocol), "{text}");
        let mut unsupported = p.clone();
        unsupported[protocol] = json!(0);
        error(
            &app,
            "POST",
            PREVIEW,
            ADMIN,
            unsupported,
            400,
            "支持赛季管理",
        )
        .await;
    }
    error(&app, "POST", PREVIEW, MEMBER, p, 403, "需要管理员权限").await;
    let season = enable_seasons(&app, start, None).await;
    let schedule_path = format!("{ADMIN_SEASONS}/1/schedule");
    let end_path = format!("{ADMIN_SEASONS}/1/end");
    let mut schedule = edit(&season.id);
    schedule["endMs"] = json!(cutoff);
    error(
        &app,
        "PATCH",
        &schedule_path,
        MEMBER,
        schedule.clone(),
        403,
        "需要管理员权限",
    )
    .await;
    error(
        &app,
        "POST",
        &end_path,
        MEMBER,
        edit(&season.id),
        403,
        "需要管理员权限",
    )
    .await;
    for (method, path, body) in [
        ("PATCH", &schedule_path, &schedule),
        ("POST", &end_path, &edit(&season.id)),
    ] {
        let text = request(
            &app,
            method,
            path,
            ADMIN,
            without_protocol(body, "seasonProtocol"),
            422,
        )
        .await;
        assert!(text.contains("seasonProtocol"), "{text}");
    }
    let missing = without_protocol(&protocols(), "seasonProtocol");
    error(
        &app,
        "POST",
        RUNS,
        ADMIN,
        missing.clone(),
        400,
        "seasonProtocol",
    )
    .await;
    error(
        &app,
        "POST",
        &format!("{RUNS}/{}/rollback", v3.id),
        ADMIN,
        missing,
        400,
        "seasonProtocol",
    )
    .await;
    error(
        &app,
        "POST",
        &format!("{RUNS}/{}/publish", season.id),
        MEMBER,
        protocols(),
        403,
        "需要管理员权限",
    )
    .await;
    error(
        &app,
        "POST",
        PREVIEW,
        ADMIN,
        plan(&season.id, start - 1, None),
        409,
        "起点不可更改",
    )
    .await;
    let mut past = schedule.clone();
    past["endMs"] = json!(now() - 1);
    error(
        &app,
        "PATCH",
        &schedule_path,
        ADMIN,
        past,
        400,
        "截止时间必须在未来",
    )
    .await;
    let mut changing_start = schedule.clone();
    changing_start["startMs"] = json!(start - 1);
    error(
        &app,
        "PATCH",
        &schedule_path,
        ADMIN,
        changing_start,
        409,
        "分界已锁定",
    )
    .await;

    let scheduled = write_published(&app, "PATCH", &schedule_path, schedule).await;
    assert_ne!(scheduled.id, season.id);
    assert_eq!(list(&app).await[1].season.end_ms, Some(cutoff));
    let before_cutoff = rating_preview(&app, protocols()).await;
    error(
        &app,
        "POST",
        &end_path,
        ADMIN,
        edit(&season.id),
        409,
        "冲突",
    )
    .await;
    assert!(!sandbox.advance(cutoff - 1).await);
    assert_eq!(roster(&app).await.run_id, scheduled.id);
    assert!(sandbox.advance(cutoff).await);
    let rolled = roster(&app).await;
    assert_eq!(rolled.season_id, Some(2));
    assert_eq!(ids(&rolled.seasons), [0, 1, 2]);
    assert_eq!(rolled.seasons[1].season.start_ms, start);
    assert_eq!(rolled.seasons[1].season.end_ms, Some(cutoff));
    assert_eq!(rolled.seasons[1].reason, "定时换季");
    assert_eq!(rolled.seasons[2].season.start_ms, cutoff);
    error(
        &app,
        "POST",
        &format!("{RUNS}/{}/publish", before_cutoff.id),
        ADMIN,
        protocols(),
        409,
        "冲突",
    )
    .await;
    error(
        &app,
        "POST",
        &end_path,
        ADMIN,
        edit(&rolled.run_id),
        409,
        "冲突",
    )
    .await;
    let mut historical_schedule = edit(&rolled.run_id);
    historical_schedule["endMs"] = json!(cutoff + STEP);
    error(
        &app,
        "PATCH",
        &schedule_path,
        ADMIN,
        historical_schedule,
        409,
        "冲突",
    )
    .await;
    assert!(!sandbox.advance(cutoff + STEP).await);
    assert_eq!(roster(&app).await, rolled);
}

fn storage_counts(db: &Connection) -> ([i64; 7], String) {
    db.query_row(
        "SELECT (SELECT count(*) FROM rating_runs), (SELECT count(*) FROM rating_run_seasons),
                (SELECT count(*) FROM season_rating_snapshots), (SELECT count(*) FROM match_season_assignments),
                (SELECT count(*) FROM rating_events), input_revision, roster_revision, active_run_id
         FROM rating_publications",
        [], |row| Ok(([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?], row.get(7)?)),
    ).unwrap()
}

#[tokio::test]
async fn restart_catches_up_overdue_boundaries_and_rolls_back_a_failed_publication() {
    let sandbox = Sandbox::new();
    let app = sandbox.router();
    seed(&app, 1..=10).await;
    enable_v3(&app).await;
    let start = now() + STEP;
    let cutoff = start + STEP;
    let waiting = enable_seasons(&app, start, Some(cutoff)).await;
    let recap = kiwi(301, now() - 4 * STEP);
    let upload = ingest(&app, std::slice::from_ref(&recap)).await;
    assert_eq!(
        (upload.inserted, upload.valid_custom, upload.pending_review),
        (1, 0, 0)
    );
    let plan = list(&app).await;
    assert_eq!(ids(&plan), [0]);
    assert_eq!(
        (plan[0].season.end_ms, plan[0].season.scheduled_end_ms),
        (Some(start), Some(cutoff))
    );
    let before = roster(&app).await;
    assert_eq!(before.season_id, Some(0));
    assert_eq!(before.run_id, waiting.id);
    assert_eq!((before.total_matches, before.valid_matches), (1, 0));
    assert_eq!(player(&before, 1).stats.games_count, 0);
    assert_eq!(detail(&app, 301).await.season_id, Some(0));
    drop(app);

    // 模拟停机期间跨过起止两道分界；只修改隔离库中正式批次的未来计划，不改战报。
    let restarted_at = now();
    let overdue_start = restarted_at - 2 * STEP;
    let overdue_cutoff = restarted_at - STEP;
    let db = sandbox.sqlite();
    assert_eq!(db.execute("UPDATE rating_run_seasons SET end_ms=?1,scheduled_end_ms=?2 WHERE run_id=?3 AND season_id=0",
        params![overdue_start, overdue_cutoff, waiting.id]).unwrap(), 1);
    let before_fault = storage_counts(&db);
    // 在写入候选赛季、快照、归属之后，在切换正式指针时注入真实 SQLite 故障。
    db.execute_batch("CREATE TRIGGER test_fail_season_publication BEFORE UPDATE OF active_run_id ON rating_publications
        WHEN NEW.active_run_id <> OLD.active_run_id BEGIN SELECT RAISE(ABORT, 'synthetic season publication fault'); END;").unwrap();
    let fault = sandbox
        .try_router()
        .expect_err("启动时换季不得吞掉发布故障");
    assert!(
        matches!(fault, zhenxin_server::error::ApiError::Sql(ref e)
        if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
        && e.to_string().contains("synthetic season publication fault")),
        "{fault:?}"
    );
    assert_eq!(
        storage_counts(&db),
        before_fault,
        "失败事务不得留下候选、归属或快照"
    );
    let persisted: (i64, i64) = db
        .query_row(
            "SELECT end_ms,scheduled_end_ms FROM seasons WHERE season_id=0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(persisted, (overdue_start, overdue_cutoff));
    db.execute_batch("DROP TRIGGER test_fail_season_publication")
        .unwrap();

    let restarted = sandbox.router();
    let after = roster(&restarted).await;
    assert_ne!(after.run_id, waiting.id);
    assert_eq!(after.season_id, Some(2));
    assert_eq!(ids(&after.seasons), [0, 1, 2]);
    assert_eq!(
        (
            after.seasons[0].season.end_ms,
            after.seasons[0].season.scheduled_end_ms
        ),
        (Some(overdue_start), None)
    );
    assert_eq!(
        (
            after.seasons[1].season.start_ms,
            after.seasons[1].season.end_ms
        ),
        (overdue_start, Some(overdue_cutoff))
    );
    assert_eq!(
        (
            after.seasons[2].season.start_ms,
            after.seasons[2].season.end_ms
        ),
        (overdue_cutoff, None)
    );
    assert_eq!(
        storage_counts(&db).0[0],
        before_fault.0[0] + 1,
        "两道分界必须只发布一个批次"
    );
    let after_recap = detail(&restarted, 301).await;
    assert_eq!(after_recap.match_data, recap);
    assert_eq!(after_recap.season_id, Some(0));
    assert_eq!(after_recap.decision.status, RatingStatus::Archived);
    assert_eq!(player(&after, 1).rating.season_start_score, Some(1500));
    drop(restarted);
    assert_eq!(
        roster(&sandbox.router()).await,
        after,
        "再次启动不得重复换季或发布"
    );
}
