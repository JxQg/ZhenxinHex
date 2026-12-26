use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;
use zhenxin_core::{
    FieldQuality, IngestParticipant, MatchIngestPayload, RatingStatus, ScoringConfig,
};
use zhenxin_server::{
    legacy_v1::{self, ReplayMatchInput},
    publication::{self, Change, LEGACY},
    scoring::{self, GameInput},
};

const MARKER: &str = "PRIVATE_SYNTHETIC";
const PLATFORM: &str = "PRIVATE_SYNTHETIC_PLATFORM";
const START: i64 = 1_620_123_456_789;
const GAME_ID_BASE: i64 = 9_761_234_500;
const THREE_HOURS: i64 = 3 * 60 * 60 * 1000;

fn subject(i: i32) -> String {
    format!("{MARKER}_SUBJECT_{i}")
}

fn account(i: i32) -> String {
    format!("{MARKER}_ACCOUNT_{i}")
}

fn game(i: i64) -> MatchIngestPayload {
    let time = match i {
        1..=10 => START + i * 600_000,
        11 => START + 10 * 600_000 + THREE_HOURS,
        _ => START + 10 * 600_000 + 2 * THREE_HOURS + 1 + (i - 12) * 600_000,
    };
    let participants = (0..10)
        .filter(|&j| i != 13 || (j != 4 && j != 9))
        .map(|j| {
            // Game 2 mirrors the initial lineup and uses an alternate account.
            let blue = (j < 5) != (i == 2);
            let k = (j % 5) as usize;
            let mut p = IngestParticipant {
                participant_id: j + 1,
                team_id: if blue { 100 } else { 200 },
                puuid: account(if i == 2 && j == 0 { 10 } else { j }),
                platform_id: PLATFORM.into(),
                game_name: format!("{MARKER}_NAME_{j}"),
                tag_line: format!("{MARKER}_TAG"),
                champion_id: 9173 + j,
                win: blue == (i != 5),
                kills: [18, 5, 2, 20, 5][k],
                deaths: [8, 11, 7, 8, 16][k],
                assists: [17, 36, 41, 6, 11][k],
                gold_earned: [24, 19, 17, 22, 18][k] * 800,
                total_damage_to_champions: [35, 14, 10, 30, 11][k] * 2000,
                total_damage_taken: [12, 36, 12, 10, 30][k] * 2000,
                damage_to_turrets: [30, 5, 5, 60, 0][k] * 100,
                total_heal: if k == 1 { 8000 } else { 100 },
                ..Default::default()
            };
            if k == 1 {
                p.capture.total_heals_on_teammates = Some(200);
            }
            if i == 4 && j == 0 {
                p.capture.damage_to_turrets = FieldQuality::Missing;
            }
            p
        })
        .collect();
    MatchIngestPayload {
        game_id: GAME_ID_BASE + i,
        platform_id: PLATFORM.into(),
        game_creation_ms: time,
        game_duration: 500,
        game_mode: "KIWI".into(),
        game_type: "CUSTOM_GAME".into(),
        queue_id: match i {
            14 => 2400,
            16 => 3271,
            _ => 3270,
        },
        map_id: 12,
        participants,
        ..Default::default()
    }
}

fn migrated(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch(include_str!("../migrations/001_init.sql"))
        .unwrap();
    db.execute_batch(include_str!("../migrations/002_rating_v2.sql"))
        .unwrap();
    db
}

fn close(db: Connection) {
    // Keep the WAL-mode header: only the closed, checkpointed main file is audited.
    let busy: i32 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(busy, 0);
    db.close().unwrap();
}

fn isolated_dir() -> TempDir {
    #[cfg(unix)]
    return tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    #[cfg(not(unix))]
    return tempfile::tempdir().unwrap();
}

