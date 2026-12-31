use super::*;
use crate::publication::{self, stage};
use axum::{http::StatusCode, response::IntoResponse};
use serde_json::json;
use zhenxin_core::{PlayerRating, PlayerStats};

fn fixture() -> (Connection, String) {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../../migrations/001_init.sql"))
        .unwrap();
    db.execute_batch(include_str!("../../../migrations/002_rating_v2.sql"))
        .unwrap();
    publication::bootstrap(&db).unwrap();
    let run = db::active(&db).unwrap().id;
    (db, run)
}

fn ids(values: &[&str]) -> HashSet<String> {
    values.iter().map(|id| (*id).into()).collect()
}

fn person(db: &Connection, id: &str) {
    db.execute("INSERT INTO roster_people VALUES(?1,?1,'',1,1)", [id])
        .unwrap();
}

fn account(db: &Connection, id: &str, puuid: &str, primary: bool) {
    if primary {
        db.execute(
            "UPDATE roster_accounts SET is_primary=0,updated_at=2 WHERE player_id=?1 AND is_primary=1",
            [id],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO roster_accounts VALUES(?1,?2,'CN','Synthetic','TEST',?3,1)",
        params![puuid, id, primary],
    )
    .unwrap();
}

fn publish_member(db: &Connection, run: &str, id: &str) {
    let profile = db::editable_profiles(db)
        .unwrap()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    db.execute(
        "INSERT INTO rating_subjects VALUES(?1,?2,1,?3,?4,?5,?6)",
        params![
            run,
            id,
            profile.display_name,
            profile.note,
            profile.created_at,
            profile.updated_at
        ],
    )
    .unwrap();
    for account in &profile.accounts {
        db.execute(
            "INSERT INTO subject_accounts VALUES(?1,?2,?3,?4)",
            params![
                run,
                account.puuid,
                id,
                serde_json::to_string(account).unwrap()
            ],
        )
        .unwrap();
    }
    let rating = PlayerRating {
        games_count: 7,
        ..Default::default()
    };
    let stats = PlayerStats {
        wins: 3,
        ..Default::default()
    };
    db.execute(
        "INSERT INTO rating_snapshots VALUES(?1,?2,?3,?4)",
        params![
            run,
            id,
            serde_json::to_string(&rating).unwrap(),
            serde_json::to_string(&stats).unwrap()
        ],
    )
    .unwrap();
}

fn stage_profile(db: &Connection, id: &str) {
    stage(
        db,
        Change::Profile(id.into()),
        "member",
        "登记玩家或绑定账号",
    )
    .unwrap();
}

fn report(db: &Connection, game: i64, seats: &[&str]) {
    db.execute(
        "INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,game_type,
          queue_id,map_id,raw_detail_json,created_at) VALUES('CN',?1,1,300,'CLASSIC','MATCHED_GAME',0,0,'{}',1)",
        [game],
    )
    .unwrap();
    for (index, puuid) in seats.iter().enumerate() {
        db.execute(
            "INSERT INTO match_participants VALUES('CN',?1,?2,?3,NULL,100,1,0,0,0,0,0,0)",
            params![game, index as i64 + 1, puuid],
        )
        .unwrap();
    }
}

fn revision(db: &Connection, game: i64, seats: &[&str], pending: bool) {
    let participants = seats
        .iter()
        .enumerate()
        .map(|(index, puuid)| json!({"participantId":index+1,"puuid":puuid}))
        .collect::<Vec<_>>();
    let id: i64 = db
        .query_row(
            "INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active)
              VALUES('CN',?1,?2,1,0) RETURNING id",
            params![game, json!({"participants":participants}).to_string()],
            |r| r.get(0),
        )
        .unwrap();
    if pending {
        stage(
            db,
            Change::Revision(("CN".into(), game), id),
            "system",
            "合成补报",
        )
        .unwrap();
    }
}

