use super::*;
use zhenxin_core::{
    CaptureInfo, FieldQuality, IngestParticipant, MatchDecision, PlayerAccount, PlayerProfile,
    ScoringConfig,
};

fn fixture() -> (Connection, String) {
    let db = Connection::open_in_memory().unwrap();
    for schema in [
        include_str!("../../../migrations/001_init.sql"),
        include_str!("../../../migrations/002_rating_v2.sql"),
        include_str!("../../../migrations/005_seasons.sql"),
        include_str!("../../../migrations/006_auto_recalculation.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    publication::bootstrap(&db).unwrap();
    let run = db::active(&db).unwrap().id;
    for slot in [1, 2, 3, 6, 7, 8] {
        let member = PlayerProfile {
            id: format!("member-{slot}"),
            display_name: format!("合成成员 {slot}"),
            accounts: vec![PlayerAccount {
                puuid: format!("test-account-{slot}"),
                platform_id: "CN".into(),
                is_primary: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        db.execute(
            "INSERT INTO roster_people VALUES(?1,?2,'',0,0)",
            params![member.id, member.display_name],
        )
        .unwrap();
        db.execute(
            "INSERT INTO roster_accounts VALUES(?1,?2,'CN','','',1,0)",
            params![member.accounts[0].puuid, member.id],
        )
        .unwrap();
        publication::refresh_profile(&db, &member.id, Some(&member)).unwrap();
    }
    (db, run)
}

fn game(id: i64) -> MatchIngestPayload {
    MatchIngestPayload {
        platform_id: "CN".into(),
        game_id: id,
        game_creation_ms: 1_000_000 + id * 1_000,
        game_duration: 480,
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        map_id: 12,
        queue_id: 3270,
        participants: (1..=10)
            .map(|slot| IngestParticipant {
                participant_id: slot,
                puuid: format!("test-account-{slot}"),
                team_id: if slot <= 5 { 100 } else { 200 },
                champion_id: slot,
                win: slot <= 5,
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

fn revision(db: &Connection, report: &MatchIngestPayload, active: bool) -> i64 {
    db.query_row(
        "INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active)
         VALUES(?1,?2,?3,1,?4) RETURNING id",
        params![
            report.platform_id,
            report.game_id,
            serde_json::to_string(report).unwrap(),
            active
        ],
        |r| r.get(0),
    )
    .unwrap()
}

fn store(
    db: &Connection,
    run: &str,
    report: &MatchIngestPayload,
    status: RatingStatus,
    manual: Option<bool>,
) -> i64 {
    db.execute(
        "INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,game_type,
           queue_id,map_id,raw_detail_json,created_at,manual_override,is_valid_custom)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,1,?10,?11)",
        params![report.platform_id,report.game_id,report.game_creation_ms,report.game_duration,
            report.game_mode,report.game_type,report.queue_id,report.map_id,serde_json::to_string(report).unwrap(),
            manual,status == RatingStatus::Rated],
    ).unwrap();
    for p in &report.participants {
        db.execute(
            "INSERT INTO match_participants VALUES(?1,?2,?3,?4,NULL,?5,?6,?7,0,0,0,0,0)",
            params![
                report.platform_id,
                report.game_id,
                p.participant_id,
                p.puuid,
                p.team_id,
                p.champion_id,
                p.win
            ],
        )
        .unwrap();
    }
    let id = revision(db, report, true);
    let decision = MatchDecision {
        status,
        ..Default::default()
    };
    db.execute(
        "INSERT INTO match_decisions VALUES(?1,?2,?3,?4,?5,?6,0,'{}',?7)",
        params![
            run,
            report.platform_id,
            report.game_id,
            id,
            serde_json::to_string(&decision).unwrap(),
            manual,
            status == RatingStatus::Rated
        ],
    )
    .unwrap();
    id
}

fn stage(db: &Connection, change: Change, role: &str) {
    publication::stage(db, change, role, "合成测试：自由说明不作为授权依据").unwrap();
}

fn cn(id: i64) -> GameKey {
    ("CN".into(), id)
}

fn pending_revision(db: &Connection, report: &MatchIngestPayload) -> i64 {
    let id = revision(db, report, false);
    stage(
        db,
        Change::Revision((report.platform_id.clone(), report.game_id), id),
        "system",
    );
    id
}

fn mark_conflict(db: &Connection, id: i64, resolved: bool) {
    db.execute("INSERT INTO ingest_conflicts(platform_id,game_id,reason,payload_json,created_at,resolved_at)
         VALUES('CN',?1,'合成冲突','{}',1,?2)", params![id,resolved.then_some(2)]).unwrap();
}

fn queued(db: &Connection) -> Vec<String> {
    db::rows(
        db,
        "SELECT change_key FROM automatic_changes WHERE source='upgrade' ORDER BY change_key",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn simulate(db: &Connection) -> crate::scoring::ReplayOutput {
    let task: String = db
        .query_row(
            "SELECT task_id FROM auto_recalculations WHERE finished_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let run = db::active(db).unwrap().id;
    let selection = super::super::Selection::load(db, &run, &task).unwrap();
    publication::automatic_snapshot(db, &selection)
        .unwrap()
        .compute()
}

#[test]
fn adopts_only_clear_history_and_keeps_manual_or_conflicting_games() {
    let (db, run) = fixture();
    for id in 1..=9 {
        let mut report = game(id);
        if id == 8 {
            report.participants[0].puuid.clear();
        }
        let manual = (id == 9).then_some(false);
        store(&db, &run, &report, RatingStatus::Review, manual);
        stage(&db, Change::History(cn(id)), "system");
    }
    mark_conflict(&db, 2, false);
    mark_conflict(&db, 3, true);
    stage(&db, Change::Decision(cn(4), Some(true)), "admin");
    stage(&db, Change::Identity(cn(5), 1, None), "admin");
    stage(&db, Change::ConflictReview(cn(6), None), "admin");
    let mixed = game(7);
    let id = revision(&db, &mixed, false);
    stage(&db, Change::Revision(cn(7), id), "system");
    stage(&db, Change::Rules(ScoringConfig::v3()), "admin");
    let before = db::active(&db).unwrap();

    migrate(&db).unwrap();

    assert_eq!(queued(&db), ["history:CN:1", "history:CN:3"]);
    let after = db::active(&db).unwrap();
    assert_eq!(
        (after.id, after.rule, after.revision),
        (before.id, before.rule, before.revision)
    );
    let drafts = publication::pending(&db).unwrap();
    assert_eq!(drafts.len(), 14);
}

#[test]
fn review_becomes_eligible_only_through_safe_new_members_or_independent_registration() {
    let (db, run) = fixture();
    let mut insufficient = game(1);
    insufficient.participants[2].puuid = "new-member-account".into();
    store(&db, &run, &insufficient, RatingStatus::Review, None);
    let mut blocked = insufficient.clone();
    blocked.game_id = 2;
    store(&db, &run, &blocked, RatingStatus::Review, None);
    mark_conflict(&db, 2, false);

    let mut by_registration = game(3);
    by_registration.participants[2].puuid = "other-guest".into();
    let mut accounts = by_registration
        .participants
        .iter()
        .map(|p| &p.puuid)
        .collect::<Vec<_>>();
    accounts.sort_unstable();
    db.execute("INSERT INTO lobby_registrations VALUES('single-registration','CN',?1,1,2000000,'member','open',NULL)",
        [serde_json::to_string(&accounts).unwrap()]).unwrap();
    // 相同登记只支持时间靠前的一局，即使后到的对局先入库。
    let mut later = by_registration.clone();
    later.game_id = 4;
    later.game_creation_ms += 1_000;
    store(&db, &run, &later, RatingStatus::Review, None);
    store(&db, &run, &by_registration, RatingStatus::Review, None);

    db.execute(
        "INSERT INTO roster_people VALUES('new-member','合成新成员','自由备注',1,1)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO roster_accounts VALUES('new-member-account','new-member','CN','','',1,1)",
        [],
    )
    .unwrap();
    stage(&db, Change::Profile("new-member".into()), "member");
    db.execute(
        "UPDATE roster_people SET note='待审名单编辑' WHERE id='member-1'",
        [],
    )
    .unwrap();
    stage(&db, Change::Profile("member-1".into()), "admin");

    migrate(&db).unwrap();

    assert_eq!(
        queued(&db),
        ["history:CN:1", "history:CN:3", "profile:new-member"]
    );
    assert_eq!(db::profiles(&db, &run).unwrap().len(), 6);
    let state: String = db
        .query_row(
            "SELECT state FROM lobby_registrations WHERE id='single-registration'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "open");
    let result = simulate(&db);
    let rated = result
        .games
        .iter()
        .filter(|game| game.decision.status == RatingStatus::Rated)
        .map(|game| game.game_id)
        .collect::<Vec<_>>();
    assert_eq!(rated, [1, 3]);
}

#[test]
fn proof_checks_full_merged_revision_and_queues_valid_history_revision_pair() {
    let (db, run) = fixture();
    for id in 1..=10 {
        let mut base = game(id);
        if id == 7 {
            base.participants[2].puuid = "missing-roster".into();
        }
        if id == 8 {
            base.participants[0].puuid.clear();
        }
        if id == 9 {
            base.participants[2].puuid.clear();
        }
        let status = if id == 1 {
            RatingStatus::Rated
        } else {
            RatingStatus::Review
        };
        store(&db, &run, &base, status, (id == 10).then_some(false));
        let mut repair = base.clone();
        repair.participants[4].capture.time_ccing_others = Some(5);
        match id {
            3 => repair.participants[0].win = false,
            4 => repair.participants[0].champ_level = 11,
            5 => repair.participants[0].puuid = "different-account".into(),
            9 => repair.participants[2].puuid = "test-account-3".into(),
            _ => {}
        }
        if id == 4 {
            // 合并规则不会覆盖已有的展示值，故此混合修订也不能授权。
            base.participants[0].champ_level = 9;
            db.execute(
                "UPDATE match_revisions SET payload_json=?1 WHERE active=1 AND game_id=?2",
                params![serde_json::to_string(&base).unwrap(), id],
            )
            .unwrap();
        }
        pending_revision(&db, &repair);
    }
    stage(&db, Change::History(cn(2)), "system");
    mark_conflict(&db, 5, false);
    stage(&db, Change::Decision(cn(6), None), "admin");
    // 确认的借号纠正与补入账号落到同一人，不能误当成待补身份。
    db.execute(
        "INSERT INTO match_identity_overrides VALUES('CN',9,4,'member-3')",
        [],
    )
    .unwrap();

    migrate(&db).unwrap();

    assert_eq!(
        queued(&db),
        [
            "history:CN:2",
            "revision:CN:1",
            "revision:CN:2",
            "revision:CN:7",
            "revision:CN:8"
        ]
    );
    let result = simulate(&db);
    for id in [7, 8] {
        assert_eq!(
            result
                .games
                .iter()
                .find(|game| game.game_id == id)
                .unwrap()
                .decision
                .status,
            RatingStatus::Review
        );
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM match_revisions WHERE active=0",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        10
    );
}

#[test]
fn preseason_adopts_only_review_free_evidence_without_awarding_rating() {
    let (db, run) = fixture();
    db.execute(
        "INSERT INTO rating_run_seasons VALUES(?1,0,0,1600000,NULL,420,1,'合成预赛季'),
         (?1,1,1600000,1800000,NULL,600,1,'合成旧赛季'),
         (?1,2,1800000,NULL,NULL,420,1,'合成现赛季')",
        [&run],
    )
    .unwrap();
    for (id, start) in [
        (1, 1_000_000),
        (2, 1_001_000),
        (3, 1_002_000),
        (4, 1_160_000),
        (5, 1_400_000),
    ] {
        let mut base = game(id);
        base.game_creation_ms = start;
        store(
            &db,
            &run,
            &base,
            if id <= 3 {
                RatingStatus::Archived
            } else {
                RatingStatus::Review
            },
            None,
        );
        base.participants[4].capture.time_ccing_others = Some(5);
        pending_revision(&db, &base);
    }
    stage(&db, Change::Identity(cn(2), 1, None), "admin");
    mark_conflict(&db, 3, false);

    migrate(&db).unwrap();

    assert_eq!(queued(&db), ["revision:CN:1", "revision:CN:5"]);
    let result = simulate(&db);
    let first = result.games.iter().find(|game| game.game_id == 1).unwrap();
    assert_eq!(first.decision.status, RatingStatus::Archived);
    assert!(first
        .decision
        .reason_codes
        .iter()
        .any(|code| code == "PRESEASON"));
    assert!(first.deltas.iter().all(|delta| delta.event.is_none()));
}

#[test]
fn restart_marker_keeps_later_manual_work_out_of_the_upgrade_queue() {
    let (db, run) = fixture();
    store(&db, &run, &game(1), RatingStatus::Review, None);
    stage(&db, Change::History(cn(1)), "system");
    super::super::recover(&db).unwrap();
    assert_eq!(queued(&db), ["history:CN:1"]);

    store(&db, &run, &game(2), RatingStatus::Review, None);
    stage(&db, Change::History(cn(2)), "system");
    super::super::recover(&db).unwrap();

    assert_eq!(queued(&db), ["history:CN:1"]);
    assert_eq!(db::active(&db).unwrap().id, run);
    assert_eq!(publication::pending(&db).unwrap().len(), 2);
}
