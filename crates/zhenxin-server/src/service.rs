use crate::{
    db::*,
    error::{ApiError, Result},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use zhenxin_core::*;

fn required(s: &str) -> Result<&str> {
    if s.trim().is_empty() {
        Err(ApiError::Bad("名称、平台或账号不能为空".into()))
    } else {
        Ok(s.trim())
    }
}

fn changed(n: usize) -> Result<()> {
    if n == 0 {
        Err(ApiError::Missing)
    } else {
        Ok(())
    }
}

pub fn create(db: &Connection, req: CreatePlayerRequest) -> Result<PlayerProfile> {
    let id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO players(id,display_name,note,created_at,updated_at) VALUES(?1,?2,?3,?4,?4)",
        params![
            id,
            required(&req.display_name)?,
            req.note.unwrap_or_default(),
            now()
        ],
    )?;
    bind(
        db,
        &id,
        BindAccountRequest {
            puuid: req.puuid,
            platform_id: req.platform_id,
            game_name: req.game_name,
            tag_line: req.tag_line,
            is_primary: Some(true),
        },
    )
}

pub fn update(db: &Connection, id: &str, req: UpdatePlayerRequest) -> Result<PlayerProfile> {
    let name = req.display_name.as_deref().map(required).transpose()?;
    changed(db.execute("UPDATE players SET display_name=coalesce(?1,display_name),note=coalesce(?2,note),updated_at=?3 WHERE id=?4",
        params![name, req.note, now(), id])?)?;
    recompute_all(db)?;
    player(db, id)
}

pub fn delete_player(db: &Connection, id: &str) -> Result<()> {
    changed(db.execute("DELETE FROM players WHERE id=?1", [id])?)?;
    recompute_all(db)
}

pub fn bind(db: &Connection, id: &str, account: BindAccountRequest) -> Result<PlayerProfile> {
    changed(db.execute(
        "UPDATE players SET updated_at=?1 WHERE id=?2",
        params![now(), id],
    )?)?;
    let has_primary: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM player_accounts WHERE player_id=?1 AND is_primary=1)",
        [id],
        |r| r.get(0),
    )?;
    let primary = account.is_primary.unwrap_or(false) || !has_primary;
    if primary {
        db.execute("UPDATE player_accounts SET is_primary=0,updated_at=?1 WHERE player_id=?2 AND is_primary=1", params![now(), id])?;
    }
    db.execute("INSERT INTO player_accounts(puuid,player_id,platform_id,game_name,tag_line,is_primary,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7)", params![required(&account.puuid)?, id, required(&account.platform_id)?,
        account.game_name, account.tag_line, primary, now()])?;
    recompute_all(db)?;
    player(db, id)
}

