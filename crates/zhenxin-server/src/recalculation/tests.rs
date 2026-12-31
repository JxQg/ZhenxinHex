use super::*;
use crate::{publication::stage, service};
use std::path::Path;
use zhenxin_core::*;

fn game(id: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: 1_000_000 + id * 1_000_000,
        game_duration: 480,
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        map_id: 12,
        queue_id: 3270,
        participants: (1..=10)
            .map(|slot| IngestParticipant {
                participant_id: slot,
                puuid: format!("fixture-{slot}"),
                team_id: if slot <= 5 { 100 } else { 200 },
                win: slot <= 5,
                champion_id: slot,
                kills: 2,
                assists: 4,
                deaths: 2,
                gold_earned: 8500,
                total_damage_taken: 9000,
                total_damage_to_champions: 10000,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn add(db: &Connection, slot: i32) -> Result<PlayerProfile> {
    service::create(
        db,
        CreatePlayerRequest {
            display_name: format!("合成成员 {slot}"),
            puuid: format!("fixture-{slot}"),
            platform_id: "CN".into(),
            ..Default::default()
        },
        AuthRole::Member,
    )
}

fn seed(db: &Connection) -> Result<()> {
    for slot in [1, 2, 3, 6, 7, 8] {
        add(db, slot)?;
    }
    let rule = publication::rule_id(db, &ScoringConfig::v3())?;
    db.execute(
        "UPDATE rating_runs SET rule_version=?1 WHERE kind='bootstrap'",
        [rule],
    )?;
    Ok(())
}

fn upload(db: &Connection, matches: Vec<MatchIngestPayload>) -> Result<IngestResponse> {
    service::ingest(
        db,
        IngestRequest {
            matches,
            uploaded_by: None,
        },
    )
}

#[tokio::test]
async fn rejected_hard_conditions_remain_archived_even_with_disputes() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        seed(c)?;
        let mut short = game(1);
        short.game_duration = 300;
        let mut other = short.clone();
        other.participants[0].kills += 1;
        let result = upload(c, vec![short, other, game(2)])?;
        assert_eq!(result.conflicts, 1);
        assert_eq!(result.pending_review, 0);
        assert!(service::reviews(c)?.is_empty());
        assert_eq!(
            service::detail(c, "CN", 1, AuthRole::Admin)?
                .decision
                .status,
            RatingStatus::Archived
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn immediate_backfill_of_enrolling_guest_is_not_a_manual_review() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        seed(c)?;
        upload(c, vec![game(1)])?;
        let profile = add(c, 4)?;
        let mut supplement = game(2);
        supplement.participants[2].puuid = "fixture-11".into();
        let result = upload(c, vec![supplement])?;
        assert_eq!((result.valid_custom, result.pending_review), (1, 0));
        assert_eq!(
            result.auto_recalculation.unwrap().task_id,
            profile.auto_recalculation.unwrap().task_id
        );
        assert!(service::reviews(c)?.is_empty());
        assert_eq!(db::roster(c)?.players.len(), 6);
        assert!(service::detail(c, "CN", 2, AuthRole::Member)?
            .auto_recalculation
            .is_some());
        Ok(())
    })
    .await?;
    process_due(&db, now() + 12_000).await?;
    let board = db.read(db::roster).await?;
    assert_eq!((board.valid_matches, board.players.len()), (2, 7));
    Ok(())
}

#[tokio::test]
async fn stale_input_requeues_and_only_one_worker_can_claim_the_task() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        seed(c)?;
        assert!(upload(c, vec![game(5)])?.recomputed);
        let earlier = upload(c, vec![game(1)])?.auto_recalculation.unwrap();
        let due: i64 = c.query_row("SELECT due_at FROM auto_recalculations", [], |r| r.get(0))?;
        assert!(claim(c, due - 1)?.is_none());
        assert_eq!(claim(c, due)?, Some(earlier.task_id.clone()));
        assert!(claim(c, due + 60_000)?.is_none());
        let base = active(c)?;
        let selection = Selection::load(c, &base.id, &earlier.task_id)?;
        let input = publication::automatic_snapshot(c, &selection)?;
        let output = input.compute();
        let appended = upload(c, vec![game(6)])?.auto_recalculation.unwrap();
        assert_eq!(appended.task_id, earlier.task_id);
        assert_eq!(appended.status, "running");
        publish(
            c,
            &earlier.task_id,
            &base,
            &selection,
            Some((input, output)),
        )?;
        let state = status(c)?;
        assert_eq!(state.run_id, base.id);
        assert_eq!(state.auto_recalculation.status, "queued");
        assert_eq!(state.auto_recalculation.failures, 0);
        assert_eq!(state.auto_recalculation.pending_count, 2);
        Ok(())
    })
    .await?;
    let (first, second) = tokio::join!(process_due(&db, now() + 10), process_due(&db, now() + 10));
    assert_ne!(first?, second?);
    assert_eq!(db.read(db::roster).await?.valid_matches, 3);
    Ok(())
}

