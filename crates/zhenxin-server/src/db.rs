use crate::error::{ApiError, Result};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Params, Row, TransactionBehavior,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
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
        crate::publication::bootstrap(&tx)?;
        tx.execute("UPDATE rating_runs SET status='failed', error='服务重启，需重新试算', finished_at=?1 WHERE status IN ('queued','running')", [now()])?;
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

    pub async fn read<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.transact(self.reader.clone(), TransactionBehavior::Deferred, op)
            .await
    }

    pub async fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.transact(self.writer.clone(), TransactionBehavior::Immediate, op)
            .await
    }

    async fn transact<T: Send + 'static>(
        &self,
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
    let data=rows(db,"SELECT subject_id,display_name,note,created_at,updated_at,rating_json,stats_json FROM rating_subjects JOIN rating_snapshots USING(run_id,subject_id) WHERE run_id=?1 AND is_member=1 ORDER BY subject_id",[run],|r| {
        let id:String=r.get(0)?;
        let mut accounts=owners.remove(&id).unwrap_or_default();
        accounts.sort_by_key(|a|!a.is_primary);
        Ok((PlayerProfile{ accounts,id,display_name:r.get(1)?,note:r.get(2)?,created_at:r.get(3)?,updated_at:r.get(4)?,..Default::default() },r.get::<_,String>(5)?,r.get::<_,String>(6)?))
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

pub fn roster(db: &Connection) -> Result<RosterResponse> {
    let p = active(db)?;
    let mut players = profiles(db, &p.id)?;
    players.sort_by(|a, b| {
        a.rating
            .rank
            .unwrap_or(usize::MAX)
            .cmp(&b.rating.rank.unwrap_or(usize::MAX))
            .then_with(|| b.rating.mu.total_cmp(&a.rating.mu))
            .then_with(|| a.id.cmp(&b.id))
    });
    let pending_puuids = rows(
        db,
        "SELECT a.puuid FROM roster_accounts a
         WHERE NOT EXISTS (
             SELECT 1 FROM subject_accounts s WHERE s.run_id=?1 AND s.puuid=a.puuid
         )
         ORDER BY a.puuid",
        [&p.id],
        |r| r.get::<_, String>(0),
    )?;
    let (total_matches, valid_matches) = db.query_row(
        "SELECT count(*),coalesce(sum(is_valid_custom),0) FROM matches",
        [],
        |r| Ok((read_count(r, 0)?, read_count(r, 1)?)),
    )?;
    Ok(RosterResponse {
        config: rule(db, &p.rule)?,
        players,
        pending_puuids,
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
