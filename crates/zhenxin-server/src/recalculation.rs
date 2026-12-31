//! 持久化的合并队列。写事务只负责领取、校验和原子发布，重放不持有数据库连接。
use crate::{
    db::{self, active, now, Database},
    error::{ApiError, Result},
    publication::{self, Change, GameKey, LEGACY},
    rating_jobs, seasons,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use zhenxin_core::{AutoRecalculation, RatingStatusResponse};

mod backlog;
pub(crate) mod profiles;
#[cfg(test)]
mod tests;

pub(crate) fn recover(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE auto_recalculations SET status='queued',due_at=?1 WHERE status='running'",
        [now()],
    )?;
    if db.execute(
        "INSERT OR IGNORE INTO auto_recalculation_migrations VALUES(6,?1)",
        [now()],
    )? == 1
        && active(db)?.rule != LEGACY
    {
        backlog::migrate(db)?;
    }
    Ok(())
}

pub fn status(db: &Connection) -> Result<RatingStatusResponse> {
    let current = active(db)?;
    let mut task = db
        .query_row(
            "SELECT task_id,status,failures,error,
            (SELECT count(*) FROM automatic_changes WHERE source!='conflict')
         FROM auto_recalculations WHERE finished_at IS NULL",
            [],
            |r| {
                Ok(AutoRecalculation {
                    task_id: r.get(0)?,
                    status: r.get(1)?,
                    failures: db::read_count(r, 2)?,
                    error: r.get(3)?,
                    pending_count: db::read_count(r, 4)?,
                    last_success_at: None,
                })
            },
        )
        .optional()?
        .unwrap_or_else(|| AutoRecalculation {
            status: "idle".into(),
            ..Default::default()
        });
    task.last_success_at = db.query_row(
        "SELECT max(finished_at) FROM auto_recalculations WHERE status='published'",
        [],
        |r| r.get(0),
    )?;
    Ok(RatingStatusResponse {
        run_id: current.id,
        roster_revision: current.roster_revision,
        auto_recalculation: task,
    })
}

pub(crate) fn busy(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM auto_recalculations WHERE finished_at IS NULL)",
        [],
        |r| r.get(0),
    )?)
}

pub(crate) fn require_idle(db: &Connection) -> Result<()> {
    if busy(db)? {
        return Err(ApiError::ConflictMsg(
            "请等待自动重算完成后再试算或发布；失败时请先重试".into(),
        ));
    }
    Ok(())
}

pub(crate) fn authorized(db: &Connection, key: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM automatic_changes WHERE change_key=?1)",
        [key],
        |r| r.get(0),
    )?)
}

pub(crate) fn game_pending(db: &Connection, platform: &str, game: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM automatic_changes WHERE change_key IN
            ('history:'||?1||':'||?2,'revision:'||?1||':'||?2,'decision:'||?1||':'||?2))
         OR (NOT EXISTS(SELECT 1 FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND resolved_at IS NULL)
             AND EXISTS(SELECT 1 FROM automatic_changes c JOIN roster_accounts a ON c.change_key='profile:'||a.player_id
                JOIN match_participants t ON t.platform_id=?1 AND t.game_id=?2 AND t.puuid=a.puuid
                JOIN matches m ON m.platform_id=t.platform_id AND m.game_id=t.game_id
                WHERE upper(m.game_mode)='KIWI' AND m.queue_id=3270 AND m.manual_override IS NOT 0
                AND NOT EXISTS(SELECT 1 FROM subject_accounts s JOIN rating_publications p ON s.run_id=p.active_run_id
                    WHERE s.puuid=a.puuid)))",
        params![platform,game],
        |r| r.get(0),
    )?)
}

/// 同一 change_key 的手工覆盖不能复用旧授权。撤回后再次授权仍可合并到原任务。
pub(crate) fn detach(db: &Connection, key: &str) -> Result<()> {
    db.execute(
        "DELETE FROM auto_recalculation_items WHERE (task_id,change_id) IN
        (SELECT task_id,id FROM automatic_changes WHERE change_key=?1)",
        [key],
    )?;
    Ok(())
}