#[tokio::test]
async fn debounce_has_a_deadline_and_manual_overwrite_revokes_authority() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        seed(c)?;
        upload(c, vec![game(5)])?;
        let profile = add(c, 4)?;
        let task = profile.auto_recalculation.unwrap();
        let start = now() - 9500;
        c.execute(
            "UPDATE auto_recalculations SET created_at=?1,due_at=?1+10000",
            [start],
        )?;
        let late = upload(c, vec![game(1)])?.auto_recalculation.unwrap();
        assert_eq!(late.task_id, task.task_id);
        let due: i64 = c.query_row("SELECT due_at FROM auto_recalculations", [], |r| r.get(0))?;
        assert_eq!(due, start + 10_000);
        service::update(
            c,
            &profile.id,
            UpdatePlayerRequest {
                note: Some("人工编辑".into()),
                ..Default::default()
            },
        )?;
        assert_eq!(status(c)?.auto_recalculation.pending_count, 1);
        Ok(())
    })
    .await?;
    assert!(process_due(&db, now() + 12_000).await?);
    let board = db.read(db::roster).await?;
    assert_eq!(board.valid_matches, 2);
    assert_eq!(board.players.len(), 6);
    assert_eq!(board.pending_puuids, ["fixture-4"]);
    Ok(())
}

