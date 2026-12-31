use crate::{db, publication::*, rating_jobs, seasons, service};

const FIRST: i64 = 1_000_000;
const SECOND: i64 = 10_000_000;
const THIRD: i64 = 20_000_000;
const GUEST: &str = "guest:test-player-10";

fn game(id: i64, end: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: end - 420_000,
        game_duration: 420,
        game_type: "CUSTOM_GAME".into(),
        game_mode: "KIWI".into(),
        queue_id: 3270,
        map_id: 12,
        participants: (1..=10)
            .map(|slot| IngestParticipant {
                participant_id: slot,
                team_id: if slot <= 5 { 100 } else { 200 },
                win: slot <= 5,
                champion_id: slot,
                puuid: format!("test-player-{slot}"),
                game_name: format!("测试玩家 {slot}"),
                capture: CaptureInfo {
                    win: FieldQuality::Verified,
                    early_surrender: FieldQuality::Verified,
                    ..CaptureInfo::missing()
                },
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    for sql in [
        include_str!("../../../migrations/001_init.sql"),
        include_str!("../../../migrations/002_rating_v2.sql"),
        include_str!("../../../migrations/003_client_accounts.sql"),
        include_str!("../../../migrations/004_timeline_backfill.sql"),
        include_str!("../../../migrations/005_seasons.sql"),
        include_str!("../../../migrations/006_auto_recalculation.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    bootstrap(&db).unwrap();
    db.execute(
        "UPDATE rating_runs SET rule_version=?1 WHERE id=?2",
        params![
            rule_id(&db, &ScoringConfig::v3()).unwrap(),
            active(&db).unwrap().id
        ],
    )
    .unwrap();
    for i in 1..=9 {
        let profile = PlayerProfile {
            id: format!("roster-{i}"),
            display_name: format!("名单 {i}"),
            accounts: vec![PlayerAccount {
                puuid: format!("test-player-{i}"),
                platform_id: "CN".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        refresh_profile(&db, &profile.id, Some(&profile)).unwrap();
    }
    let games = std::iter::once(game(1, FIRST - 1))
        .chain((0..10).map(|i| game(i + 2, FIRST + i * 600_000)))
        .chain(std::iter::once_with(|| {
            let mut g = game(12, SECOND);
            // 上季稳定访客本季未登场，但应保留历史档案和继承先验。
            g.participants[9].puuid = "test-player-new".into();
            g
        }))
        .collect();
    service::ingest(
        &db,
        IngestRequest {
            matches: games,
            ..Default::default()
        },
    )
    .unwrap();
    db
}

fn configure(db: &Connection, start: i64) -> String {
    seasons::preview(
        db,
        seasons::SeasonRequest {
            run_id: active(db).unwrap().id,
            reason: "启用合成数据赛季".into(),
            rating_protocol: 3,
            season_protocol: 1,
            start_ms: Some(start),
            end_ms: None,
        },
    )
    .unwrap()
    .id
}

fn candidate(db: &Connection) -> String {
    let initially = configure(db, FIRST);
    activate(db, &initially, "合成数据开季").unwrap();
    let a = active(db).unwrap();
    db.execute(
        "UPDATE rating_run_seasons SET end_ms=?1 WHERE run_id=?2 AND season_id=1",
        params![SECOND, a.id],
    )
    .unwrap();
    let mut plan = seasons::load(db, &a.id).unwrap();
    plan.push(Season {
        id: 2,
        start_ms: SECOND,
        end_ms: None,
        scheduled_end_ms: None,
        min_duration_secs: 420,
    });
    rating_jobs::season_run(db, plan, "合成数据定时换季", true)
        .unwrap()
        .id
}

fn rating(db: &Connection, run: &str, season: i64, subject: &str) -> PlayerRating {
    let json: String = db.query_row("SELECT rating_json FROM season_rating_snapshots WHERE run_id=?1 AND season_id=?2 AND subject_id=?3",
        params![run, season, subject], |r| r.get(0)).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn historical_guest_projection_current_entries_and_profile_edits_are_isolated() {
    let db = fixture();
    let run = candidate(&db);
    let first = rating(&db, &run, 1, GUEST);
    let second = rating(&db, &run, 2, GUEST);
    assert_eq!(first.games_count, 10);
    assert_eq!(second.games_count, 0);
    assert_eq!(second.previous_final_score, Some(first.display_score));
    assert_eq!(second.display_score, scoring::opening_score(GUEST, &first));
    assert_ne!(second.display_score, 1500);
    activate(&db, &run, "核对分季发布").unwrap();
    assert!(rated_history(&db, &run, GUEST, None, -1)
        .unwrap()
        .is_empty());
    assert_eq!(
        rated_history_for(&db, &run, GUEST, Some(10), -1, Some(1))
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        rated_history(&db, &run, "roster-1", Some(1), -1)
            .unwrap()
            .len(),
        1
    );
    assert!(rated_history_for(&db, &run, "roster-1", None, -1, Some(0))
        .unwrap()
        .is_empty());

    let id = "new-profile";
    let mut new = PlayerProfile {
        id: id.into(),
        display_name: "新成员".into(),
        ..Default::default()
    };
    refresh_profile(&db, id, Some(&new)).unwrap();
    let created = rating(&db, &run, 2, id);
    assert_eq!(created.season_start_score, Some(1500));
    assert_eq!(created.season_net_delta, Some(0));
    new.note = "新备注".into();
    refresh_profile(&db, id, Some(&new)).unwrap();
    assert_eq!(rating(&db, &run, 2, id), created);
    super::validate(&db, &run, &ScoringConfig::v3()).unwrap();
    refresh_profile(&db, id, None).unwrap();
    assert!(!db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM season_rating_snapshots WHERE subject_id=?1)",
            [id],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
}

#[test]
fn mismatched_schedule_projection_inheritance_or_event_chain_never_switch_the_pointer() {
    let db = fixture();
    let run = candidate(&db);
    let base = active(&db).unwrap().id;
    for sql in [
        "DELETE FROM match_season_assignments WHERE run_id=?1 AND game_id=1",
        "UPDATE match_season_assignments SET season_id=1 WHERE run_id=?1 AND game_id=1",
        "UPDATE rating_snapshots SET rating_json=json_set(rating_json,'$.gamesCount',999) WHERE run_id=?1 AND subject_id='roster-1'",
        "UPDATE season_rating_snapshots SET stats_json=json_set(stats_json,'$.gamesCount',999) WHERE run_id=?1 AND season_id=1 AND subject_id='roster-1'",
        "DELETE FROM season_rating_snapshots WHERE run_id=?1 AND season_id=1 AND subject_id='guest:test-player-10'",
        "UPDATE season_rating_snapshots SET rating_json=json_set(rating_json,'$.seasonStartScore',1666) WHERE run_id=?1 AND season_id=1 AND subject_id='roster-1'",
        "UPDATE season_rating_snapshots SET rating_json=json_set(rating_json,'$.inheritedFromSeason',0) WHERE run_id=?1 AND season_id=1 AND subject_id='roster-1'",
        "UPDATE rating_events SET delta_json=json_set(delta_json,'$.event.muBefore',99) WHERE run_id=?1 AND game_id=5 AND subject_id='roster-1'",
    ] {
        let tx = db.unchecked_transaction().unwrap();
        assert!(tx.execute(sql, [&run]).unwrap()>0, "{sql}");
        assert!(matches!(activate(&tx, &run, "拒绝损坏的批次"), Err(ApiError::Bad(_))), "{sql}");
        assert_eq!(active(&tx).unwrap().id, base);
        tx.rollback().unwrap();
    }
    activate(&db, &run, "原始候选保持可发布").unwrap();
}

#[test]
fn scheduled_s1_has_only_preseason_and_neutral_current_snapshot() {
    let db = fixture();
    let start = db::now() + THIRD;
    let run = configure(&db, start);
    assert_eq!(seasons::summaries(&db, &run).unwrap()[0].rated_matches, 0);
    activate(&db, &run, "预赛季只保留复盘").unwrap();
    let profile = db::player(&db, "roster-1").unwrap();
    assert_eq!(profile.rating, scoring::initial(&ScoringConfig::v3()));
    assert_eq!(profile.stats.games_count, 0);
    assert!(rated_history(&db, &run, "roster-1", None, -1)
        .unwrap()
        .is_empty());
}

#[test]
fn display_only_backfill_updates_published_stats_for_the_affected_season() {
    let db = fixture();
    let run = candidate(&db);
    activate(&db, &run, "验证历史统计补传").unwrap();
    let id = "roster-1";
    let original: String = db
        .query_row(
            "SELECT stats_json FROM rating_snapshots WHERE run_id=?1 AND subject_id=?2",
            params![run, id],
            |r| r.get(0),
        )
        .unwrap();
    let mut improved = game(2, FIRST);
    improved.participants[0].total_heal = 10;
    improved.participants[0].capture.total_heal = FieldQuality::Verified;
    for p in &mut improved.participants[1..5] {
        p.total_heal = 10;
        p.capture.total_heal = FieldQuality::Verified;
    }
    db.execute(
        "UPDATE match_revisions SET payload_json=?1 WHERE game_id=2",
        [serde_json::to_string(&improved).unwrap()],
    )
    .unwrap();
    refresh_stats(&db, &run, &HashSet::from([id.to_owned()])).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT stats_json FROM rating_snapshots WHERE run_id=?1 AND subject_id=?2",
            params![run, id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        original
    );
    let json: String = db.query_row("SELECT stats_json FROM season_rating_snapshots WHERE run_id=?1 AND season_id=1 AND subject_id=?2",params![run,id],|r|r.get(0)).unwrap();
    let stats: PlayerStats = serde_json::from_str(&json).unwrap();
    assert_eq!(stats.avg_heal_share, 0.2);
    assert_eq!(stats.sample_counts.unwrap().heal, 1);
    assert_eq!(stats.games_count, 10);
}
