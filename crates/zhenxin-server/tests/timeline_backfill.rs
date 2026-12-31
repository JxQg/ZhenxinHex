use rusqlite::{params, Connection};
use std::{path::Path, time::Duration};
use zhenxin_core::{
    AuthRole, BuildingKill, BuildingKind, ChampionKill, CreatePlayerRequest, FieldQuality,
    IngestParticipant, IngestRequest, IngestResponse, KnownIdsRequest, MatchIngestPayload,
    MatchTimeline, ScoringConfig, COLLECTOR_VERSION, MAX_TIMELINE_BUILDINGS, MAX_TIMELINE_KILLS,
};
use zhenxin_server::{
    capture::{merge, verified_timeline, MergeResult},
    db::{active, now, scoring, Database},
    error::{ApiError, Result},
    publication, rating_jobs, recalculation, service,
};

fn report(game_id: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        collector_version: 2,
        platform_id: "CN".into(),
        game_id,
        game_creation_ms: 1_700_000_000_000 + game_id * 500_000,
        game_duration: 420,
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        queue_id: 3270,
        map_id: 12,
        participants: (1..=10)
            .map(|slot| IngestParticipant {
                participant_id: slot * 10,
                team_id: if slot <= 5 { 100 } else { 200 },
                puuid: format!("synthetic-{slot}"),
                champion_id: slot,
                win: slot <= 5,
                kills: i32::from(slot == 1),
                deaths: i32::from((6..=8).contains(&slot)),
                assists: i32::from(matches!(slot, 2 | 3)),
                gold_earned: 5_000,
                total_damage_to_champions: 1_000,
                total_damage_taken: 1_000,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn with_timeline(game_id: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        collector_version: COLLECTOR_VERSION,
        game_ended_in_surrender: Some(false),
        timeline: Some(MatchTimeline {
            end_ms: 423_000,
            kills: vec![
                ChampionKill {
                    timestamp_ms: 100,
                    killer_id: 0,
                    victim_id: 70,
                    assists: vec![10],
                },
                ChampionKill {
                    timestamp_ms: 100,
                    killer_id: 10,
                    victim_id: 60,
                    assists: vec![30, 20],
                },
                ChampionKill {
                    timestamp_ms: 423_000,
                    killer_id: 0,
                    victim_id: 80,
                    assists: vec![],
                },
            ],
            buildings: vec![
                BuildingKill {
                    timestamp_ms: 120,
                    team_id: 100,
                    kind: BuildingKind::Inhibitor,
                    killer_id: 0,
                    assists: vec![80, 70],
                },
                BuildingKill {
                    timestamp_ms: 120,
                    team_id: 200,
                    kind: BuildingKind::Tower,
                    killer_id: 10,
                    assists: vec![30, 20],
                },
            ],
        }),
        ..report(game_id)
    }
}

#[test]
fn verifies_original_slots_order_bounds_and_kda() {
    let mut good = with_timeline(1);
    good.participants.reverse();
    assert_eq!(verified_timeline(&good), good.timeline.as_ref());
    type Mutation = (
        &'static str,
        fn(&mut MatchIngestPayload, &mut MatchTimeline),
    );
    let cases: &[Mutation] = &[
        ("late end", |_, t| t.end_ms += 1),
        ("extreme end", |_, t| t.end_ms = i64::MIN),
        ("negative time", |_, t| t.kills[0].timestamp_ms = -1),
        ("event after end", |_, t| t.kills[2].timestamp_ms += 1),
        ("death order", |_, t| t.kills.reverse()),
        ("building order", |_, t| t.buildings[0].timestamp_ms += 1),
        ("unknown victim", |_, t| t.kills[0].victim_id = 999),
        ("unknown killer", |_, t| t.kills[1].killer_id = 999),
        ("team kill", |_, t| t.kills[1].killer_id = 70),
        ("duplicate death", |_, t| t.kills[0].victim_id = 60),
        ("killer assists", |_, t| t.kills[1].assists[0] = 10),
        ("duplicate assist", |_, t| t.kills[1].assists[0] = 20),
        ("enemy assist", |_, t| t.kills[1].assists[0] = 70),
        ("unknown assist", |_, t| t.kills[1].assists[0] = 999),
        ("building team", |_, t| t.buildings[1].team_id = 300),
        ("own building", |_, t| t.buildings[1].team_id = 100),
        ("unknown building killer", |_, t| {
            t.buildings[1].killer_id = 999
        }),
        ("minion building enemy assist", |_, t| {
            t.buildings[0].assists[0] = 10
        }),
        ("duplicate building assist", |_, t| {
            t.buildings[0].assists[0] = 70
        }),
        ("extra deaths", |_, t| {
            t.kills
                .resize(MAX_TIMELINE_KILLS + 1, ChampionKill::default())
        }),
        ("extra buildings", |_, t| {
            t.buildings
                .resize(MAX_TIMELINE_BUILDINGS + 1, BuildingKill::default())
        }),
        ("duplicate slot", |g, _| {
            g.participants[0].participant_id = g.participants[1].participant_id
        }),
        ("unknown team", |g, _| g.participants[0].team_id = 300),
        ("partial teams", |g, _| {
            g.participants.pop();
        }),
        ("missing KDA", |g, _| {
            g.participants[0].capture.assists = FieldQuality::Missing
        }),
        ("wrong kill count", |g, _| g.participants[0].kills += 1),
        ("wrong death count", |g, _| g.participants[0].deaths += 1),
        ("wrong assist count", |g, _| g.participants[0].assists += 1),
        ("environment assists not counted", |g, _| {
            g.participants[9].assists = 1
        }),
    ];
    for (label, mutate) in cases {
        let mut g = good.clone();
        let mut timeline = g.timeline.take().unwrap();
        mutate(&mut g, &mut timeline);
        g.timeline = Some(timeline);
        assert!(verified_timeline(&g).is_none(), "{label}");
    }
}

#[test]
fn verified_zero_events_and_duration_tolerance_are_not_missing_evidence() {
    let mut game = report(1);
    for p in &mut game.participants {
        p.kills = 0;
        p.deaths = 0;
        p.assists = 0;
    }
    game.timeline = Some(MatchTimeline {
        end_ms: 417_000,
        ..Default::default()
    });
    assert!(verified_timeline(&game).is_some());
    game.timeline.as_mut().unwrap().end_ms -= 1;
    assert!(verified_timeline(&game).is_none());
}

async fn ingest(db: &Database, matches: Vec<MatchIngestPayload>) -> Result<IngestResponse> {
    db.run(move |c| {
        service::ingest(
            c,
            IngestRequest {
                matches,
                ..Default::default()
            },
        )
    })
    .await
}

async fn finish_recalculation(db: &Database) {
    recalculation::process_due(db, now() + 12_000)
        .await
        .unwrap();
}

fn queued_backfill(response: &IngestResponse) -> &str {
    assert_eq!(
        (
            response.updated_existing,
            response.pending_review,
            response.recomputed
        ),
        (1, 0, false)
    );
    let task = response
        .auto_recalculation
        .as_ref()
        .expect("评分补传未排队");
    assert_eq!(task.status, "queued");
    assert!(task.pending_count > 0);
    assert!(!task.task_id.is_empty());
    &task.task_id
}

async fn known(db: &Database, collector_version: u32, game_ids: &[i64]) -> Vec<i64> {
    let req = KnownIdsRequest {
        collector_version,
        game_ids: game_ids.to_vec(),
        platform_id: "cn".into(),
    };
    db.read(move |c| Ok(service::known(c, req)?.known_game_ids))
        .await
        .unwrap()
}

async fn attempts(db: &Database, game_id: i64) -> (i64, i64) {
    db.read(move |c| {
        Ok(c.query_row("SELECT coalesce((SELECT attempts FROM backfill_attempts WHERE platform_id='CN' AND game_id=?1),0),
                           coalesce((SELECT attempts FROM timeline_backfill_attempts WHERE platform_id='CN' AND game_id=?1),0)",
                          [game_id], |r| Ok((r.get(0)?,r.get(1)?)))?)
    }).await.unwrap()
}

async fn stored(db: &Database, game_id: i64) -> MatchIngestPayload {
    db.read(move |c| Ok(service::detail(c, "CN", game_id, AuthRole::Admin)?.match_data))
        .await
        .unwrap()
}

async fn preview(db: &Database, config: Option<ScoringConfig>) -> Result<String> {
    let run = rating_jobs::queue(db.clone(), "核对补采证据".into(), config, None, Some(3)).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let id = run.id.clone();
            let status = db.read(move |c| rating_jobs::get(c, &id)).await?;
            match status.status.as_str() {
                "ready" => return Ok(run.id),
                "queued" | "running" => tokio::time::sleep(Duration::from_millis(10)).await,
                _ => panic!("{status:?}"),
            }
        }
    })
    .await
    .expect("候选试算超时")
}