#[tokio::test]
async fn conflicting_partial_reports_and_later_disputes_cannot_be_auto_promoted() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        seed(c)?;
        let mut original = game(1);
        original.participants[2].puuid = "fixture-11".into();
        assert_eq!(upload(c, vec![original.clone()])?.pending_review, 1);
        let mut a = original.clone();
        a.participants[0].capture.time_ccing_others = Some(5);
        let mut b = a.clone();
        b.participants[0].capture.time_ccing_others = Some(25);
        assert_eq!(upload(c, vec![a, b])?.conflicts, 1);
        add(c, 4)?;
        let d = service::detail(c, "CN", 1, AuthRole::Admin)?;
        assert_eq!(d.match_data, original);
        assert_eq!(service::reviews(c)?.len(), 1);
        Ok(())
    })
    .await?;
    process_due(&db, now() + 12_000).await?;
    db.run(|c| {
        assert_eq!(db::roster(c)?.valid_matches, 0);
        let decision = MatchOverrideRequest {
            manual_override: Some(true),
            reason: "核对原报".into(),
        };
        let d = service::automatic_override(c, "CN", 1, decision)?;
        let mut competing = d.match_data;
        competing.game_duration += 1;
        assert_eq!(upload(c, vec![competing])?.conflicts, 1);
        Ok(())
    })
    .await?;
    process_due(&db, now() + 12_000).await?;
    db.run(|c| {
        let open: i64 = c.query_row(
            "SELECT count(*) FROM ingest_conflicts WHERE resolved_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(open, 1);
        assert_eq!(db::roster(c)?.valid_matches, 0);
        assert_eq!(service::reviews(c)?.len(), 1);
        service::automatic_override(
            c,
            "CN",
            1,
            MatchOverrideRequest {
                manual_override: Some(true),
                reason: "再次核对原报".into(),
            },
        )?;
        Ok(())
    })
    .await?;
    process_due(&db, now() + 12_000).await?;
    assert_eq!(db.read(db::roster).await?.valid_matches, 1);
    assert!(db.read(service::reviews).await?.is_empty());
    db.run(|c| {
        let mut rejected = game(1);
        rejected.participants[2].puuid = "fixture-11".into();
        rejected.participants[0].capture.time_ccing_others = Some(25);
        let result = upload(c, vec![rejected])?;
        assert_eq!(result.skipped_existing, 1);
        assert!(!busy(c)?);
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn upgrade_from_005_and_restore_backup_recover_interrupted_claim_once() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upgrade.sqlite3");
    let backup = dir.path().join("backup.sqlite3");
    let parent = {
        let c = Connection::open(&path)?;
        for sql in [
            include_str!("../../migrations/001_init.sql"),
            include_str!("../../migrations/002_rating_v2.sql"),
            include_str!("../../migrations/003_client_accounts.sql"),
            include_str!("../../migrations/004_timeline_backfill.sql"),
            include_str!("../../migrations/005_seasons.sql"),
        ] {
            c.execute_batch(sql)?;
        }
        publication::bootstrap(&c)?;
        seed(&c)?;
        // v0.7.0：旧待审局已具备 3+3，但历史发布仍由人工触发。
        let mut incomplete = game(1);
        incomplete.participants[2].puuid = "fixture-12".into();
        // 构造旧版表记录，不调用依赖 006 队列的新上传接口。
        let payload = serde_json::to_string(&incomplete)?;
        c.execute("INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,game_type,queue_id,map_id,raw_detail_json,created_at)
                   VALUES('CN',1,?1,480,'KIWI','CUSTOM_GAME',3270,12,?2,1)",params![incomplete.game_creation_ms,payload])?;
        for p in &incomplete.participants {
            c.execute("INSERT INTO match_participants VALUES('CN',1,?1,?2,NULL,?3,?1,?4,2,2,4,8500,10000)",
                params![p.participant_id,p.puuid,p.team_id,p.win])?;
        }
        c.execute("INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active) VALUES('CN',1,?1,1,1)",[payload])?;
        let input = publication::snapshot(&c, db::scoring(&c)?, false, None)?;
        let output = input.compute();
        assert_eq!(output.games[0].decision.status, RatingStatus::Review);
        publication::save_game(
            &c,
            &active(&c)?.id,
            c.last_insert_rowid(),
            &input.games[0],
            &output.games[0],
            false,
        )?;
        c.execute(
            "INSERT INTO roster_people VALUES('member12','旧待审成员','',1,1)",
            [],
        )?;
        c.execute(
            "INSERT INTO roster_accounts VALUES('fixture-12','member12','CN','','',1,1)",
            [],
        )?;
        stage(
            &c,
            Change::Profile("member12".into()),
            "member",
            "登记玩家或绑定账号",
        )?;
        stage(
            &c,
            Change::Rules(ScoringConfig::default()),
            "admin",
            "人工规则草稿",
        )?;
        c.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])?;
        active(&c)?.id
    };
    let mut results = Vec::new();
    for copy in [&path, &backup] {
        let db = Database::open(copy)?;
        let before = db.read(status).await?;
        assert_eq!(before.run_id, parent);
        assert_eq!(before.auto_recalculation.pending_count, 2);
        let task = db.run(|c| claim(c, now() + 12_000)).await?.unwrap();
        drop(db);
        let recovered = Database::open(copy)?;
        assert_eq!(
            recovered.read(status).await?.auto_recalculation.task_id,
            task
        );
        assert!(process_due(&recovered, now() + 10).await?);
        drop(recovered);
        let reopened = Database::open(copy)?;
        assert!(!process_due(&reopened, now() + 120_000).await?);
        results.push(
            reopened
                .read(|c| {
                    assert!(matches!(
                        publication::pending(c)?.as_slice(),
                        [Change::Rules(_)]
                    ));
                    let board = db::roster(c)?;
                    assert_eq!(board.config, ScoringConfig::v3());
                    assert_eq!((board.players.len(), board.valid_matches), (7, 1));
                    let audit: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
                    assert_eq!(audit, "ok");
                    assert!(!c.prepare("PRAGMA foreign_key_check")?.exists([])?);
                    Ok(service::detail(c, "CN", 1, AuthRole::Admin)?.deltas)
                })
                .await?,
        );
    }
    assert_eq!(results[0], results[1]);
    Ok(())
}