fn fixture() -> (TempDir, PathBuf, Vec<GameInput>, ScoringConfig) {
    let tmp = isolated_dir();
    let path = tmp.path().join(format!("{MARKER} 回测 %#.sqlite3"));
    let db = migrated(&path);
    let legacy = ScoringConfig {
        tau: 0.2,
        perf_weight: 0.22,
        min_duration_secs: 300,
        ..Default::default()
    };
    db.execute(
        "INSERT INTO server_settings VALUES('scoring',?1)",
        [serde_json::to_string(&legacy).unwrap()],
    )
    .unwrap();

    let ids: Vec<_> = (0..10).map(subject).collect();
    let accounts: HashMap<_, _> = (0..=10).map(|i| (account(i), subject(i % 10))).collect();
    for (i, id) in ids.iter().enumerate() {
        db.execute(
            "INSERT INTO players VALUES(?1,?2,?3,?4,?4)",
            params![id, format!("{MARKER}_DISPLAY_{i}"), MARKER, START],
        )
        .unwrap();
    }
    for (puuid, id) in &accounts {
        db.execute(
            "INSERT INTO player_accounts VALUES(?1,?2,?3,?4,?4,0,?5)",
            params![puuid, id, PLATFORM, MARKER, START],
        )
        .unwrap();
    }
    let mut games: Vec<_> = (1..=16).rev().map(game).collect();
    for g in &games {
        db.execute(
            "INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,
                                 game_type,queue_id,map_id,raw_detail_json,is_valid_custom,uploaded_by,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,1,?10,?11)",
            params![
                g.platform_id, g.game_id, g.game_creation_ms, g.game_duration, g.game_mode,
                g.game_type, g.queue_id, g.map_id, serde_json::to_string(g).unwrap(), MARKER, START
            ],
        )
        .unwrap();
    }
    let old_inputs: Vec<_> = games
        .iter()
        .map(|payload| ReplayMatchInput {
            payload,
            is_valid_custom: true,
        })
        .collect();
    let old = legacy_v1::replay_all_matches(&ids, &accounts, &old_inputs, &legacy);
    for (id, r) in old.ratings {
        db.execute(
            "INSERT INTO player_ratings VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                id,
                r.mu,
                r.sigma,
                r.display_score,
                serde_json::to_value(r.confidence).unwrap().as_str(),
                r.games_count as i64,
                r.wins as i64,
                r.losses as i64,
                r.last_delta,
                serde_json::to_string(&old.stats[&id]).unwrap(),
                START
            ],
        )
        .unwrap();
    }
    for d in old.deltas {
        db.execute(
            "INSERT INTO match_rating_deltas VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                d.platform_id,
                d.game_id,
                d.player_id,
                d.score_before,
                d.score_after,
                d.delta,
                d.mu_after,
                d.sigma_after
            ],
        )
        .unwrap();
    }
    publication::bootstrap(&db).unwrap();

    let rules = ScoringConfig {
        display_scale: 41.0,
        max_delta_mu: 0.35,
        ..Default::default()
    };
    let g = games
        .iter_mut()
        .find(|g| g.game_id == GAME_ID_BASE + 12)
        .unwrap();
    for p in &mut g.participants {
        p.win = !p.win;
    }
    g.participants[0].capture.kills = FieldQuality::Missing;
    // Change the active revision, leaving the bootstrap's older input intact.
    db.execute(
        "UPDATE match_revisions SET active=0 WHERE platform_id=?1 AND game_id=?2",
        params![PLATFORM, g.game_id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active)
         VALUES(?1,?2,?3,?4,1)",
        params![
            PLATFORM,
            g.game_id,
            serde_json::to_string(g).unwrap(),
            START
        ],
    )
    .unwrap();
    let guest = format!("guest:{MARKER}_BORROWER");
    for change in [
        Change::Rules(rules.clone()),
        Change::Identity((PLATFORM.into(), g.game_id), 10, Some(guest.clone())),
        Change::Decision((PLATFORM.into(), GAME_ID_BASE + 15), Some(false)),
    ] {
        publication::stage(&db, change, "admin", MARKER).unwrap();
    }
    // Opening via Database::open would mutate this row, even without a publish.
    db.execute(
        "INSERT INTO rating_runs(id,rule_version,input_revision,created_at,status,kind,reason)
         VALUES(?1,?2,1,?3,'running','manual',?1)",
        params![MARKER, LEGACY, START],
    )
    .unwrap();
    close(db);

    let games = games
        .into_iter()
        .map(|game| GameInput {
            manual: (game.game_id == GAME_ID_BASE + 15).then_some(false),
            registered: false,
            overrides: if game.game_id == GAME_ID_BASE + 12 {
                [(10, guest.clone())].into()
            } else {
                HashMap::new()
            },
            game,
        })
        .collect();
    (tmp, path, games, rules)
}

fn cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rating-audit"))
        .current_dir(cwd)
        .env_clear()
        .args(args)
        .output()
        .unwrap()
}

fn run(path: &Path) -> Output {
    cli(
        path.parent().unwrap(),
        &["--snapshot", path.file_name().unwrap().to_str().unwrap()],
    )
}

fn assert_no_strings(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                assert!(!key.contains(MARKER));
                assert_no_strings(value);
            }
        }
        Value::Array(values) => values.iter().for_each(assert_no_strings),
        Value::Number(n) => {
            if let Some(n) = n.as_i64() {
                assert_ne!(n, START);
                assert!(!(GAME_ID_BASE..=GAME_ID_BASE + 16).contains(&n));
            }
        }
        Value::Null | Value::Bool(_) => {}
        Value::String(_) => panic!("audit report must not contain string values"),
    }
}

fn near(value: &Value, expected: f64) {
    assert!(
        (value.as_f64().unwrap() - expected).abs() < 1e-10,
        "{value} != {expected}"
    );
}

