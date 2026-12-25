use crate::error::{ApiError, Result};
use rusqlite::{params, Connection, OptionalExtension, Params, Row};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
use zhenxin_core::*;

#[derive(Clone)]
pub struct Database(Arc<Mutex<Connection>>);

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(include_str!("../migrations/001_init.sql"))?;
        db.execute(
            "INSERT OR IGNORE INTO server_settings(key,value_json) VALUES('scoring',?1)",
            [serde_json::to_string(&ScoringConfig::default())?],
        )?;
        const STATS_SCHEMA_VERSION: &str = "2";
        let current_ver: Option<String> = db
            .query_row(
                "SELECT value_json FROM server_settings WHERE key='statsSchemaVersion'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if current_ver.as_deref() != Some(STATS_SCHEMA_VERSION) {
            let has_players: bool =
                db.query_row("SELECT EXISTS(SELECT 1 FROM players LIMIT 1)", [], |r| {
                    r.get(0)
                })?;
            if has_players {
                recompute_all(&db)?;
            }
            db.execute(
                "INSERT OR REPLACE INTO server_settings(key,value_json) VALUES('statsSchemaVersion',?1)",
                [STATS_SCHEMA_VERSION],
            )?;
        }
        Ok(Self(Arc::new(Mutex::new(db))))
    }

    // A mutation and its replay either commit together or roll back together.
    pub async fn run<T, F>(&self, operation: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let shared = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || {
            let mut db = shared.lock().map_err(|_| ApiError::Internal)?;
            let tx = db.transaction()?;
            let result = operation(&tx)?;
            tx.commit()?;
            Ok::<T, ApiError>(result)
        })
        .await
        .map_err(|_| ApiError::Internal)?
    }
}

pub(crate) fn sql_count(value: usize) -> Result<i64> {
    i64::try_from(value).map_err(|_| ApiError::Internal)
}

pub(crate) fn read_count(row: &Row<'_>, index: usize) -> rusqlite::Result<usize> {
    let value = row.get::<_, i64>(index)?;
    usize::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn rows<T>(
    db: &Connection,
    sql: &str,
    args: impl Params,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = db.prepare_cached(sql)?;
    let data = stmt
        .query_map(args, map)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(data)
}

pub fn scoring(db: &Connection) -> Result<ScoringConfig> {
    let json: String = db.query_row(
        "SELECT value_json FROM server_settings WHERE key='scoring'",
        [],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&json)?)
}

pub fn mapping(db: &Connection) -> Result<HashMap<String, String>> {
    Ok(
        rows(db, "SELECT puuid,player_id FROM player_accounts", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .into_iter()
        .collect(),
    )
}

pub fn player(db: &Connection, key: &str) -> Result<PlayerProfile> {
    let (mut profile, stats): (PlayerProfile, String) = db.query_row(
        "SELECT p.id,p.display_name,p.note,p.created_at,p.updated_at,r.mu,r.sigma,r.display_score,
         r.games_count,r.wins,r.losses,r.last_delta,r.stats_json FROM players p
         JOIN player_ratings r ON p.id=r.player_id WHERE p.id=?1 OR p.id=(SELECT player_id FROM player_accounts WHERE puuid=?1)
         ORDER BY p.id=?1 DESC LIMIT 1", [key], |r| {
            let games_count = read_count(r, 8)?;
            Ok((PlayerProfile {
                id: r.get(0)?, display_name: r.get(1)?, note: r.get(2)?, created_at: r.get(3)?, updated_at: r.get(4)?,
                rating: PlayerRating { mu: r.get(5)?, sigma: r.get(6)?, display_score: r.get(7)?,
                    confidence: confidence_of(games_count),
                    games_count,
                    wins: read_count(r, 9)?,
                    losses: read_count(r, 10)?,
                    last_delta: r.get(11)?,
                },
                ..Default::default()
            }, r.get(12)?))
        }).optional()?.ok_or(ApiError::Missing)?;
    profile.stats = serde_json::from_str(&stats)?;
    profile.accounts = rows(
        db,
        "SELECT puuid,platform_id,game_name,tag_line,is_primary,updated_at FROM player_accounts
        WHERE player_id=?1 ORDER BY is_primary DESC,puuid",
        [&profile.id],
        |r| {
            Ok(PlayerAccount {
                puuid: r.get(0)?,
                platform_id: r.get(1)?,
                game_name: r.get(2)?,
                tag_line: r.get(3)?,
                is_primary: r.get(4)?,
                updated_at: r.get(5)?,
            })
        },
    )?;
    Ok(profile)
}

