//! 试算在只读快照之外运行。排队、完成和发布时都检查输入修订，防止旧结果覆盖新局。
use crate::{
    db::{self, active, now, Database},
    error::{ApiError, Result},
    publication::{self, Change, Snapshot, LEGACY},
    scoring::ReplayOutput,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use zhenxin_core::{RatingRuleVersion, RatingRun, RunDiff, ScoringConfig};

const RUN_SQL:&str="SELECT r.id,r.status,r.parent_id,r.rule_version,r.created_at,r.reason,r.error,r.id=p.active_run_id FROM rating_runs r CROSS JOIN rating_publications p";

fn parse_run(row: &Row<'_>) -> rusqlite::Result<RatingRun> {
    Ok(RatingRun {
        id: row.get(0)?,
        status: row.get(1)?,
        parent_id: row.get(2)?,
        rule_version: row.get(3)?,
        created_at: row.get(4)?,
        reason: row.get(5)?,
        error: row.get(6)?,
        active: row.get(7)?,
    })
}

pub fn list(db: &Connection) -> Result<Vec<RatingRun>> {
    db::rows(
        db,
        &format!("{RUN_SQL} ORDER BY r.created_at DESC,r.rowid DESC"),
        [],
        parse_run,
    )
}

pub fn get(db: &Connection, id: &str) -> Result<RatingRun> {
    db.query_row(&format!("{RUN_SQL} WHERE r.id=?1"), [id], parse_run)
        .optional()?
        .ok_or(ApiError::Missing)
}

pub fn diff(db: &Connection, id: &str) -> Result<RunDiff> {
    let json: Option<String> = db
        .query_row("SELECT diff_json FROM rating_runs WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or(ApiError::Missing)?;
    Ok(serde_json::from_str(&json.ok_or_else(|| {
        ApiError::Bad("此批次没有可预览的差异".into())
    })?)?)
}

pub fn rules(db: &Connection) -> Result<Vec<RatingRuleVersion>> {
    let current = active(db)?;
    db::rows(
        db,
        "SELECT id,config_json FROM rating_rule_versions ORDER BY created_at DESC,rowid DESC",
        [],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?
    .into_iter()
    .map(|(id, raw)| {
        Ok(RatingRuleVersion {
            active: current.rule == id,
            id,
            config: serde_json::from_str(&raw)?,
        })
    })
    .collect()
}

#[derive(Clone)]
struct Job {
    id: String,
    base: db::Publication,
    config: ScoringConfig,
    kind: &'static str,
    target: Option<String>,
}

impl Job {
    fn create(
        db: &Connection,
        kind: &'static str,
        config: ScoringConfig,
        reason: &str,
        target: Option<String>,
    ) -> Result<Self> {
        publication::check_reason(reason)?;
        let rule = publication::rule_id(db, &config)?;
        let base = active(db)?;
        let id = uuid::Uuid::new_v4().to_string();
        db.execute("INSERT INTO rating_runs(id,parent_id,rule_version,input_revision,created_at,status,kind,reason,rollback_target) VALUES(?1,?2,?3,?4,?5,'queued',?6,?7,?8)",
            params![id,base.id,rule,base.revision,now(),kind,reason,target])?;
        Ok(Self {
            id,
            base,
            config,
            kind,
            target,
        })
    }

    fn input(&self, db: &Connection) -> Result<Snapshot> {
        let restore = if self.kind == "restore" {
            self.target.as_deref()
        } else {
            None
        };
        publication::snapshot(db, self.config.clone(), self.kind == "manual", restore)
    }

    fn finish(&self, db: &Connection, input: &Snapshot, output: &ReplayOutput) -> Result<()> {
        let current = active(db)?;
        if current.id != self.base.id || current.revision != self.base.revision {
            db.execute(
                "UPDATE rating_runs SET status='stale',finished_at=?1 WHERE id=?2",
                params![now(), self.id],
            )?;
            return Ok(());
        }
        publication::store(db, &self.id, input, output, false)?;
        if matches!(self.kind, "automatic" | "rollback") {
            // 补录局未通过审核，不进重放，也不能丢掉登记命中、待审原因等正式信息。
            db.execute(
                "INSERT INTO match_decisions
                 SELECT ?1,d.platform_id,d.game_id,d.revision_id,d.decision_json,d.manual_override,
                        d.registered,d.overrides_json,0
                 FROM match_decisions d
                 JOIN rating_change_sets s ON s.change_key='history:'||d.platform_id||':'||d.game_id
                 WHERE d.run_id=?2 AND d.rated=0 AND s.published_run IS NULL",
                params![self.id, current.id],
            )?;
        }
        let changes = publication::comparison(db, &current.id, &self.id)?;
        db.execute(
            "UPDATE rating_runs SET status='ready',diff_json=?1,finished_at=?2 WHERE id=?3",
            params![serde_json::to_string(&changes)?, now(), self.id],
        )?;
        Ok(())
    }
}

/// 无新增战报、修订或未决草案时，可以复原目标的整份身份和资格快照。
/// 否则只回退规则，用最新已批准输入重算，既不删新局也不顺带发布草案。
fn rollback_job(db: &Connection, target: String, reason: &str) -> Result<Job> {
    let old = get(db, &target)?;
    if old.status != "published" || old.active {
        return Err(ApiError::Bad("只能回退到之前发布的批次".into()));
    }
    if old.rule_version == LEGACY {
        return Err(ApiError::Bad(
            "V1 是只读迁移基线，跨协议恢复须使用升级前的隔离备份".into(),
        ));
    }
    let added:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM match_revisions r WHERE r.active=1 AND NOT EXISTS(
        SELECT 1 FROM match_decisions d WHERE d.run_id=?1 AND d.platform_id=r.platform_id AND d.game_id=r.game_id AND d.revision_id=r.id))
        OR EXISTS(SELECT 1 FROM rating_change_sets WHERE published_run IS NULL)
        OR EXISTS(SELECT 1 FROM match_decisions d, json_each(d.decision_json,'$.reasonCodes') code
            WHERE d.run_id=?1 AND code.value='PENDING_HISTORY')
        OR EXISTS(SELECT 1 FROM roster_people p WHERE NOT EXISTS(
            SELECT 1 FROM rating_subjects s WHERE s.run_id=?1 AND s.subject_id=p.id AND s.is_member=1
            AND s.display_name=p.display_name AND s.note=p.note))
        OR EXISTS(SELECT 1 FROM roster_accounts a WHERE NOT EXISTS(
            SELECT 1 FROM subject_accounts old WHERE old.run_id=?1 AND old.puuid=a.puuid
            AND old.subject_id=a.player_id))",[&target],|r|r.get(0))?;
    let kind = if added { "rollback" } else { "restore" };
    let config = db::rule(db, &old.rule_version)?;
    Job::create(db, kind, config, reason, Some(target))
}

pub async fn queue(
    db: Database,
    reason: String,
    config: Option<ScoringConfig>,
    rollback: Option<String>,
) -> Result<RatingRun> {
    let (job, queued) = db
        .run(move |c| {
            let job = if let Some(id) = rollback {
                rollback_job(c, id, &reason)?
            } else {
                if let Some(cfg) = config {
                    cfg.validate().map_err(ApiError::Bad)?;
                    publication::stage(c, Change::Rules(cfg), "admin", &reason)?;
                }
                Job::create(
                    c,
                    "manual",
                    publication::candidate_config(c)?,
                    &reason,
                    None,
                )?
            };
            let queued = get(c, &job.id)?;
            db::audit(c, "admin", &format!("{}:{}", job.kind, job.id), &reason)?;
            Ok((job, queued))
        })
        .await?;
    tokio::spawn(async move {
        let id = job.id.clone();
        if let Err(error) = execute(&db, job).await {
            tracing::error!(%id,%error,"试算失败，保持原榜");
            let message = if let ApiError::Bad(msg) = error {
                msg
            } else {
                "试算失败，请核对数据和服务日志".into()
            };
            if let Err(log_error)=db.run(move|c| {
                c.execute("UPDATE rating_runs SET status='failed',error=?1,finished_at=?2 WHERE id=?3 AND status IN ('queued','running')",params![message,now(),id])?;
                Ok(())
            }).await {tracing::error!(%log_error,"批次状态写入失败");}
        }
    });
    Ok(queued)
}

async fn execute(db: &Database, job: Job) -> Result<()> {
    let id = job.id.clone();
    if !db
        .run(move |c| {
            Ok(c.execute(
                "UPDATE rating_runs SET status='running' WHERE id=?1 AND status='queued'",
                [id],
            )? == 1)
        })
        .await?
    {
        return Ok(());
    }
    let reader = job.clone();
    let input = db.read(move |c| reader.input(c)).await?;
    let (input, output) = tokio::task::spawn_blocking(move || {
        let output = input.compute();
        (input, output)
    })
    .await
    .map_err(|_| ApiError::Internal)?;
    db.run(move |c| job.finish(c, &input, &output)).await
}

pub fn publish(db: &Connection, id: &str, reason: &str) -> Result<RatingRun> {
    publication::activate(db, id, reason)?;
    get(db, id)
}

/// 上传与自动结算要么一起提交，要么可以原样重试。WAL 读连接在此期间仍可提供上一版榜单。
pub fn automatic(db: &Connection) -> Result<()> {
    let reason = "按开局顺序结算新战绩";
    let job = Job::create(db, "automatic", db::scoring(db)?, reason, None)?;
    let input = job.input(db)?;
    let output = input.compute();
    job.finish(db, &input, &output)?;
    publication::activate(db, &job.id, reason)
}