fn confirmed(db: &Connection, game: i64, slot: i32, id: &str) {
    db.execute(
        "INSERT INTO match_identity_overrides VALUES('CN',?1,?2,?3)
         ON CONFLICT(platform_id,game_id,participant_id) DO UPDATE SET subject_id=excluded.subject_id",
        params![game, slot, id],
    )
    .unwrap();
}

fn conflict(result: Result<impl std::fmt::Debug>) {
    let error = result.unwrap_err();
    assert!(matches!(error, ApiError::ConflictMsg(_)), "{error}");
    assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
}

#[test]
fn merge_only_selected_pending_additions_and_keep_official_ratings() {
    let (db, run) = fixture();
    for id in [
        "member",
        "other",
        "new",
        "not-selected",
        "unstaged",
        "wrong-change",
    ] {
        person(&db, id);
        let puuid = format!("{id}-account");
        account(&db, id, &puuid, true);
    }
    publish_member(&db, &run, "member");
    publish_member(&db, &run, "other");
    let other = db::player(&db, "other").unwrap();
    account(&db, "member", "member-new-primary", true);
    db.execute("DELETE FROM roster_people WHERE id='other'", [])
        .unwrap();
    for id in ["member", "other", "new", "not-selected", "wrong-change"] {
        stage_profile(&db, id);
    }
    db.execute(
        "UPDATE rating_change_sets SET change_json=?1 WHERE change_key='profile:wrong-change'",
        [json!({"Profile":"unstaged"}).to_string()],
    )
    .unwrap();

    let requested = ids(&[
        "member",
        "other",
        "new",
        "unstaged",
        "wrong-change",
        "missing",
    ]);
    let allowed = ids(&["member", "new"]);
    assert_eq!(eligible_ids(&db, &run, &requested).unwrap(), allowed);
    conflict(automatic_profiles(&db, &run, &requested));
    conflict(automatic_profiles(&db, "different-run", &allowed));
    let profiles = automatic_profiles(&db, &run, &allowed).unwrap();
    assert_eq!(
        profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["member", "new", "other"]
    );
    assert_eq!(profiles[0].accounts[0].puuid, "member-new-primary");
    assert_eq!(profiles[0].accounts[1].puuid, "member-account");
    assert!(!profiles[0].accounts[1].is_primary);
    assert_eq!(profiles[0].rating.games_count, 7);
    assert_eq!(profiles[0].stats.wins, 3);
    assert_eq!(profiles[2], other);
    assert_eq!(
        automatic_profiles(&db, &run, &ids(&[])).unwrap(),
        db::profiles(&db, &run).unwrap()
    );
}

#[test]
fn legacy_mixed_drafts_are_not_mistaken_for_pure_additions() {
    let (db, run) = fixture();
    for id in [
        "rebound",
        "renamed",
        "recreated",
        "edited-account",
        "changed-primary",
        "claimed-name",
    ] {
        person(&db, id);
        account(&db, id, &format!("{id}-original"), true);
        publish_member(&db, &run, id);
    }
    stage(
        &db,
        Change::Profile("rebound".into()),
        "admin",
        "解除账号绑定",
    )
    .unwrap();
    stage(
        &db,
        Change::Profile("recreated".into()),
        "admin",
        "从名单移除玩家",
    )
    .unwrap();
    db.execute(
        "UPDATE roster_people SET note='更改了备注' WHERE id='renamed'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE roster_people SET display_name='改过的名字' WHERE id='claimed-name'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE roster_accounts SET game_name='edited' WHERE player_id='edited-account'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE roster_accounts SET is_primary=0 WHERE player_id='changed-primary'",
        [],
    )
    .unwrap();
    account(&db, "changed-primary", "old-secondary", true);
    db.execute("INSERT INTO subject_accounts VALUES(?1,'old-secondary','changed-primary',?2)",
        params![run,json!({"puuid":"old-secondary","platformId":"CN","gameName":"Synthetic","tagLine":"TEST","isPrimary":false,"updatedAt":1}).to_string()]).unwrap();
    db.execute(
        "INSERT INTO roster_people VALUES('name-reused','claimed-name','',1,1)",
        [],
    )
    .unwrap();
    for id in [
        "rebound",
        "renamed",
        "recreated",
        "edited-account",
        "changed-primary",
        "multi-new",
        "note-is-data",
    ] {
        if matches!(id, "multi-new" | "note-is-data") {
            person(&db, id);
            account(&db, id, &format!("{id}-original"), true);
        }
        account(&db, id, &format!("{id}-added"), false);
        stage_profile(&db, id);
    }
    account(&db, "name-reused", "name-reused-account", true);
    stage_profile(&db, "name-reused");
    db.execute(
        "DELETE FROM roster_accounts WHERE puuid='note-is-data-added'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE roster_people SET note='解除账号绑定' WHERE id='note-is-data'",
        [],
    )
    .unwrap();
    db.execute("UPDATE rating_change_sets SET reason='从名单移除玩家' WHERE change_key='profile:note-is-data'", []).unwrap();

    let all = ids(&[
        "rebound",
        "renamed",
        "recreated",
        "edited-account",
        "changed-primary",
        "multi-new",
        "note-is-data",
        "name-reused",
    ]);
    assert_eq!(
        eligible_ids(&db, &run, &all).unwrap(),
        ids(&["note-is-data"])
    );
}