#[tokio::test]
async fn normalizes_valid_evidence_and_discards_invalid_evidence_without_losing_reports(
) -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    let valid = with_timeline(1);
    let mut invalid = with_timeline(2);
    invalid.timeline.as_mut().unwrap().kills.reverse();
    assert_eq!(
        ingest(&db, vec![valid.clone(), invalid.clone()])
            .await?
            .inserted,
        2
    );

    let stored_valid = stored(&db, 1).await;
    let timeline = stored_valid.timeline.as_ref().unwrap();
    assert_eq!(timeline.kills[0].victim_id, 60);
    assert_eq!(timeline.kills[0].assists, [20, 30]);
    assert_eq!(timeline.buildings[0].assists, [70, 80]);
    assert_eq!(merge(&stored_valid, &valid), MergeResult::Unchanged);
    let mut reordered = valid;
    reordered.timeline.as_mut().unwrap().buildings.reverse();
    reordered.participants.reverse();
    assert_eq!(ingest(&db, vec![reordered]).await?.skipped_existing, 1);

    invalid.timeline = None;
    assert_eq!(stored(&db, 2).await, invalid);
    let old = report(1);
    assert_eq!(ingest(&db, vec![old]).await?.skipped_existing, 1);
    let mut invalid_update = with_timeline(1);
    invalid_update.timeline.as_mut().unwrap().end_ms += 1;
    assert_eq!(ingest(&db, vec![invalid_update]).await?.skipped_existing, 1);
    assert_eq!(stored(&db, 1).await, stored_valid);
    Ok(())
}

