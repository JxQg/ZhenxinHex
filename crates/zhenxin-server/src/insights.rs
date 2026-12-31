//! 名单自报标识、登录账号敌友统计及全服自定义战报。只读生效批次和已发布的查询投影。
use crate::{
    db,
    error::{ApiError, Result},
};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use zhenxin_core::*;

fn check_account(puuid: &str) -> Result<()> {
    if !valid_capture_account(puuid) {
        return Err(ApiError::Bad("登录账号标识无效".into()));
    }
    Ok(())
}

pub fn client_seen(db: &Connection, puuid: &str) -> Result<()> {
    check_account(puuid)?;
    db.execute(
        "INSERT OR IGNORE INTO client_accounts(puuid) VALUES(?1)",
        [puuid],
    )?;
    Ok(())
}

fn stats(games: usize, wins: usize) -> MatchupStats {
    MatchupStats {
        games,
        wins,
        win_rate: if games == 0 {
            None
        } else {
            Some(wins as f64 / games as f64)
        },
    }
}

// SQLite 未执行 ANALYZE 时也要从登录账号的少量记录出发，再按单局查找双方事件。
const MATCHUPS_SQL: &str = "
    SELECT s.subject_id, s.is_member, s.display_name,
           count(*) FILTER (WHERE me.team_id=t.team_id),
           count(*) FILTER (WHERE me.team_id=t.team_id AND me.win),
           count(*) FILTER (WHERE me.team_id<>t.team_id),
           count(*) FILTER (WHERE me.team_id<>t.team_id AND me.win)
    FROM match_participants me INDEXED BY participant_account
    CROSS JOIN rating_events mine ON mine.run_id=?1 AND mine.platform_id=me.platform_id
        AND mine.game_id=me.game_id AND mine.participant_id=me.participant_id
    CROSS JOIN rating_events peer ON peer.run_id=mine.run_id AND peer.platform_id=mine.platform_id
        AND peer.game_id=mine.game_id AND peer.subject_id<>mine.subject_id
    CROSS JOIN match_participants t ON t.platform_id=peer.platform_id AND t.game_id=peer.game_id
        AND t.participant_id=peer.participant_id
    CROSS JOIN rating_subjects s ON s.run_id=peer.run_id AND s.subject_id=peer.subject_id
    WHERE me.puuid=?2 AND mine.subject_id=coalesce(
        (SELECT subject_id FROM subject_accounts WHERE run_id=?1 AND puuid=?2), 'guest:'||?2)
      AND (?3 IS NULL OR EXISTS (SELECT 1 FROM match_season_assignments a
          WHERE a.run_id=mine.run_id AND a.platform_id=mine.platform_id
            AND a.game_id=mine.game_id AND a.season_id=?3))
    GROUP BY s.subject_id ORDER BY count(*) DESC,s.display_name,s.subject_id";

pub fn matchups_for(
    db: &Connection,
    puuid: &str,
    requested: Option<i64>,
) -> Result<MatchupsResponse> {
    check_account(puuid)?;
    let current = db::active(db)?;
    if current.rule == crate::publication::LEGACY {
        return Err(ApiError::LegacySnapshotUnsupported);
    }
    let season_id = crate::seasons::scope(db, &current.id, requested)?;
    // 自己仅取当前账号，剔除已纠正为他人的借号局。对方按正式主体合并多账号。
    let players = if season_id == Some(0) {
        Vec::new()
    } else {
        db::rows(
            db,
            MATCHUPS_SQL,
            params![current.id, puuid, season_id],
            |row| {
                let id: String = row.get(0)?;
                let member: bool = row.get(1)?;
                // 临时访客不关联到借出的账号，也不暴露内部主体标识。
                let guest_puuid = id
                    .strip_prefix("guest:")
                    .filter(|p| !member && valid_capture_account(p))
                    .map(str::to_owned);
                Ok(PlayerMatchup {
                    player_id: member.then_some(id),
                    guest_puuid,
                    display_name: row.get(2)?,
                    ally: stats(db::read_count(row, 3)?, db::read_count(row, 4)?),
                    enemy: stats(db::read_count(row, 5)?, db::read_count(row, 6)?),
                })
            },
        )?
    };
    Ok(MatchupsResponse {
        season_id,
        run_id: current.id,
        rule_version: current.rule,
        roster_revision: current.roster_revision,
        players,
    })
}

