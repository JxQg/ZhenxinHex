use crate::error::{ApiError, Result};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Params, Row, TransactionBehavior,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use zhenxin_core::*;

/// WAL 允许读请求在候选批次写入时继续读取上一份完整快照。
#[derive(Clone)]
pub struct Database {
    writer: Arc<Mutex<Connection>>,
    reader: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch(include_str!("../migrations/001_init.sql"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("../migrations/002_rating_v2.sql"))?;
        tx.execute_batch(include_str!("../migrations/003_client_accounts.sql"))?;
        tx.execute_batch(include_str!("../migrations/004_timeline_backfill.sql"))?;
        tx.execute_batch(include_str!("../migrations/005_seasons.sql"))?;
        tx.execute_batch(include_str!("../migrations/006_auto_recalculation.sql"))?;
        crate::publication::bootstrap(&tx)?;
        tx.execute("UPDATE rating_runs SET status='failed', error='服务重启，需重新试算', finished_at=?1 WHERE status IN ('queued','running')", [now()])?;
        tx.commit()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::seasons::advance(&tx, now())?;
        crate::recalculation::recover(&tx)?;
        tx.commit()?;
        let writer = Arc::new(Mutex::new(db));
        let reader = if path == Path::new(":memory:") {
            writer.clone()
        } else {
            Arc::new(Mutex::new(Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?))
        };
        Ok(Self { writer, reader })
    }