#[tokio::test]
async fn backfill_budgets_are_independent_and_only_uploads_consume_timeline_attempts() -> Result<()>
{
    let db = Database::open(Path::new(":memory:"))?;
    let old = report(1);
    let mut noncustom = report(2);
    noncustom.game_type = "MATCHED_GAME".into();
    let mut incomplete = report(3);
    incomplete.participants.pop();
    let mut early = report(4);
    early.participants[0].early_surrender = true;
    ingest(&db, vec![old.clone(), noncustom, incomplete, early]).await?;
    // 升到采集器 3 不会重新请求采集器 2 已尝试的强化槽。
    assert_eq!(known(&db, 0, &[1, 1, 2, 3, 4, 99]).await, [1, 2, 3, 4]);
    // V2 已经耗尽明细预算，不影响 V3 时间线预算。
    db.run(|c| {
        c.execute("INSERT INTO backfill_attempts VALUES('CN',1,3)", [])?;
        Ok(())
    })
    .await?;
    for _ in 0..2 {
        assert_eq!(
            known(&db, COLLECTOR_VERSION, &[1, 2, 3, 4, 99]).await,
            [2, 3, 4]
        );
        assert_eq!(ingest(&db, vec![old.clone()]).await?.skipped_existing, 1);
        assert_eq!(attempts(&db, 1).await, (3, 0));
    }
    let mut unavailable = old;
    unavailable.collector_version = COLLECTOR_VERSION;
    for n in 1..=4 {
        ingest(&db, vec![unavailable.clone(); 4]).await?;
        assert_eq!(attempts(&db, 1).await, (3, n.min(3)));
        assert_eq!(
            known(&db, COLLECTOR_VERSION, &[1]).await,
            if n < 3 { vec![] } else { vec![1] }
        );
    }
    assert!(stored(&db, 1).await.timeline.is_none());
    // 自动补采停了，仍可接受用户主动补传有效证据。
    queued_backfill(&ingest(&db, vec![with_timeline(1)]).await?);
    assert_eq!(attempts(&db, 1).await, (3, 3));
    finish_recalculation(&db).await;
    assert!(verified_timeline(&stored(&db, 1).await).is_some());
    Ok(())
}