#[test]
fn cli_reports_same_cohort_and_prior_forecasts_without_writing_or_identifying_records() {
    let (tmp, path, games, rules) = fixture();
    let before = fs::read(&path).unwrap();
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    let output = run(&path);
    assert!(output.status.success(), "{:?}", output);
    assert!(output.stderr.is_empty());
    assert_eq!(run(&path).stdout, output.stdout);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);

    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_no_strings(&report);
    assert_eq!(report["schema"], 1);
    let v1 = &report["v1_verification"];
    assert_eq!(v1["consistent"], true);
    assert_eq!(v1["available"], true);
    assert_eq!(v1["rated_games"], 16);
    assert_eq!(v1["players"]["equal"], 10);
    assert_eq!(v1["deltas"]["equal"], 158);

    let compare = &report["comparison"];
    assert_eq!(compare["input_games"], 16);
    assert_eq!(compare["rated_games"], 12);
    assert_eq!(compare["archived_games"], 3);
    assert_eq!(compare["review_games"], 1);
    assert_eq!(compare["distinct_lineups"], 2);
    assert_eq!(compare["sessions"], 2);
    near(&compare["rules"]["dynamic"]["displayScale"], 41.0);
    assert_eq!(compare["rules"]["legacy"]["minDurationSecs"], 300);
    assert_eq!(compare["rank_changes_v1_to_v2"]["ranked"], 10);
    let models = compare["models"].as_object().unwrap();
    assert_eq!(models.len(), 6);
    for model in models.values() {
        assert_eq!(model["overall"]["games"], 12);
        near(&model["overall"]["blue_win_rate"], 10.0 / 12.0);
        assert_eq!(model["sessions"][0]["games"], 11);
        assert_eq!(model["sessions"][1]["games"], 1);
        assert_eq!(model["groups"]["consecutive"]["games"], 9);
        assert_eq!(model["groups"]["with_guest"]["games"], 1);
        assert_eq!(model["groups"]["with_provisional"]["games"], 11);
        assert_eq!(model["groups"]["all_established"]["games"], 1);
        assert_eq!(model["groups"]["full"]["games"], 10);
        assert_eq!(model["groups"]["without_turrets"]["games"], 1);
        assert_eq!(model["groups"]["outcome_fallback"]["games"], 1);
        let count: u64 = model["blue_probability_deciles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["games"].as_u64().unwrap())
            .sum();
        assert_eq!(count, 12);
    }
    let constant = &models["constant_50"];
    near(&constant["overall"]["brier"], 0.25);
    near(&constant["overall"]["log_loss"], 2.0_f64.ln());
    assert_eq!(constant["blue_probability_deciles"][5]["games"], 12);
    assert!(constant["overall"]["upset_rate"].is_null());
    assert_ne!(
        models["v1"]["overall"],
        models["v1_residual_fix"]["overall"]
    );
    for name in ["v1", "v1_residual_fix"] {
        assert_eq!(models[name]["impact"]["events"], 119); // V1 guests never update.
        assert_eq!(models[name]["impact"]["clipped"], 0);
    }

    // Recompute forecast metrics from each actual production V2 replay, not from
    // audit summaries. Input is reverse chronological and includes rejected games.
    let ids: Vec<_> = (0..10).map(subject).collect();
    let accounts = (0..=10).map(|i| (account(i), subject(i % 10))).collect();
    let games_by_id: HashMap<_, _> = games.iter().map(|g| (g.game.game_id, &g.game)).collect();
    for (name, weight) in [
        ("outcome_only", Some(1.0)),
        ("fixed_70_30", Some(0.30)),
        ("dynamic_v2", None),
    ] {
        let mut cfg = rules.clone();
        if let Some(w) = weight {
            cfg.outcome_min = w;
            cfg.outcome_max = w;
        }
        let replay = scoring::replay(&games, &accounts, &ids, &cfg);
        let mut brier = 0.0;
        let mut loss = 0.0;
        let mut weights = 0.0;
        for game in replay
            .games
            .iter()
            .filter(|g| g.decision.status == RatingStatus::Rated)
        {
            let blue_win = games_by_id[&game.game_id]
                .participants
                .iter()
                .find(|p| p.team_id == 100)
                .unwrap()
                .win;
            let pred = game.decision.prediction.as_ref().unwrap();
            brier += (pred.blue_win_probability - f64::from(blue_win)).powi(2);
            loss -= if blue_win {
                pred.blue_win_probability.ln()
            } else {
                (1.0 - pred.blue_win_probability).ln()
            };
            weights += pred.outcome_weight;
        }
        near(&models[name]["overall"]["brier"], brier / 12.0);
        near(&models[name]["overall"]["log_loss"], loss / 12.0);
        near(&models[name]["mean_outcome_weight"], weights / 12.0);
        assert_eq!(models[name]["impact"]["events"], 120);
        assert!(models[name]["impact"]["clipped"].as_u64().unwrap() > 0);
    }
    assert!(
        models["dynamic_v2"]["mean_outcome_weight"]
            .as_f64()
            .unwrap()
            > 0.30
    );
    near(&models["outcome_only"]["impact"]["personal_share"], 0.0);
    let styles = &compare["v2_styles"];
    assert_eq!(styles["missing_events"], 10);
    assert_eq!(styles["contribution"]["all"]["events"], 110);
    assert_eq!(
        styles["contribution"]["ally_protection_recorded"]["events"],
        22
    );
    assert_eq!(styles["contribution"]["high_total_heal"]["events"], 22);
    assert!(styles["mvp_set_changes"].as_u64().unwrap() > 0);
    assert!(styles["svp_set_changes"].as_u64().unwrap() > 0);
}