// SQLite 默认只去掉半角空格。与发布侧 str::trim 使用相同的 Unicode 空白字符。
const WHITESPACE: &str = concat!(
    "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}",
    "\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
);

// missing 已按主体去重。只从本人的已发布修订中取名，不用待审核补录或借给他人的场次。
const GUEST_NAMES: &str = "
    guest_names AS MATERIALIZED (
        SELECT g.subject_id, coalesce((
            SELECT trim(json_extract(seat.value,'$.gameName'),?7) ||
                   coalesce('#' || nullif(trim(json_extract(seat.value,'$.tagLine'),?7),''),'')
            FROM match_participants own INDEXED BY participant_account
            CROSS JOIN match_decisions published ON published.run_id=?1
                AND published.platform_id=own.platform_id AND published.game_id=own.game_id
            CROSS JOIN match_revisions r ON r.id=published.revision_id
            CROSS JOIN json_each(r.payload_json,'$.participants') seat
                ON json_extract(seat.value,'$.participantId')=own.participant_id
            LEFT JOIN match_identity_overrides assigned ON assigned.platform_id=own.platform_id
                AND assigned.game_id=own.game_id AND assigned.participant_id=own.participant_id
            WHERE own.puuid=substr(g.subject_id,7) AND json_extract(seat.value,'$.puuid')=own.puuid
              AND (assigned.subject_id IS NULL OR assigned.subject_id=g.subject_id)
              AND NOT EXISTS (SELECT 1 FROM json_each(published.decision_json,'$.reasonCodes')
                              WHERE value='PENDING_HISTORY')
              AND trim(json_extract(seat.value,'$.gameName'),?7)<>''
            ORDER BY json_extract(r.payload_json,'$.gameCreationMs') DESC,
                     own.game_id DESC,own.platform_id DESC LIMIT 1), '访客') AS name
        FROM missing g
    )";

// 列表与搜索共用槽位解析。纠正后的名称不能回退到被借用账号的名字或 Riot ID。
const CUSTOM_SEATS: &str = "
    SELECT t.participant_id AS slot,
           CASE WHEN i.subject_id LIKE 'guest:temporary:%' THEN '单局临时访客'
                WHEN i.subject_id IS NOT NULL THEN coalesce(g.name, s.display_name, '访客')
                ELSE coalesce(s.display_name, nullif(trim(json_extract(j.value,'$.gameName'),?7),''),
                              '访客 '||t.participant_id) END AS name,
           CASE WHEN i.subject_id IS NULL AND trim(json_extract(j.value,'$.gameName'),?7)<>'' THEN
               trim(json_extract(j.value,'$.gameName'),?7) ||
               coalesce('#' || nullif(trim(json_extract(j.value,'$.tagLine'),?7),''),'') END AS riot_id
    FROM json_each(m.raw_detail_json,'$.participants') j
    CROSS JOIN match_participants t ON t.platform_id=m.platform_id AND t.game_id=m.game_id
        AND t.participant_id=json_extract(j.value,'$.participantId')
    LEFT JOIN match_identity_overrides i USING(platform_id,game_id,participant_id)
    LEFT JOIN rating_subjects s ON s.run_id=d.run_id AND s.subject_id=coalesce(i.subject_id,t.resolved_player_id)
    LEFT JOIN guest_names g ON g.subject_id=i.subject_id";