pub(crate) fn enqueue(db: &Connection, key: &str, source: &str, urgent: bool) -> Result<()> {
    let at = now();
    db.execute(
        "INSERT INTO auto_recalculations(task_id,status,created_at,due_at,input_revision)
        SELECT ?1,'queued',?2,?2+2000,input_revision FROM rating_publications
        WHERE NOT EXISTS(SELECT 1 FROM auto_recalculations WHERE finished_at IS NULL)",
        params![uuid::Uuid::new_v4().to_string(), at],
    )?;
    if db.execute(
        "INSERT INTO auto_recalculation_items(task_id,change_id,source)
        SELECT t.task_id,c.id,?2 FROM auto_recalculations t CROSS JOIN rating_change_sets c
        WHERE t.finished_at IS NULL AND c.published_run IS NULL AND c.change_key=?1
        ON CONFLICT(task_id,change_id) DO UPDATE SET source=excluded.source",
        params![key, source],
    )? != 1
    {
        return Err(ApiError::Internal);
    }
    db.execute("UPDATE auto_recalculations SET input_revision=(SELECT input_revision FROM rating_publications),
        due_at=CASE WHEN ?2 THEN ?1 WHEN due_at<=?1 THEN due_at ELSE min(created_at+10000,?1+2000) END
        WHERE status='queued'",params![at,urgent])?;
    Ok(())
}

pub(crate) fn retry(db: &Connection, task: &str) -> Result<RatingStatusResponse> {
    if db.execute(
        "UPDATE auto_recalculations SET status='queued', failures=0,error=NULL,due_at=?1
        WHERE task_id=?2 AND status='failed'",
        params![now(), task],
    )? != 1
    {
        return Err(ApiError::ConflictMsg(
            "任务已更新或尚未进入失败状态，请刷新".into(),
        ));
    }
    db::audit(db, "admin", "recalculation:retry", "重试自动重算")?;
    status(db)
}

#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) profiles: HashSet<String>,
    pub(crate) keys: HashSet<String>,
    pub(crate) games: HashSet<GameKey>,
    changes: Vec<i64>,
    conflicts: Vec<(GameKey, i64)>,
}

impl Selection {
    fn load(db: &Connection, run: &str, task: &str) -> Result<Self> {
        let mut selection = Self::default();
        let candidates = db::rows(
            db,
            "SELECT id,change_key,change_json,source FROM automatic_changes WHERE task_id=?1 ORDER BY id",
            [task],
            |r| Ok((
                r.get::<_,i64>(0)?,
                r.get::<_,String>(1)?,
                r.get::<_,String>(2)?,
                r.get::<_,String>(3)?,
            )),
        )?;
        let mut additions = Vec::new();
        for (id, key, json, source) in candidates {
            let change: Change = serde_json::from_str(&json)?;
            if key != change.key() {
                return Err(ApiError::Internal);
            }
            match change {
                Change::Profile(profile) if matches!(source.as_str(), "enrollment" | "upgrade") => {
                    additions.push((id, profile));
                    continue;
                }
                Change::Revision(game, _) if matches!(source.as_str(), "evidence" | "upgrade") => {
                    selection.games.insert(game);
                }
                Change::History(game)
                    if matches!(
                        source.as_str(),
                        "history" | "sequential" | "upgrade" | "review"
                    ) =>
                {
                    selection.games.insert(game);
                }
                Change::Decision(game, _) if source == "review" => {
                    selection.games.insert(game);
                }
                Change::ConflictReview(game, Some(last)) if source == "conflict" => {
                    selection.conflicts.push((game, last))
                }
                _ => return Err(ApiError::Internal),
            }
            selection.keys.insert(key);
            selection.changes.push(id);
        }
        // 等待期间补报可能暴露新的撞号。此时只把该成员留给人工，不阻塞其余输入。
        if !additions.is_empty() {
            let ids = additions.iter().map(|(_, id)| id.clone()).collect();
            selection.profiles = profiles::eligible_ids(db, run, &ids)?;
            for (id, profile) in additions {
                if selection.profiles.contains(&profile) {
                    selection.changes.push(id);
                }
            }
        }
        Ok(selection)
    }

    fn finish(&self, db: &Connection, run: &str) -> Result<()> {
        for ((p, g), last) in &self.conflicts {
            db.execute("UPDATE ingest_conflicts SET resolved_at=?1 WHERE platform_id=?2 AND game_id=?3 AND id<=?4 AND resolved_at IS NULL",params![now(),p,g,last])?;
        }
        let mut stmt = db.prepare_cached(
            "UPDATE rating_change_sets SET published_run=?1 WHERE id=?2 AND published_run IS NULL",
        )?;
        for id in &self.changes {
            if stmt.execute(params![run, id])? != 1 {
                return Err(ApiError::Conflict);
            }
        }
        Ok(())
    }
}