#[test]
fn previously_published_ids_and_accounts_are_not_new_but_old_candidates_do_not_count() {
    let (db, run) = fixture();
    for (run_id, status) in [("old", "published"), ("candidate", "stale")] {
        db.execute(
            "INSERT INTO rating_runs(id,rule_version,input_revision,created_at,status,kind,reason)
           SELECT ?1,rule_version,0,0,?2,'manual','' FROM rating_runs WHERE id=?3",
            params![run_id, status, run],
        )
        .unwrap();
    }
    for (id, puuid, owner_run) in [
        ("past-member", "old-account", "old"),
        ("only-candidate", "candidate-account", "candidate"),
    ] {
        person(&db, id);
        account(&db, id, puuid, true);
        publish_member(&db, owner_run, id);
    }
    db.execute(
        "DELETE FROM roster_accounts WHERE player_id='past-member'",
        [],
    )
    .unwrap();
    account(&db, "past-member", "different-account", true);
    person(&db, "account-reused");
    account(&db, "account-reused", "old-account", true);
    for id in ["past-member", "account-reused", "only-candidate"] {
        stage_profile(&db, id);
    }
    assert_eq!(
        eligible_ids(
            &db,
            &run,
            &ids(&["past-member", "account-reused", "only-candidate"])
        )
        .unwrap(),
        ids(&["only-candidate"])
    );
}

#[test]
fn audit_order_distinguishes_current_draft_from_previously_published_unbind() {
    let (db, run) = fixture();
    person(&db, "member");
    account(&db, "member", "retained", true);
    publish_member(&db, &run, "member");
    stage(
        &db,
        Change::Profile("member".into()),
        "admin",
        "解除账号绑定",
    )
    .unwrap();
    db.execute("UPDATE rating_change_sets SET published_run=?1", [&run])
        .unwrap();
    db::audit(&db, "admin", &format!("publish:{run}"), "合成发布").unwrap();
    account(&db, "member", "new-account", false);
    stage_profile(&db, "member");
    db.execute("UPDATE admin_audit_log SET created_at=1", [])
        .unwrap();

    assert_eq!(
        eligible_ids(&db, &run, &ids(&["member"])).unwrap(),
        ids(&["member"])
    );
    stage(
        &db,
        Change::Profile("member".into()),
        "admin",
        "更新名单资料",
    )
    .unwrap();
    stage_profile(&db, "member");
    db.execute("UPDATE admin_audit_log SET created_at=1", [])
        .unwrap();
    assert!(eligible_ids(&db, &run, &ids(&["member"]))
        .unwrap()
        .is_empty());
}