pub fn roster(db: &Connection) -> Result<RosterResponse> {
    let players = rows::<String>(
        db,
        "SELECT id FROM players ORDER BY display_name",
        [],
        |r| r.get(0),
    )?
    .into_iter()
    .map(|id| player(db, &id))
    .collect::<Result<_>>()?;
    let (total_matches, valid_matches, updated_at) = db.query_row(
        "SELECT count(*),coalesce(sum(is_valid_custom),0),max(coalesce(max(created_at),0),
         coalesce((SELECT max(updated_at) FROM player_ratings),0),
         coalesce((SELECT value_json FROM server_settings WHERE key='updatedAt'),0)+0) FROM matches",
        [], |r| Ok((read_count(r, 0)?, read_count(r, 1)?, r.get(2)?)))?;
    Ok(RosterResponse {
        config: scoring(db)?,
        players,
        total_matches,
        valid_matches,
        updated_at,
    })
}

pub fn recompute_all(db: &Connection) -> Result<()> {
    let config = scoring(db)?;
    let accounts = mapping(db)?;
    let ids = rows::<String>(db, "SELECT id FROM players", [], |r| r.get(0))?;
    let games = rows(
        db,
        "SELECT raw_detail_json,manual_override FROM matches",
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<bool>>(1)?)),
    )?
    .into_iter()
    .map(|(raw, flag)| Ok((serde_json::from_str::<MatchIngestPayload>(&raw)?, flag)))
    .collect::<Result<Vec<_>>>()?;
    db.execute("UPDATE match_participants SET resolved_player_id=(SELECT player_id FROM player_accounts a WHERE a.puuid=match_participants.puuid)", [])?;
    let mut inputs = Vec::with_capacity(games.len());
    let mut update = db.prepare_cached("UPDATE matches SET matched_roster_count=?1,is_valid_custom=?2 WHERE platform_id=?3 AND game_id=?4")?;
    for (payload, flag) in &games {
        let e = evaluate_match(payload, &accounts, *flag, &config);
        update.execute(params![
            sql_count(e.matched_roster_count)?,
            e.is_valid_custom,
            payload.platform_id,
            payload.game_id
        ])?;
        inputs.push(ReplayMatchInput {
            payload,
            is_valid_custom: e.is_valid_custom,
        });
    }
    let output = replay_all_matches(&ids, &accounts, &inputs, &config);
    db.execute("DELETE FROM match_rating_deltas", [])?;
    db.execute("DELETE FROM player_ratings", [])?;
    let stamp = now();
    let mut save = db.prepare_cached("INSERT INTO player_ratings(player_id,mu,sigma,display_score,confidence,games_count,wins,losses,last_delta,stats_json,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)")?;
    for (id, r) in output.ratings {
        let confidence = serde_json::to_value(r.confidence)?;
        save.execute(params![
            id,
            r.mu,
            r.sigma,
            r.display_score,
            confidence.as_str().ok_or(ApiError::Internal)?,
            sql_count(r.games_count)?,
            sql_count(r.wins)?,
            sql_count(r.losses)?,
            r.last_delta,
            serde_json::to_string(&output.stats[&id])?,
            stamp
        ])?;
    }
    let mut delta = db.prepare_cached("INSERT INTO match_rating_deltas(platform_id,game_id,player_id,score_before,score_after,delta,mu_after,sigma_after)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")?;
    for d in output.deltas {
        delta.execute(params![
            d.platform_id,
            d.game_id,
            d.player_id,
            d.score_before,
            d.score_after,
            d.delta,
            d.mu_after,
            d.sigma_after
        ])?;
    }
    db.execute(
        "INSERT OR REPLACE INTO server_settings(key,value_json) VALUES('updatedAt',?1)",
        [stamp.to_string()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_roster_has_zero_counts_and_timestamp() -> Result<()> {
        let db = Database::open(Path::new(":memory:"))?;
        let result = db.run(roster).await?;
        assert_eq!(
            (
                result.total_matches,
                result.valid_matches,
                result.updated_at
            ),
            (0, 0, 0)
        );
        Ok(())
    }

    #[test]
    fn rejects_out_of_range_counts() -> Result<()> {
        let db = Connection::open_in_memory()?;
        assert!(matches!(
            db.query_row("SELECT -1", [], |r| read_count(r, 0)),
            Err(rusqlite::Error::IntegralValueOutOfRange(0, -1))
        ));
        #[cfg(target_pointer_width = "64")]
        assert!(sql_count(usize::MAX).is_err());
        Ok(())
    }
}