    pub(crate) fn schedule_seasons(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak_writer = Arc::downgrade(&self.writer);
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(writer) = weak_writer.upgrade() else {
                    break;
                };
                if let Err(error) = Self::transact(writer, TransactionBehavior::Immediate, |db| {
                    crate::seasons::advance(db, now())
                })
                .await
                {
                    tracing::warn!(%error, "赛季定时任务失败，将在下一次检查重试");
                }
            }
        });
    }

    pub(crate) fn schedule_recalculations(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let writer = Arc::downgrade(&self.writer);
        let reader = Arc::downgrade(&self.reader);
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(250));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let (Some(writer), Some(reader)) = (writer.upgrade(), reader.upgrade()) else {
                    break;
                };
                let db = Self { writer, reader };
                if let Err(error) = crate::recalculation::process_due(&db, now()).await {
                    tracing::warn!(%error, "自动重算队列检查失败，将在下次检查时重试");
                }
            }
        });
    }

    pub async fn read<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        Self::transact(self.reader.clone(), TransactionBehavior::Deferred, op).await
    }

    pub async fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        Self::transact(self.writer.clone(), TransactionBehavior::Immediate, op).await
    }

    async fn transact<T: Send + 'static>(
        shared: Arc<Mutex<Connection>>,
        behavior: TransactionBehavior,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        tokio::task::spawn_blocking(move || {
            let mut db = shared.lock().map_err(|_| ApiError::Internal)?;
            let tx = db.transaction_with_behavior(behavior)?;
            let result = op(&tx)?;
            tx.commit()?;
            Ok(result)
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

#[derive(Clone, Debug)]
pub struct Publication {
    pub id: String,
    pub rule: String,
    pub revision: i64,
    pub roster_revision: i64,
    pub updated: i64,
}

pub fn active(db: &Connection) -> Result<Publication> {
    Ok(db.query_row("SELECT active_run_id,rule_version,p.input_revision,roster_revision,updated_at FROM rating_publications p JOIN rating_runs r ON r.id=p.active_run_id",[],|r| Ok(Publication{id:r.get(0)?,rule:r.get(1)?,revision:r.get(2)?,roster_revision:r.get(3)?,updated:r.get(4)?}))?)
}

pub fn scoring(db: &Connection) -> Result<ScoringConfig> {
    rule(db, &active(db)?.rule)
}

pub fn rule(db: &Connection, version: &str) -> Result<ScoringConfig> {
    let json: String = db
        .query_row(
            "SELECT config_json FROM rating_rule_versions WHERE id=?1",
            [version],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(ApiError::Missing)?;
    Ok(serde_json::from_str(&json)?)
}

pub fn audit(db: &Connection, role: &str, action: &str, reason: &str) -> Result<()> {
    db.execute(
        "INSERT INTO admin_audit_log(created_at,role,action,reason) VALUES(?1,?2,?3,?4)",
        params![now(), role, action, reason],
    )?;
    Ok(())
}

pub fn role_name(role: AuthRole) -> &'static str {
    match role {
        AuthRole::Member => "member",
        AuthRole::Admin => "admin",
    }
}

/// 名单编辑区。未批准的身份变化不能用来解析正式对局。
pub fn editable_profiles(db: &Connection) -> Result<Vec<PlayerProfile>> {
    let mut owners = HashMap::<String, Vec<PlayerAccount>>::new();
    for (id,account) in rows(db,"SELECT player_id,puuid,platform_id,game_name,tag_line,is_primary,updated_at FROM roster_accounts ORDER BY is_primary DESC,puuid", [], |r|Ok((r.get::<_,String>(0)?,PlayerAccount{puuid:r.get(1)?,platform_id:r.get(2)?,game_name:r.get(3)?,tag_line:r.get(4)?,is_primary:r.get(5)?,updated_at:r.get(6)?})))? {
        owners.entry(id).or_default().push(account);
    }
    rows(
        db,
        "SELECT id,display_name,note,created_at,updated_at FROM roster_people ORDER BY id",
        [],
        |r| {
            let id: String = r.get(0)?;
            Ok(PlayerProfile {
                accounts: owners.remove(&id).unwrap_or_default(),
                id,
                display_name: r.get(1)?,
                note: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
                ..Default::default()
            })
        },
    )
}

pub fn profiles(db: &Connection, run: &str) -> Result<Vec<PlayerProfile>> {
    profiles_for(db, run, None)
}

fn profiles_for(db: &Connection, run: &str, season_id: Option<i64>) -> Result<Vec<PlayerProfile>> {
    let mut owners = HashMap::<String, Vec<PlayerAccount>>::new();
    for (id, json) in rows(
        db,
        "SELECT subject_id,account_json FROM subject_accounts WHERE run_id=?1 ORDER BY puuid",
        [run],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )? {
        owners
            .entry(id)
            .or_default()
            .push(serde_json::from_str(&json)?);
    }
    let (table, condition) = if season_id.is_some() {
        ("season_rating_snapshots", "AND season_id=?2")
    } else {
        ("rating_snapshots", "AND ?2 IS NULL")
    };
    let sql = format!("SELECT subject_id,display_name,note,created_at,updated_at,rating_json,stats_json FROM rating_subjects JOIN {table} USING(run_id,subject_id) WHERE run_id=?1 AND is_member=1 {condition} ORDER BY subject_id");
    let data = rows(db, &sql, params![run, season_id], |r| {
        let id: String = r.get(0)?;
        let mut accounts = owners.remove(&id).unwrap_or_default();
        accounts.sort_by_key(|a| !a.is_primary);
        Ok((
            PlayerProfile {
                accounts,
                id,
                display_name: r.get(1)?,
                note: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
                ..Default::default()
            },
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    data.into_iter()
        .map(|(mut p, r, s)| {
            p.rating = serde_json::from_str(&r)?;
            p.stats = serde_json::from_str(&s)?;
            Ok(p)
        })
        .collect()
}

pub fn player(db: &Connection, key: &str) -> Result<PlayerProfile> {
    profiles(db, &active(db)?.id)?
        .into_iter()
        .find(|p| p.id == key || p.accounts.iter().any(|a| a.puuid == key))
        .ok_or(ApiError::Missing)
}

pub(crate) fn player_for(
    db: &Connection,
    current: &Publication,
    key: &str,
    season_id: Option<i64>,
) -> Result<PlayerProfile> {
    let mut profile = profiles(db, &current.id)?
        .into_iter()
        .find(|p| p.id == key || p.accounts.iter().any(|a| a.puuid == key))
        .ok_or(ApiError::Missing)?;
    match season_id {
        None => {}
        Some(0) => {
            // 预赛季只展示战报，不把当前能力或统计作为历史默认值。
            profile.rating = PlayerRating::default();
            profile.stats = PlayerStats::default();
        }
        Some(id) => {
            let result = db
                .query_row(
                    "SELECT rating_json,stats_json FROM season_rating_snapshots
                 WHERE run_id=?1 AND season_id=?2 AND subject_id=?3",
                    params![current.id, id, profile.id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?;
            if let Some((rating, stats)) = result {
                profile.rating = serde_json::from_str(&rating)?;
                profile.stats = serde_json::from_str(&stats)?;
            } else {
                profile.rating = crate::scoring::initial(&rule(db, &current.rule)?);
                profile.stats = PlayerStats::default();
            }
        }
    }
    Ok(profile)
}

pub fn roster(db: &Connection) -> Result<RosterResponse> {
    roster_for(db, None)
}

pub fn standings(db: &Connection, id: i64) -> Result<RosterResponse> {
    if id <= 0 {
        return Err(ApiError::Bad("仅正式赛季提供排行榜".into()));
    }
    roster_for(db, Some(id))
}

fn roster_for(db: &Connection, requested: Option<i64>) -> Result<RosterResponse> {
    let p = active(db)?;
    let seasons = crate::seasons::summaries(db, &p.id)?;
    let season_id = crate::seasons::scope(db, &p.id, requested)?;
    let season = season_id.and_then(|id| seasons.iter().find(|s| s.season.id == id));
    let mut players = profiles_for(db, &p.id, requested.and(season_id))?;
    let mut config = rule(db, &p.rule)?;
    if let Some(season) = season {
        config.min_duration_secs = season.season.min_duration_secs;
    }
    if season_id == Some(0) {
        for player in &mut players {
            player.rating = crate::scoring::initial(&config);
            player.stats = PlayerStats::default();
        }
    }
    players.sort_by(|a, b| {
        a.rating
            .rank
            .unwrap_or(usize::MAX)
            .cmp(&b.rating.rank.unwrap_or(usize::MAX))
            .then_with(|| b.rating.mu.total_cmp(&a.rating.mu))
            .then_with(|| a.id.cmp(&b.id))
    });
    let additions = rows(
        db,
        "SELECT a.puuid,EXISTS(SELECT 1 FROM automatic_changes WHERE change_key='profile:'||a.player_id) FROM roster_accounts a
         WHERE NOT EXISTS (
             SELECT 1 FROM subject_accounts s WHERE s.run_id=?1 AND s.puuid=a.puuid
         )
         ORDER BY a.puuid",
        [&p.id],
        |r| Ok((r.get::<_, String>(0)?,r.get::<_,bool>(1)?)),
    )?;
    let (mut pending_puuids, mut recalculating_puuids) = (Vec::new(), Vec::new());
    for (puuid, automatic) in additions {
        if automatic {
            recalculating_puuids.push(puuid)
        } else {
            pending_puuids.push(puuid)
        }
    }
    let (total_matches, valid_matches) = if let Some(season) = season {
        (season.total_matches, season.rated_matches)
    } else {
        db.query_row(
            "SELECT count(*),coalesce(sum(is_valid_custom),0) FROM matches",
            [],
            |r| Ok((read_count(r, 0)?, read_count(r, 1)?)),
        )?
    };
    Ok(RosterResponse {
        auto_recalculation: Some(crate::recalculation::status(db)?.auto_recalculation),
        recalculating_puuids,
        config,
        seasons,
        season_id,
        players,
        pending_puuids,
        client_puuids: rows(
            db,
            "SELECT a.puuid FROM subject_accounts a JOIN client_accounts USING(puuid)
             WHERE a.run_id=?1 ORDER BY a.puuid",
            [&p.id],
            |r| r.get(0),
        )?,
        total_matches,
        valid_matches,
        updated_at: p.updated,
        run_id: p.id,
        rule_version: p.rule,
        roster_revision: p.roster_revision,
        api_version: API_VERSION,
    })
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