pub fn unbind(db: &Connection, puuid: &str) -> Result<()> {
    let id: String = db
        .query_row(
            "DELETE FROM player_accounts WHERE puuid=?1 RETURNING player_id",
            [puuid],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(ApiError::Missing)?;
    db.execute("UPDATE player_accounts SET is_primary=1,updated_at=?1 WHERE puuid=(SELECT puuid FROM player_accounts
        WHERE player_id=?2 ORDER BY is_primary DESC,updated_at DESC,puuid LIMIT 1)", params![now(), id])?;
    db.execute(
        "UPDATE players SET updated_at=?1 WHERE id=?2",
        params![now(), id],
    )?;
    recompute_all(db)
}

fn is_augment_mode(game_mode: &str, queue_id: i32) -> bool {
    game_mode.eq_ignore_ascii_case("KIWI")
        || game_mode.eq_ignore_ascii_case("CHERRY")
        || matches!(queue_id, 1700 | 3270)
}

fn has_any_augment(match_data: &MatchIngestPayload) -> bool {
    match_data
        .participants
        .iter()
        .any(|p| p.augments.iter().any(|&id| id > 0))
}

fn needs_detail_backfill(raw_json: &str, game_mode: &str, queue_id: i32) -> bool {
    if !is_augment_mode(game_mode, queue_id) {
        return false;
    }
    let Ok(existing) = serde_json::from_str::<MatchIngestPayload>(raw_json) else {
        return false;
    };
    !has_any_augment(&existing)
}

fn merge_missing_detail_fields(
    existing: &mut MatchIngestPayload,
    incoming: &MatchIngestPayload,
) -> bool {
    let mut updated = false;
    for target in &mut existing.participants {
        let Some(src) = incoming
            .participants
            .iter()
            .find(|p| p.participant_id == target.participant_id)
        else {
            continue;
        };
        if target.champ_level <= 0 && src.champ_level > 0 {
            target.champ_level = src.champ_level;
            updated = true;
        }
        for slot in 0..target.augments.len() {
            if target.augments[slot] <= 0 && src.augments[slot] > 0 {
                target.augments[slot] = src.augments[slot];
                updated = true;
            }
        }
    }
    updated
}

pub fn known(db: &Connection, req: KnownIdsRequest) -> Result<KnownIdsResponse> {
    let mut stmt = db.prepare_cached(
        "SELECT game_mode, queue_id,
         CASE WHEN upper(game_mode) IN ('KIWI','CHERRY') OR queue_id IN (1700, 3270) THEN raw_detail_json ELSE '' END
         FROM matches WHERE platform_id=?1 AND game_id=?2",
    )?;
    let mut seen = HashSet::new();
    let mut known_game_ids = Vec::new();
    for id in req.game_ids {
        if !seen.insert(id) {
            continue;
        }
        let existing: Option<(String, i32, String)> = stmt
            .query_row(params![req.platform_id, id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((game_mode, queue_id, raw_json)) = existing {
            if !needs_detail_backfill(&raw_json, &game_mode, queue_id) {
                known_game_ids.push(id);
            }
        }
    }
    Ok(KnownIdsResponse { known_game_ids })
}

pub fn ingest(db: &Connection, req: IngestRequest) -> Result<IngestResponse> {
    let config = scoring(db)?;
    let accounts = mapping(db)?;
    let mut result = IngestResponse {
        received: req.matches.len(),
        ..Default::default()
    };
    let mut insert = db.prepare_cached("INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,game_type,
        queue_id,map_id,raw_detail_json,matched_roster_count,is_valid_custom,uploaded_by,created_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT(platform_id,game_id) DO NOTHING")?;
    let mut select_existing = db.prepare_cached(
        "SELECT raw_detail_json FROM matches WHERE platform_id=?1 AND game_id=?2",
    )?;
    let mut update_raw = db.prepare_cached(
        "UPDATE matches SET raw_detail_json=?1 WHERE platform_id=?2 AND game_id=?3",
    )?;
    let mut participant = db.prepare_cached("INSERT INTO match_participants(platform_id,game_id,participant_id,puuid,resolved_player_id,
        team_id,champion_id,win,kills,deaths,assists,gold_earned,damage_to_champions) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)")?;
    for g in req.matches {
        required(&g.platform_id)?;
        let e = evaluate_match(&g, &accounts, None, &config);
        if insert.execute(params![
            g.platform_id,
            g.game_id,
            g.game_creation_ms,
            g.game_duration,
            g.game_mode,
            g.game_type,
            g.queue_id,
            g.map_id,
            serde_json::to_string(&g)?,
            sql_count(e.matched_roster_count)?,
            e.is_valid_custom,
            req.uploaded_by,
            now()
        ])? == 0
        {
            let mut backfilled = false;
            if let Some(raw_json) = select_existing
                .query_row(params![g.platform_id, g.game_id], |r| r.get::<_, String>(0))
                .optional()?
            {
                if let Ok(mut existing) = serde_json::from_str::<MatchIngestPayload>(&raw_json) {
                    if merge_missing_detail_fields(&mut existing, &g) {
                        update_raw.execute(params![
                            serde_json::to_string(&existing)?,
                            g.platform_id,
                            g.game_id
                        ])?;
                        result.updated_existing += 1;
                        backfilled = true;
                    }
                }
            }
            if !backfilled {
                result.skipped_existing += 1;
            }
            continue;
        }
        for p in &g.participants {
            participant.execute(params![
                g.platform_id,
                g.game_id,
                p.participant_id,
                p.puuid,
                accounts.get(&p.puuid),
                p.team_id,
                p.champion_id,
                p.win,
                p.kills,
                p.deaths,
                p.assists,
                p.gold_earned,
                p.total_damage_to_champions
            ])?;
        }
        result.inserted += 1;
        result.valid_custom += usize::from(e.is_valid_custom);
    }
    if result.valid_custom > 0 {
        recompute_all(db)?;
        result.recomputed = true;
    }
    Ok(result)
}

pub fn set_config(db: &Connection, config: ScoringConfig) -> Result<ScoringConfig> {
    config.validate().map_err(ApiError::Bad)?;
    db.execute(
        "UPDATE server_settings SET value_json=?1 WHERE key='scoring'",
        [serde_json::to_string(&config)?],
    )?;
    recompute_all(db)?;
    Ok(config)
}

pub fn set_override(
    db: &Connection,
    platform: &str,
    game: i64,
    req: MatchOverrideRequest,
) -> Result<MatchDetailResponse> {
    changed(db.execute(
        "UPDATE matches SET manual_override=?1 WHERE platform_id=?2 AND game_id=?3",
        params![req.manual_override, platform, game],
    )?)?;
    recompute_all(db)?;
    detail(db, platform, game)
}

pub fn detail(db: &Connection, platform: &str, game: i64) -> Result<MatchDetailResponse> {
    let (raw, matched_roster_count, is_valid_custom, manual_override) = db.query_row(
        "SELECT raw_detail_json,matched_roster_count,is_valid_custom,manual_override FROM matches WHERE platform_id=?1 AND game_id=?2",
        params![platform, game], |r| Ok((r.get::<_, String>(0)?, read_count(r, 1)?, r.get(2)?, r.get(3)?))).optional()?.ok_or(ApiError::Missing)?;
    let match_data: MatchIngestPayload = serde_json::from_str(&raw)?;
    let mut deltas: HashMap<i32, _> = rows(db, "SELECT t.participant_id,t.puuid,p.id,p.display_name,d.score_before,d.score_after,d.delta
        FROM match_participants t LEFT JOIN players p ON p.id=t.resolved_player_id
        LEFT JOIN match_rating_deltas d ON d.platform_id=t.platform_id AND d.game_id=t.game_id AND d.player_id=p.id
        WHERE t.platform_id=?1 AND t.game_id=?2", params![platform,game], |r| {
        let player_id: Option<String> = r.get(2)?;
        Ok((r.get(0)?, ParticipantRatingDelta { puuid: r.get(1)?, is_roster_member: player_id.is_some(), player_id,
            display_name: r.get(3)?, score_before: r.get(4)?, score_after: r.get(5)?, delta: r.get(6)? }))
    })?.into_iter().collect();
    let deltas = match_data
        .participants
        .iter()
        .map(|p| deltas.remove(&p.participant_id).ok_or(ApiError::Internal))
        .collect::<Result<_>>()?;
    Ok(MatchDetailResponse {
        match_data,
        matched_roster_count,
        is_valid_custom,
        manual_override,
        deltas,
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RecordQuery {
    #[serde(alias = "championId")]
    pub champion_id: Option<i32>,
    pub page: Option<usize>,
    #[serde(alias = "pageSize")]
    pub page_size: Option<usize>,
}

pub fn record(db: &Connection, key: &str, query: RecordQuery) -> Result<PlayerRecordResponse> {
    let player = player(db, key)?;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let limit = sql_count(page_size)?;
    let offset = (page - 1)
        .checked_mul(page_size)
        .and_then(|n| i64::try_from(n).ok())
        .ok_or_else(|| ApiError::Bad("页码过大".into()))?;
    let total_matches = db.query_row(
        "SELECT count(*) FROM (SELECT DISTINCT platform_id,game_id FROM match_participants
        WHERE resolved_player_id=?1 AND (?2 IS NULL OR champion_id=?2))",
        params![player.id, query.champion_id],
        |r| read_count(r, 0),
    )?;
    let page_rows = rows(db, "SELECT m.raw_detail_json,min(t.participant_id),m.matched_roster_count,m.is_valid_custom,m.manual_override,d.delta,d.score_after
        FROM match_participants t JOIN matches m USING(platform_id,game_id)
        LEFT JOIN match_rating_deltas d ON d.platform_id=m.platform_id AND d.game_id=m.game_id AND d.player_id=t.resolved_player_id
        WHERE t.resolved_player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) GROUP BY m.platform_id,m.game_id
        ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT ?3 OFFSET ?4",
        params![player.id, query.champion_id, limit, offset],
        |r| Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i32>(1)?,
            read_count(r, 2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        )),
    )?;
    let mut matches = Vec::new();
    for (raw, pid, matched_roster_count, is_valid_custom, manual_override, delta, score_after) in
        page_rows
    {
        let g: MatchIngestPayload = serde_json::from_str(&raw)?;
        matches.push(PlayerMatchSummary {
            platform_id: g.platform_id,
            game_id: g.game_id,
            game_creation_ms: g.game_creation_ms,
            game_duration: g.game_duration,
            game_mode: g.game_mode,
            queue_id: g.queue_id,
            map_id: g.map_id,
            matched_roster_count,
            is_valid_custom,
            manual_override,
            my_participant: g
                .participants
                .into_iter()
                .find(|p| p.participant_id == pid)
                .ok_or(ApiError::Internal)?,
            delta,
            score_after,
        });
    }
    // History and recent samples are based on rated games, independent of the visible page.
    let entries = rows(db, "SELECT m.platform_id,m.game_id,m.game_creation_ms,t.champion_id,t.win,t.kills,t.deaths,t.assists,
        d.score_before,d.score_after,d.delta,m.matched_roster_count FROM match_rating_deltas d JOIN matches m USING(platform_id,game_id)
        JOIN match_participants t ON t.platform_id=m.platform_id AND t.game_id=m.game_id AND t.resolved_player_id=d.player_id
        WHERE d.player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC",
        params![player.id,query.champion_id], |r| Ok(RatingEntry {
            platform_id: r.get(0)?, game_id: r.get(1)?, game_creation_ms: r.get(2)?, champion_id: r.get(3)?, win: r.get(4)?,
            kills: r.get(5)?, deaths: r.get(6)?, assists: r.get(7)?, score_before: r.get(8)?, score_after: r.get(9)?,
            delta: r.get(10)?, matched_roster_count: read_count(r, 11)?,
        }))?;
    let recent = rows(db, "SELECT m.raw_detail_json,t.participant_id FROM match_rating_deltas d JOIN matches m USING(platform_id,game_id)
        JOIN match_participants t ON t.platform_id=m.platform_id AND t.game_id=m.game_id AND t.resolved_player_id=d.player_id
        WHERE d.player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT CASE WHEN ?2 IS NULL THEN 100 ELSE -1 END",
        params![player.id, query.champion_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i32>(1)?)))?
        .into_iter().map(|(json, pid)| Ok((serde_json::from_str::<MatchIngestPayload>(&json)?, pid))).collect::<Result<Vec<_>>>()?;
    let mut samples = Vec::new();
    for limit in [0, 100, 50, 20] {
        let stats = if limit == 0 && query.champion_id.is_none() {
            player.stats.clone()
        } else {
            aggregate_stats(
                recent
                    .iter()
                    .take(if limit == 0 { recent.len() } else { limit })
                    .filter_map(|(g, pid)| {
                        g.participants
                            .iter()
                            .find(|p| p.participant_id == *pid)
                            .map(|p| (g, p))
                    }),
            )
        };
        samples.push(StatsSample { limit, stats });
    }
    let champion_counts = rows(
        db,
        "SELECT champion_id, count(*) AS cnt FROM (SELECT DISTINCT platform_id, game_id, champion_id FROM match_participants WHERE resolved_player_id=?1 AND champion_id>0) GROUP BY champion_id ORDER BY cnt DESC, champion_id ASC",
        [player.id.as_str()],
        |r| {
            Ok(ChampionCount {
                champion_id: r.get(0)?,
                count: read_count(r, 1)?,
            })
        },
    )?;
    Ok(PlayerRecordResponse {
        player,
        entries,
        samples,
        matches,
        champion_counts,
        total_matches,
        page,
        page_size,
    })
}

pub fn resolve(db: &Connection, req: LobbyResolveRequest) -> Result<LobbyResolveResponse> {
    let config = scoring(db)?;
    let accounts = mapping(db)?;
    let mut members = Vec::new();
    for m in req.members {
        let profile = accounts
            .get(&m.puuid)
            .map(|id| player(db, id))
            .transpose()?;
        let mut label = if m.tag_line.is_empty() {
            m.game_name
        } else {
            format!("{}#{}", m.game_name, m.tag_line)
        };
        if label.is_empty() {
            if let Some(a) = profile
                .as_ref()
                .and_then(|p| p.accounts.iter().find(|a| a.puuid == m.puuid))
            {
                label = format!("{}#{}", a.game_name, a.tag_line);
            }
        }
        let r = profile
            .as_ref()
            .map_or_else(|| initial_rating(&config), |p| p.rating.clone());
        let display_name = profile
            .as_ref()
            .map_or_else(|| label.clone(), |p| p.display_name.clone());
        members.push(ResolvedLobbyMember {
            puuid: m.puuid,
            is_roster_member: profile.is_some(),
            player_id: profile.map(|p| p.id),
            display_name,
            account_label: label,
            score: r.display_score,
            mu: r.mu,
            sigma: r.sigma,
            confidence: r.confidence,
            games_count: r.games_count,
        });
    }
    Ok(LobbyResolveResponse {
        members,
        display_base: config.display_base,
    })
}