async fn replay(db: &Database, task: String) -> Result<()> {
    let id = task.clone();
    let (base, selected, input) = db
        .read(move |c| {
            let base = active(c)?;
            if base.rule == LEGACY {
                return Err(ApiError::Conflict);
            }
            let selected = Selection::load(c, &base.id, &id)?;
            let input = if selected.changes.is_empty() {
                None
            } else {
                Some(publication::automatic_snapshot(c, &selected)?)
            };
            Ok((base, selected, input))
        })
        .await?;
    let result = tokio::task::spawn_blocking(move || {
        input.map(|input| {
            let output = input.compute();
            (input, output)
        })
    })
    .await
    .map_err(|_| ApiError::Internal)?;
    db.run(move |c| publish(c, &task, &base, &selected, result))
        .await
}

fn publish(
    db: &Connection,
    task: &str,
    base: &db::Publication,
    selected: &Selection,
    result: Option<(publication::Snapshot, crate::scoring::ReplayOutput)>,
) -> Result<()> {
    let revision: Option<i64> = db
        .query_row(
            "SELECT input_revision FROM auto_recalculations WHERE task_id=?1 AND status='running'",
            [task],
            |r| r.get(0),
        )
        .optional()?;
    let Some(revision) = revision else {
        return Ok(());
    };
    seasons::advance(db, now())?;
    let current = active(db)?;
    if revision != base.revision
        || current.id != base.id
        || current.revision != base.revision
        || current.roster_revision != base.roster_revision
    {
        db.execute(
            "UPDATE auto_recalculations SET status='queued',due_at=?1,input_revision=?2 WHERE task_id=?3",
            params![now(),current.revision,task],
        )?;
        return Ok(());
    }
    if let Some((input, output)) = result {
        let run = rating_jobs::publish_recalculation(
            db,
            &input,
            &output,
            "历史战绩、名单或单局审核自动重算",
        )?;
        selected.finish(db, &run)?;
        db.execute(
            "UPDATE auto_recalculations SET status='published',finished_at=?1,published_run=?2,error=NULL WHERE task_id=?3",
            params![now(),run,task],
        )?;
    } else {
        db.execute(
            "UPDATE auto_recalculations SET status='cancelled',finished_at=?1 WHERE task_id=?2",
            params![now(), task],
        )?;
    }
    Ok(())
}

fn claim(db: &Connection, at: i64) -> Result<Option<String>> {
    Ok(db.query_row(
        "UPDATE auto_recalculations SET status='running',input_revision=(SELECT input_revision FROM rating_publications)
         WHERE finished_at IS NULL AND status IN ('queued','retrying') AND due_at<=?1 RETURNING task_id",
        [at],|r|r.get(0),
    ).optional()?)
}

/// 由单进程调度器调用，也允许隔离演练推进队列时间，绝不用该时间推进赛季。
pub async fn process_due(db: &Database, at: i64) -> Result<bool> {
    let task = db.run(move |c| claim(c, at)).await?;
    let Some(task) = task else { return Ok(false) };
    if let Err(error) = replay(db, task.clone()).await {
        let reason = match error {
            ApiError::Sql(_) => "数据库读写失败，原榜未变",
            ApiError::Json(_) => "战报或配置无法解析，原榜未变",
            ApiError::Bad(_) | ApiError::Conflict | ApiError::ConflictMsg(_) => {
                "评分输入或发布校验失败，原榜未变"
            }
            _ => "自动重算失败，原榜未变",
        };
        tracing::warn!(%task, reason, "自动重算未发布");
        db.run(move |c| {
            c.execute("UPDATE auto_recalculations SET status=CASE WHEN failures>=3 THEN 'failed' ELSE 'retrying' END,
                due_at=?1+CASE failures WHEN 0 THEN 5000 WHEN 1 THEN 15000 ELSE 60000 END,
                failures=failures+1,error=?2 WHERE task_id=?3 AND status='running'",params![now().max(at),reason,task])?;
            Ok(())
        }).await?;
    }
    Ok(true)
}