#[test]
fn cli_returns_report_and_exit_three_for_legacy_mismatches() {
    let (_tmp, path, _, _) = fixture();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE player_ratings SET confidence=?1 WHERE player_id=?2",
        params![MARKER, subject(0)],
    )
    .unwrap();
    db.execute(
        "UPDATE match_rating_deltas SET delta=delta+1 WHERE game_id=?1 AND player_id=?2",
        params![GAME_ID_BASE + 1, subject(0)],
    )
    .unwrap();
    db.execute(
        "DELETE FROM match_rating_deltas WHERE game_id=?1 AND player_id=?2",
        params![GAME_ID_BASE + 2, subject(0)],
    )
    .unwrap();
    db.execute(
        "INSERT INTO match_rating_deltas VALUES(?1,?2,?3,1500,1500,0,25,8)",
        params![PLATFORM, GAME_ID_BASE + 13, subject(4)],
    )
    .unwrap();
    close(db);
    let output = run(&path);
    assert_eq!(output.status.code(), Some(3), "{:?}", output);
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_no_strings(&report);
    let v1 = &report["v1_verification"];
    assert_eq!(v1["consistent"], false);
    assert_eq!(v1["players"]["different"], 1);
    assert_eq!(
        v1["deltas"],
        json!({
            "equal":156,"different":1,"stored_only":1,"replay_only":1,"consistent":false
        })
    );
}

#[test]
fn cli_handles_empty_v2_snapshot_and_rejects_unsafe_or_invalid_inputs() {
    let tmp = isolated_dir();
    let path = tmp.path().join(format!("{MARKER}.sqlite3"));
    let db = migrated(&path);
    publication::bootstrap(&db).unwrap();
    close(db);
    let output = run(&path);
    assert!(output.status.success(), "{:?}", output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["v1_verification"],
        json!({"available":false,"consistent":null})
    );
    assert_eq!(report["comparison"]["rated_games"], 0);
    assert!(report["comparison"]["models"]["dynamic_v2"]["overall"]["brier"].is_null());
    assert_no_strings(&report);
    let help = cli(tmp.path(), &["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout)
        .unwrap()
        .contains("--snapshot"));
    let bad_args = cli(tmp.path(), &["--unknown", MARKER]);
    assert_eq!(bad_args.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&bad_args.stderr).contains(MARKER));

    let rejected = |output: Output| {
        assert_eq!(output.status.code(), Some(1), "{:?}", output);
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(MARKER));
    };
    // A sidecar must be refused even if empty, not cleaned up or ignored.
    let filename = path.file_name().unwrap().to_str().unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = tmp.path().join(format!("{filename}{suffix}"));
        fs::write(&sidecar, b"").unwrap();
        rejected(run(&path));
        assert_eq!(fs::read(&sidecar).unwrap(), b"");
        fs::remove_file(sidecar).unwrap();
    }
    rejected(cli(
        tmp.path(),
        &["--snapshot", &format!("file:{filename}?mode=rw")],
    ));
    let absent = tmp.path().join(format!("{MARKER}_missing.db"));
    rejected(run(&absent));
    assert!(!absent.exists());
    let bad = tmp.path().join(format!("{MARKER}_invalid.db"));
    fs::write(&bad, MARKER).unwrap();
    rejected(run(&bad));
    assert_eq!(fs::read_to_string(&bad).unwrap(), MARKER);
    let unmigrated = tmp.path().join(format!("{MARKER}_v1_only.db"));
    let db = Connection::open(&unmigrated).unwrap();
    db.execute_batch(include_str!("../migrations/001_init.sql"))
        .unwrap();
    close(db);
    let before = fs::read(&unmigrated).unwrap();
    rejected(run(&unmigrated));
    assert_eq!(fs::read(&unmigrated).unwrap(), before);
}