#[test]
fn bind_and_legacy_filter_detect_existing_and_candidate_accounts_in_the_same_game() {
    let (db, run) = fixture();
    person(&db, "member");
    account(&db, "member", "official", true);
    publish_member(&db, &run, "member");
    report(&db, 1, &["official", "same-game"]);
    conflict(ensure_no_collision(&db, &run, "member", "same-game"));

    account(&db, "member", "candidate", false);
    stage_profile(&db, "member");
    report(&db, 2, &["candidate", "same-as-draft"]);
    conflict(ensure_no_collision(&db, &run, "member", "same-as-draft"));
    assert_eq!(
        eligible_ids(&db, &run, &ids(&["member"])).unwrap(),
        ids(&["member"])
    );

    account(&db, "member", "same-as-draft", false);
    stage_profile(&db, "member");
    assert!(eligible_ids(&db, &run, &ids(&["member"]))
        .unwrap()
        .is_empty());
    conflict(automatic_profiles(&db, &run, &ids(&["member"])));
    ensure_no_collision(&db, &run, "member", "unseen").unwrap();
}

#[test]
fn confirmed_overrides_take_precedence_and_remap_stable_guests() {
    let (db, run) = fixture();
    person(&db, "member");
    account(&db, "member", "official", true);
    publish_member(&db, &run, "member");
    report(&db, 1, &["official", "incoming"]);
    confirmed(&db, 1, 1, "guest:temporary:CN:1:1");
    ensure_no_collision(&db, &run, "member", "incoming").unwrap();
    confirmed(&db, 1, 1, "member");
    conflict(ensure_no_collision(&db, &run, "member", "incoming"));

    report(&db, 2, &["borrowed", "official"]);
    confirmed(&db, 2, 1, "guest:incoming-guest");
    conflict(ensure_no_collision(&db, &run, "member", "incoming-guest"));
    stage(
        &db,
        Change::Identity(("CN".into(), 2), 1, None),
        "admin",
        "未发布的撤销",
    )
    .unwrap();
    conflict(ensure_no_collision(&db, &run, "member", "incoming-guest"));
    confirmed(&db, 2, 2, "guest:official");
    conflict(ensure_no_collision(&db, &run, "member", "incoming-guest"));

    report(&db, 3, &["borrowed-a", "borrowed-b"]);
    confirmed(&db, 3, 1, "guest:new-member-account");
    confirmed(&db, 3, 2, "guest:new-member-account");
    person(&db, "new-member");
    conflict(ensure_no_collision(
        &db,
        &run,
        "new-member",
        "new-member-account",
    ));
    account(&db, "new-member", "new-member-account", true);
    stage_profile(&db, "new-member");
    assert!(eligible_ids(&db, &run, &ids(&["new-member"]))
        .unwrap()
        .is_empty());
}

#[test]
fn pending_report_collisions_are_checked_per_revision_and_not_against_retired_revisions() {
    let (db, run) = fixture();
    person(&db, "member");
    account(&db, "member", "official", true);
    publish_member(&db, &run, "member");
    report(&db, 1, &["", "official"]);
    revision(&db, 1, &["incoming", "official"], false);
    ensure_no_collision(&db, &run, "member", "incoming").unwrap();
    revision(&db, 1, &["incoming", "official"], true);
    conflict(ensure_no_collision(&db, &run, "member", "incoming"));
    account(&db, "member", "incoming", false);
    stage_profile(&db, "member");
    assert!(eligible_ids(&db, &run, &ids(&["member"]))
        .unwrap()
        .is_empty());

    report(&db, 2, &["official", ""]);
    revision(&db, 2, &["", "separate-revisions"], true);
    ensure_no_collision(&db, &run, "member", "separate-revisions").unwrap();
    confirmed(&db, 2, 1, "member");
    conflict(ensure_no_collision(
        &db,
        &run,
        "member",
        "separate-revisions",
    ));
}