#[tokio::test]
async fn queues_scoring_evidence_without_overwriting_active_input() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    db.run(|c| {
        for slot in [1, 2, 3, 6, 7, 8] {
            service::create(
                c,
                CreatePlayerRequest {
                    display_name: format!("合成玩家 {slot}"),
                    puuid: format!("synthetic-{slot}"),
                    platform_id: "CN".into(),
                    ..Default::default()
                },
                AuthRole::Admin,
            )?;
        }
        Ok(())
    })
    .await?;
    let v3 = preview(&db, Some(ScoringConfig::v3())).await?;
    db.run(move |c| rating_jobs::publish(c, &v3, "启用 V3 合成测试", Some(3)))
        .await?;
    assert_eq!(ingest(&db, vec![report(1)]).await?.valid_custom, 1);
    let current = db.read(active).await?;
    let id = preview(&db, None).await?;
    let repaired = with_timeline(1);
    let first = ingest(&db, vec![repaired.clone()]).await?;
    let task_id = queued_backfill(&first);
    assert_eq!(attempts(&db, 1).await, (0, 1));
    assert_eq!(known(&db, COLLECTOR_VERSION, &[1]).await, [1]);
    assert_eq!(stored(&db, 1).await, report(1));
    assert_eq!(db.read(active).await?.id, current.id);

    assert_eq!(
        ingest(&db, vec![repaired.clone(), report(1)])
            .await?
            .skipped_existing,
        2
    );
    assert_eq!(attempts(&db, 1).await, (0, 1));
    // 同一任务合并后续证据。替代控制字段不能开通计分。
    let mut supplemented = report(1);
    supplemented.participants[0].capture.time_ccing_others = Some(0);
    supplemented.participants[0]
        .capture
        .total_time_crowd_control_dealt = Some(42);
    assert_eq!(
        queued_backfill(&ingest(&db, vec![supplemented]).await?),
        task_id
    );
    assert!(matches!(
        preview(&db, None).await,
        Err(ApiError::Conflict | ApiError::ConflictMsg(_))
    ));
    assert!(matches!(
        db.run(move |c| rating_jobs::publish(c, &id, "过期候选", Some(3)))
            .await,
        Err(ApiError::Conflict | ApiError::ConflictMsg(_))
    ));
    assert_eq!(stored(&db, 1).await, report(1));

    // 已有自动重算积压时，后续顺序新局应等待同一批次。
    let next = ingest(&db, vec![report(2)]).await?;
    assert_eq!(
        (next.valid_custom, next.pending_review, next.recomputed),
        (1, 0, false)
    );
    assert_eq!(next.auto_recalculation.unwrap().task_id, task_id);
    assert_eq!(db.read(active).await?.id, current.id);
    assert_eq!(stored(&db, 1).await, report(1));
    let decision = db
        .read(|c| Ok(service::detail(c, "CN", 1, AuthRole::Admin)?.decision))
        .await?;
    assert!(decision
        .reason_codes
        .iter()
        .any(|r| r == "TIMELINE_UNAVAILABLE"));

    finish_recalculation(&db).await;
    assert_ne!(db.read(active).await?.id, current.id);
    assert!(
        db.read(|c| Ok(service::detail(c, "CN", 2, AuthRole::Admin)?.is_valid_custom))
            .await?
    );
    let approved = stored(&db, 1).await;
    assert!(verified_timeline(&approved).is_some());
    assert_eq!(approved.game_ended_in_surrender, Some(false));
    assert_eq!(approved.participants[0].capture.time_ccing_others, Some(0));
    assert_eq!(
        approved.participants[0]
            .capture
            .total_time_crowd_control_dealt,
        Some(42)
    );
    assert_eq!(
        ingest(&db, vec![report(1), repaired])
            .await?
            .skipped_existing,
        2
    );
    assert_eq!(stored(&db, 1).await, approved);
    assert_eq!(known(&db, COLLECTOR_VERSION, &[1]).await, [1]);
    let decision = db
        .read(|c| Ok(service::detail(c, "CN", 1, AuthRole::Admin)?.decision))
        .await?;
    assert!(!decision
        .reason_codes
        .iter()
        .any(|r| r == "TIMELINE_UNAVAILABLE"));
    assert!(decision
        .reason_codes
        .iter()
        .any(|r| r == "CONTROL_UNAVAILABLE"));
    Ok(())
}