const CUSTOM_SCOPE: &str = "m.game_type='CUSTOM_GAME' COLLATE NOCASE AND m.game_creation_ms>=?3
    AND (?2 IS NULL OR json_extract(d.decision_json,'$.status')=?2)
    AND (?8 IS NULL OR EXISTS (SELECT 1 FROM match_season_assignments a
        WHERE a.run_id=d.run_id AND a.platform_id=m.platform_id AND a.game_id=m.game_id
          AND a.season_id=?8))";

fn custom_sql(search: bool) -> String {
    // 无关键词时先分页，只为当前页补名。搜索时从已发布的纠正表筛出查询范围内的访客。
    let overrides = if search {
        "FROM match_identity_overrides i
         CROSS JOIN matches m USING(platform_id,game_id)
         CROSS JOIN match_decisions d ON d.run_id=?1 AND d.platform_id=i.platform_id AND d.game_id=i.game_id"
    } else {
        "FROM page p CROSS JOIN matches m ON m.rowid=p.mid
         CROSS JOIN match_decisions d ON d.rowid=p.did
         CROSS JOIN match_identity_overrides i ON i.platform_id=m.platform_id AND i.game_id=m.game_id"
    };
    // 先按时间索引遍历，再查对应批次的判定。EXISTS 不展开多人命中的对局。
    let mut filter = format!("
        FROM matches m INDEXED BY custom_match_history
        CROSS JOIN match_decisions d ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id
        WHERE {CUSTOM_SCOPE}");
    if search {
        filter.push_str(&format!(
            "
          AND (instr(cast(m.game_id AS TEXT),?4)>0 OR instr(lower(m.game_mode),?4)>0
            OR instr(lower(m.platform_id),?4)>0
            OR EXISTS (SELECT 1 FROM ({CUSTOM_SEATS})
                WHERE instr(lower(name),?4)>0 OR instr(lower(riot_id),?4)>0))"
        ));
    }
    // 显式物化去重结果，保证计数、分页和展示共用每个账号的唯一一次历史回查。
    // LEFT JOIN 让空页也返回总数，最终排序的范围最多为一页。
    format!(
        "
    WITH missing AS MATERIALIZED (
        SELECT DISTINCT i.subject_id {overrides}
        LEFT JOIN rating_subjects s ON s.run_id=d.run_id AND s.subject_id=i.subject_id
        WHERE {CUSTOM_SCOPE}
          AND i.subject_id LIKE 'guest:%' AND i.subject_id NOT LIKE 'guest:temporary:%'
          AND (s.display_name IS NULL OR trim(s.display_name,?7) IN ('','访客')
               OR s.display_name<>trim(s.display_name,?7))
    ),
    {GUEST_NAMES},
    page AS MATERIALIZED (
        SELECT m.rowid AS mid, d.rowid AS did {filter}
        ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT ?5 OFFSET ?6
    )
    SELECT total, m.raw_detail_json, d.decision_json,
           (SELECT json_group_object(slot,name) FROM ({CUSTOM_SEATS})), a.season_id
    FROM (SELECT count(*) AS total {filter})
    LEFT JOIN page ON true
    LEFT JOIN matches m ON m.rowid=page.mid
    LEFT JOIN match_decisions d ON d.rowid=page.did
    LEFT JOIN match_season_assignments a ON a.run_id=d.run_id
        AND a.platform_id=d.platform_id AND a.game_id=d.game_id
    ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC"
    )
}

pub fn custom_matches(db: &Connection, query: CustomMatchQuery) -> Result<CustomMatchesResponse> {
    let current = db::active(db)?;
    let page = query.page.max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1)
        .checked_mul(page_size)
        .and_then(|n| i64::try_from(n).ok())
        .ok_or_else(|| ApiError::Bad("页码过大".into()))?;
    let keyword = query.keyword.trim().to_ascii_lowercase();
    if keyword.len() > 256 {
        return Err(ApiError::Bad("搜索关键词过长".into()));
    }
    let status = query.status.map(|s| match s {
        RatingStatus::Rated => "rated",
        RatingStatus::Archived => "archived",
        RatingStatus::Review => "review",
    });
    let since_ms = query.since_ms.unwrap_or(i64::MIN);
    let all_seasons = query.season_id == Some(-1);
    let season_id = if all_seasons {
        None
    } else {
        crate::seasons::scope(db, &current.id, query.season_id)?
    };
    let mut stmt = db.prepare_cached(&custom_sql(!keyword.is_empty()))?;
    let mut rows = stmt.query(params![
        current.id,
        status,
        since_ms,
        keyword,
        db::sql_count(page_size)?,
        offset,
        WHITESPACE,
        season_id,
    ])?;
    let mut total_matches = 0;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        total_matches = db::read_count(row, 0)?;
        let Some(raw) = row.get::<_, Option<String>>(1)? else {
            break;
        };
        let game: MatchIngestPayload = serde_json::from_str(&raw)?;
        let decision: MatchDecision = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let names: HashMap<i32, String> = serde_json::from_str(&row.get::<_, String>(3)?)?;
        let recalculating =
            crate::recalculation::game_pending(db, &game.platform_id, game.game_id)?;
        matches.push(summary(
            game,
            decision.status,
            names,
            row.get(4)?,
            recalculating,
        ));
    }
    Ok(CustomMatchesResponse {
        season_id: if all_seasons { Some(-1) } else { season_id },
        run_id: current.id,
        rule_version: current.rule,
        roster_revision: current.roster_revision,
        total_matches,
        page,
        page_size,
        matches,
    })
}