#[tokio::test]
async fn conflicting_evidence_is_idempotent_and_blocks_further_backfill() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    let mut original = with_timeline(1);
    original.game_ended_in_surrender = None;
    ingest(&db, vec![original, report(2), report(3)]).await?;
    let mut different = with_timeline(1);
    different.timeline.as_mut().unwrap().buildings[1].kind = BuildingKind::Inhibitor;
    assert!(verified_timeline(&different).is_some());
    assert_eq!(ingest(&db, vec![different.clone()]).await?.conflicts, 1);
    assert_eq!(ingest(&db, vec![different]).await?.skipped_existing, 1);
    assert_eq!(stored(&db, 1).await.game_ended_in_surrender, None);

    let mut contradictory_kda = report(2);
    contradictory_kda.participants[0].kills += 1;
    assert_eq!(ingest(&db, vec![contradictory_kda]).await?.conflicts, 1);
    assert_eq!(known(&db, COLLECTOR_VERSION, &[1, 2, 3]).await, [1, 2]);
    let mut unavailable = report(2);
    unavailable.collector_version = COLLECTOR_VERSION;
    ingest(&db, vec![unavailable]).await?;
    assert_eq!(attempts(&db, 2).await, (0, 0));

    let mut surrender = report(3);
    surrender.game_ended_in_surrender = Some(true);
    queued_backfill(&ingest(&db, vec![surrender.clone()]).await?);
    assert_eq!(known(&db, COLLECTOR_VERSION, &[3]).await, [3]);
    surrender.game_ended_in_surrender = Some(false);
    assert_eq!(ingest(&db, vec![surrender]).await?.conflicts, 1);
    assert!(!stored(&db, 3)
        .await
        .participants
        .iter()
        .any(|p| p.early_surrender));
    assert_eq!(stored(&db, 3).await.game_ended_in_surrender, None);
    Ok(())
}

#[tokio::test]
async fn failed_ingest_rolls_back_attempt_and_revision_together() -> Result<()> {
    let db = Database::open(Path::new(":memory:"))?;
    ingest(&db, vec![report(1)]).await?;
    db.run(|c| {
        c.execute_batch(
            "CREATE TRIGGER test_fail_revision BEFORE INSERT ON match_revisions
                         WHEN NEW.game_id=1 BEGIN SELECT RAISE(ABORT,'blocked'); END;",
        )?;
        Ok(())
    })
    .await?;
    assert!(matches!(
        ingest(&db, vec![with_timeline(1)]).await,
        Err(ApiError::Sql(_))
    ));
    assert_eq!(attempts(&db, 1).await, (0, 0));
    assert_eq!(known(&db, COLLECTOR_VERSION, &[1]).await, Vec::<i64>::new());
    assert_eq!(stored(&db, 1).await, report(1));
    assert!(db.read(publication::pending).await?.is_empty());
    db.run(|c| {
        c.execute_batch("DROP TRIGGER test_fail_revision;")?;
        Ok(())
    })
    .await?;
    queued_backfill(&ingest(&db, vec![with_timeline(1)]).await?);
    assert_eq!(attempts(&db, 1).await, (0, 1));
    finish_recalculation(&db).await;
    assert!(verified_timeline(&stored(&db, 1).await).is_some());
    Ok(())
}

#[tokio::test]
async fn migration_is_repeatable_and_preserves_approved_inputs_and_v2_budget() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.sqlite3");
    let db = Database::open(&path)?;
    ingest(&db, vec![report(1)]).await?;
    let current = db.read(active).await?;
    let rules = db.read(scoring).await?;
    drop(db);

    let before = Connection::open(&path)?;
    before.execute_batch(
        "DROP TABLE timeline_backfill_attempts; INSERT INTO backfill_attempts VALUES('CN',1,3);",
    )?;
    let raw: String = before.query_row("SELECT raw_detail_json FROM matches", [], |r| r.get(0))?;
    drop(before);

    let db = Database::open(&path)?;
    assert_eq!(attempts(&db, 1).await, (3, 0));
    let mut unavailable = report(1);
    unavailable.collector_version = COLLECTOR_VERSION;
    ingest(&db, vec![unavailable]).await?;
    drop(db);
    let reopened = Database::open(&path)?;
    assert_eq!(attempts(&reopened, 1).await, (3, 1));
    assert_eq!(reopened.read(scoring).await?, rules);
    assert_eq!(reopened.read(active).await?.id, current.id);
    reopened.read(move |c| {
        assert_eq!(c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?, "ok");
        let revision: String = c.query_row("SELECT payload_json FROM match_revisions WHERE active=1 AND game_id=1 ORDER BY id LIMIT 1", [], |r| r.get(0))?;
        assert_eq!(serde_json::from_str::<MatchIngestPayload>(&revision)?.timeline, None);
        assert!(c.query_row("SELECT EXISTS(SELECT 1 FROM match_revisions WHERE game_id=1 AND payload_json=?1)", params![raw], |r| r.get::<_, bool>(0))?);
        Ok(())
    }).await?;
    Ok(())
}

#[tokio::test]
async fn failed_backlog_migration_preserves_old_revisions_and_can_be_retried() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old-backlog.sqlite3");
    let db = Database::open(&path)?;
    ingest(&db, vec![report(1), report(2)]).await?;
    let before = db.read(active).await?;
    db.run(|c| {
        c.execute(
            "DELETE FROM auto_recalculation_migrations WHERE version=6",
            [],
        )?;
        for id in 1..=2 {
            // 构造 v0.7.0 待管理员发布的评分补传，不调用新版上传来伪造旧队列。
            let MergeResult::ScoringChange(revision) = merge(&report(id), &with_timeline(id))
            else {
                panic!("旧积压夹具必须是可合并的评分证据");
            };
            let revision_id = c.query_row(
                "INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at)
                 VALUES('CN',?1,?2,?3) RETURNING id",
                params![id, serde_json::to_string(&revision)?, now()],
                |r| r.get(0),
            )?;
            publication::stage(
                c,
                publication::Change::Revision(("CN".into(), id), revision_id),
                "system",
                "补传影响历史评分或参赛身份的证据",
            )?;
        }
        c.execute_batch(
            "CREATE TRIGGER test_fail_backlog_migration BEFORE INSERT ON auto_recalculation_items
             WHEN EXISTS(SELECT 1 FROM auto_recalculation_items)
             BEGIN SELECT RAISE(ABORT,'synthetic backlog migration fault'); END;",
        )?;
        Ok(())
    })
    .await?;
    drop(db);

    assert!(matches!(Database::open(&path), Err(ApiError::Sql(err))
        if err.to_string().contains("synthetic backlog migration fault")));
    let storage = Connection::open(&path)?;
    let counts: (i64, i64, i64, i64) = storage.query_row(
        "SELECT (SELECT count(*) FROM auto_recalculation_migrations),
                (SELECT count(*) FROM auto_recalculations),
                (SELECT count(*) FROM auto_recalculation_items),
                (SELECT count(*) FROM rating_change_sets WHERE published_run IS NULL)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(counts, (0, 0, 0, 2));
    assert_eq!(active(&storage)?.id, before.id);
    storage.execute_batch("DROP TRIGGER test_fail_backlog_migration")?;
    drop(storage);

    let db = Database::open(&path)?;
    let migrated = db.read(recalculation::status).await?;
    assert_eq!(migrated.run_id, before.id);
    assert_eq!(migrated.auto_recalculation.status, "queued");
    assert_eq!(migrated.auto_recalculation.pending_count, 2);
    assert_eq!(stored(&db, 1).await, report(1));
    drop(db);
    let reopened = Database::open(&path)?;
    assert_eq!(reopened.read(recalculation::status).await?, migrated);
    finish_recalculation(&reopened).await;
    assert_eq!(
        reopened
            .read(recalculation::status)
            .await?
            .auto_recalculation
            .status,
        "idle"
    );
    for id in 1..=2 {
        assert!(verified_timeline(&stored(&reopened, id).await).is_some());
    }
    Ok(())
}

#[test]
fn failed_startup_leaves_no_partial_timeline_migration() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("migration.sqlite3");
    let conn = Connection::open(&path)?;
    conn.execute_batch(include_str!("../migrations/001_init.sql"))?;
    conn.execute_batch(
        "INSERT INTO players VALUES('synthetic','保留', '',1,1);
                        INSERT INTO server_settings VALUES('scoring','bad-json');",
    )?;
    assert!(Database::open(&path).is_err());
    assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('timeline_backfill_attempts','backfill_attempts','rating_publications',
        'rating_run_seasons','match_season_assignments','season_rating_snapshots','seasons')", [], |r| r.get::<_, i64>(0))?, 0);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM players", [], |r| r.get::<_, i64>(0))?,
        1
    );
    conn.execute(
        "UPDATE server_settings SET value_json='{}' WHERE key='scoring'",
        [],
    )?;
    Database::open(&path)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM timeline_backfill_attempts", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