fn summary(
    game: MatchIngestPayload,
    status: RatingStatus,
    mut names: HashMap<i32, String>,
    season_id: Option<i64>,
    recalculating: bool,
) -> CustomMatchSummary {
    let mut blue = Vec::new();
    let mut red = Vec::new();
    let mut other = Vec::new();
    let mut winning_team = None;
    let mut consistent = true;
    for p in game.participants {
        let name = names
            .remove(&p.participant_id)
            .unwrap_or_else(|| format!("访客 {}", p.participant_id));
        let opponent = match p.team_id {
            100 => {
                blue.push(name);
                200
            }
            200 => {
                red.push(name);
                100
            }
            _ => {
                other.push(name);
                consistent = false;
                continue;
            }
        };
        if p.capture.win.available() {
            let winner = if p.win { p.team_id } else { opponent };
            consistent &= winning_team.get_or_insert(winner) == &winner;
        } else {
            consistent = false;
        }
    }
    if !consistent || blue.is_empty() || red.is_empty() {
        winning_team = None;
    }
    CustomMatchSummary {
        recalculating,
        season_id,
        platform_id: game.platform_id,
        game_id: game.game_id,
        game_creation_ms: game.game_creation_ms,
        game_duration: game.game_duration,
        game_mode: game.game_mode,
        status,
        blue,
        red,
        other,
        winning_team,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        for migration in [
            include_str!("../migrations/001_init.sql"),
            include_str!("../migrations/002_rating_v2.sql"),
            include_str!("../migrations/003_client_accounts.sql"),
            include_str!("../migrations/005_seasons.sql"),
            include_str!("../migrations/006_auto_recalculation.sql"),
        ] {
            db.execute_batch(migration).unwrap();
        }
        db
    }

    #[test]
    fn queries_use_time_and_account_indexes_without_analyze() {
        let db = test_db();
        let explain = |sql: &str| {
            let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let args = rusqlite::params_from_iter(vec![0; stmt.parameter_count()]);
            stmt.query_map(args, |r| {
                Ok(format!(
                    "{}:{}",
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(3)?
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n")
        };
        let page = explain(&custom_sql(true));
        // 只有每位缺名访客的索引回查和最终的一页允许排序，不排序所有命中对局。
        assert_eq!(
            page.matches("USE TEMP B-TREE FOR ORDER BY").count(),
            2,
            "{page}"
        );
        assert_eq!(page.matches("MATERIALIZE guest_names").count(), 1, "{page}");
        assert_eq!(
            page.matches("SEARCH own USING INDEX participant_account (puuid=?)")
                .count(),
            1,
            "{page}"
        );
        assert_eq!(page.matches("custom_match_history").count(), 2, "{page}");
        let browse = explain(&custom_sql(false));
        assert!(!browse.contains("SCAN i\n"), "{browse}");
        assert!(browse.contains("SEARCH i USING INDEX sqlite_autoindex_match_identity_overrides_1 (platform_id=? AND game_id=?)"), "{browse}");
        let peers = explain(MATCHUPS_SQL);
        assert!(peers.contains("participant_account (puuid=?)"), "{peers}");
        assert!(
            peers.lines().any(|line| line.contains("SEARCH peer ")
                && line.contains("platform_id=? AND game_id=?")),
            "{peers}"
        );
    }

    #[tokio::test]
    async fn season_readers_use_published_scope_and_keep_lobby_on_current_season() -> Result<()> {
        use crate::{lobby, service};

        let db = db::Database::open(std::path::Path::new(":memory:"))?;
        db.run(|db| {
            let run = db::active(db)?;
            let plan = [0, 1, 2].map(|id| Season {
                id,
                start_ms: id * 1_000_000,
                end_ms: (id < 2).then_some((id + 1) * 1_000_000),
                min_duration_secs: 420,
                ..Default::default()
            });
            crate::seasons::store_schedule(db, &run.id, &plan)?;
            for (id, puuid) in [("a", "account-a"), ("b", "account-b"), ("c", "account-c"), ("d", "account-d")] {
                db.execute(
                    "INSERT INTO rating_subjects VALUES(?1,?2,1,?2,'',0,0)",
                    params![run.id, id],
                )?;
                let account = PlayerAccount { puuid: puuid.into(), ..Default::default() };
                db.execute(
                    "INSERT INTO subject_accounts VALUES(?1,?2,?3,?4)",
                    params![run.id, puuid, id, serde_json::to_string(&account)?],
                )?;
                for (season, score) in [(1, 1600), (2, 1550)] {
                    let rating = PlayerRating {
                        display_score: score,
                        mu: 25.0,
                        sigma: 8.0,
                        games_count: 1,
                        ..Default::default()
                    };
                    let stats = PlayerStats { games_count: 1, ..Default::default() };
                    let rating_json = serde_json::to_string(&rating)?;
                    let stats_json = serde_json::to_string(&stats)?;
                    db.execute(
                        "INSERT INTO season_rating_snapshots VALUES(?1,?2,?3,?4,?5)",
                        params![run.id, season, id, rating_json, stats_json],
                    )?;
                    if season == 2 {
                        db.execute(
                            "INSERT INTO rating_snapshots VALUES(?1,?2,?3,?4)",
                            params![run.id, id, rating_json, stats_json],
                        )?;
                    }
                }
            }
            for season in 0..=2_i64 {
                let game_id = season + 10;
                let game = MatchIngestPayload {
                    platform_id: "CN".into(),
                    game_id,
                    game_creation_ms: season * 1_000_000 + 10,
                    game_duration: 420,
                    game_mode: "KIWI".into(),
                    game_type: "CUSTOM_GAME".into(),
                    participants: [("account-a", 100), ("account-b", if season == 2 { 200 } else { 100 })]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (puuid, team_id))| IngestParticipant {
                            participant_id: i as i32 + 1, puuid: puuid.into(), team_id,
                            champion_id: game_id as i32, win: team_id == 100,
                            ..Default::default()
                        }).collect(),
                    ..Default::default()
                };
                let raw = serde_json::to_string(&game)?;
                db.execute(
                    "INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,
                        game_type,queue_id,map_id,created_at,raw_detail_json)
                     VALUES('CN',?1,?2,420,'KIWI','CUSTOM_GAME',3270,12,0,?3)",
                    params![game_id, game.game_creation_ms, raw],
                )?;
                db.execute("INSERT INTO match_revisions VALUES(?1,'CN',?1,?2,0,1)", params![game_id, raw])?;
                let decision = MatchDecision {
                    status: if season == 0 { RatingStatus::Archived } else { RatingStatus::Rated },
                    ..Default::default()
                };
                db.execute(
                    "INSERT INTO match_decisions VALUES(?1,'CN',?2,?2,?3,NULL,0,'{}',?4)",
                    params![run.id, game_id, serde_json::to_string(&decision)?, season > 0],
                )?;
                crate::seasons::assign(db, &run.id, &game)?;
                for (seat, subject) in game.participants.iter().zip(["a", "b"]) {
                    db.execute(
                        "INSERT INTO match_participants VALUES('CN',?1,?2,?3,?4,?5,?6,?7,1,0,0,0,0)",
                        params![game_id, seat.participant_id, seat.puuid, subject, seat.team_id, seat.champion_id, seat.win],
                    )?;
                    if season > 0 {
                        db.execute(
                            "INSERT INTO rating_events VALUES(?1,'CN',?2,?3,?4,
                                '{\"scoreBefore\":1500,\"scoreAfter\":1530,\"delta\":30}')",
                            params![run.id, game_id, seat.participant_id, subject],
                        )?;
                    }
                }
            }

            let historical = db::standings(db, 1)?;
            assert_eq!(historical.season_id, Some(1));
            assert_eq!((historical.total_matches, historical.valid_matches), (1, 1));
            assert_eq!(historical.players[0].rating.display_score, 1600);
            assert!(db::standings(db, 0).is_err());
            assert_eq!(db::roster(db)?.players[0].rating.display_score, 1550);

            for (selected, expected) in [(None, 2), (Some(1), 1), (Some(0), 0)] {
                let record = service::record(db, "account-a", service::RecordQuery {
                    season_id: selected, ..Default::default()
                })?;
                assert_eq!(record.season_id, Some(expected));
                assert_eq!(record.total_matches, 1);
                assert_eq!(record.matches[0].game_id, expected + 10);
                assert_eq!(record.matches[0].season_id, Some(expected));
                assert_eq!(record.champion_counts[0].champion_id, expected as i32 + 10);
                assert_eq!(record.entries.len(), usize::from(expected > 0));
                assert_eq!(record.samples[1].stats.games_count, usize::from(expected > 0));
                if expected == 0 {
                    assert_eq!(record.player.rating, PlayerRating::default());
                    assert_eq!(record.matches[0].score_after, None);
                }
            }
            let recap = service::detail(db, "CN", 10, AuthRole::Admin)?;
            assert_eq!(recap.season_id, Some(0));
            assert_eq!(recap.estimated_end_ms, Some(420_010));
            assert!(recap.decision.prediction.is_none());
            assert!(recap.deltas.iter().all(|delta| delta.score_after.is_none()));

            let previous = matchups_for(db, "account-a", Some(1))?;
            let current = matchups_for(db, "account-a", None)?;
            assert_eq!((previous.players[0].ally.games, previous.players[0].enemy.games), (1, 0));
            assert_eq!((current.players[0].ally.games, current.players[0].enemy.games), (0, 1));
            assert!(matchups_for(db, "account-a", Some(0))?.players.is_empty());

            for (season_id, expected) in [(Some(0), vec![0]), (None, vec![2]), (Some(-1), vec![2, 1, 0])] {
                let history = custom_matches(db, CustomMatchQuery {
                    season_id, keyword: "a".into(), ..Default::default()
                })?;
                assert_eq!(history.total_matches, expected.len());
                assert_eq!(history.matches.iter().filter_map(|m| m.season_id).collect::<Vec<_>>(), expected);
            }

            let balance = lobby::balance(db, BalanceRequest {
                members: ["account-a", "account-b", "account-c", "account-d"].into_iter()
                    .map(|puuid| LobbyMemberQuery { puuid: puuid.into(), ..Default::default() }).collect(),
                run_id: run.id,
                roster_revision: run.roster_revision,
                ..Default::default()
            })?;
            assert!(balance.plans.iter().all(|plan| plan.repeat_cost == 0));
            assert!(balance.plans.iter().all(|plan| plan.blue.mean_score == 1550.0));
            Ok(())
        }).await
    }

    #[test]
    fn repeated_guest_search_scales_linearly_and_shares_the_lookup_with_the_page() {
        use rusqlite::StatementStatus::{Sort, VmStep};
        let db = test_db();
        db.execute_batch(
            "INSERT INTO rating_rule_versions VALUES('rule','{}',0);
            INSERT INTO rating_runs(id,rule_version,input_revision,created_at,status,kind,reason)
                VALUES('run','rule',1,0,'published','test','test');",
        )
        .unwrap();
        // 偶数局为本人，奇数局为同一访客借号。没有任何 rating_subjects 快照。
        let mut previous = 0;
        for size in [250, 500, 1000] {
            db.execute_batch(&format!("
                WITH RECURSIVE games(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM games WHERE n<{size})
                INSERT OR IGNORE INTO matches(platform_id,game_id,game_creation_ms,game_duration,
                    game_mode,game_type,queue_id,map_id,created_at,raw_detail_json)
                SELECT 'CN',n,n,0,'KIWI','CUSTOM_GAME',0,0,0,
                    json_object('gameCreationMs',n,'participants',json_array(json_object(
                        'participantId',1,'puuid',iif(n%2=0,'visitor','lender'),
                        'gameName',iif(n%2=0,'Visitor','Lender'),'tagLine','42')))
                FROM games;
                INSERT OR IGNORE INTO match_participants
                    SELECT 'CN',game_id,1,iif(game_id%2=0,'visitor','lender'),NULL,100,1,1,0,0,0,0,0 FROM matches;
                INSERT OR IGNORE INTO match_identity_overrides
                    SELECT 'CN',game_id,1,'guest:visitor' FROM matches WHERE game_id%2=1;
                INSERT OR IGNORE INTO match_revisions SELECT game_id,'CN',game_id,raw_detail_json,0,1 FROM matches;
                INSERT OR IGNORE INTO match_decisions SELECT 'run','CN',game_id,game_id,'{{}}',NULL,0,'{{}}',0 FROM matches;
            ")).unwrap();
            let mut stmt = db.prepare(&custom_sql(true)).unwrap();
            let total = stmt
                .query_row(
                    params![
                        "run",
                        None::<String>,
                        0,
                        "nomatch",
                        1,
                        0,
                        WHITESPACE,
                        None::<i64>
                    ],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap();
            assert_eq!(total, 0);
            // 以 SQLite 虚拟机指令数而非墙钟时间判断增长，避免不同 CI 机器速度的影响。
            let steps = stmt.reset_status(VmStep);
            let sorts = stmt.reset_status(Sort);
            eprintln!("{size} 场：{steps} 条指令，{sorts} 次排序");
            assert!(
                previous == 0 || steps < previous * 3,
                "{previous} -> {steps}"
            );
            assert!(sorts <= 2);
            previous = steps;
            let (count, names) = stmt
                .query_row(
                    params![
                        "run",
                        None::<String>,
                        0,
                        "visitor#42",
                        1,
                        1,
                        WHITESPACE,
                        None::<i64>
                    ],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(3)?)),
                )
                .unwrap();
            assert_eq!(count, size);
            assert_eq!(names, r#"{"1":"Visitor#42"}"#);
            assert!(stmt.get_status(Sort) <= 2);
            // 首条是未纠正的本人战报，浏览这一页无需解析其他对局的纠正名称。
            let mut browse = db.prepare(&custom_sql(false)).unwrap();
            let names = browse
                .query_row(
                    params!["run", None::<String>, 0, "", 1, 0, WHITESPACE, None::<i64>],
                    |r| r.get::<_, String>(3),
                )
                .unwrap();
            assert_eq!(names, r#"{"1":"Visitor"}"#);
            assert!(browse.get_status(Sort) <= 1);
        }
    }
}
