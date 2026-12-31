//! 赛季计划随评分批次保存，预览只写候选。调度和管理员操作共用同一写事务。
use crate::{
    db::{self, active, now},
    error::{ApiError, Result},
    publication, rating_jobs, scoring,
};
use rusqlite::{params, Connection};
use serde::Deserialize;
use zhenxin_core::{
    MatchIngestPayload, RatingAlgorithm, RatingRun, Season, SeasonProjection, SeasonSummary,
    RATING_PROTOCOL, SEASON_PROTOCOL,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeasonRequest {
    pub run_id: String,
    pub reason: String,
    pub rating_protocol: u32,
    pub season_protocol: u32,
    pub start_ms: Option<i64>,
    // PATCH 遗漏字段不等于主动传 null 取消预定；手动结束不接收此字段。
    #[serde(default, deserialize_with = "explicit_end")]
    pub end_ms: Option<Option<i64>>,
}

fn explicit_end<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(d).map(Some)
}

fn available(db: &Connection) -> Result<bool> {
    // 离线审计仍支持迁移 002 的只读副本，不能在读取时补建表。
    Ok(db.table_exists(None, "rating_run_seasons")?)
}

pub fn load(db: &Connection, run: &str) -> Result<Vec<Season>> {
    if !available(db)? {
        return Ok(Vec::new());
    }
    db::rows(
        db,
        "SELECT season_id,start_ms,end_ms,scheduled_end_ms,min_duration_secs
        FROM rating_run_seasons WHERE run_id=?1 ORDER BY season_id",
        [run],
        |r| {
            Ok(Season {
                id: r.get(0)?,
                start_ms: r.get(1)?,
                end_ms: r.get(2)?,
                scheduled_end_ms: r.get(3)?,
                min_duration_secs: r.get(4)?,
            })
        },
    )
}

pub fn scope(db: &Connection, run: &str, requested: Option<i64>) -> Result<Option<i64>> {
    let seasons = load(db, run)?;
    match requested {
        None => Ok(seasons.last().map(|s| s.id)),
        Some(id) if seasons.iter().any(|s| s.id == id) => Ok(Some(id)),
        _ => Err(ApiError::Bad("赛季不存在".into())),
    }
}

pub fn summaries(db: &Connection, run: &str) -> Result<Vec<SeasonSummary>> {
    let mut result = Vec::new();
    for season in load(db, run)? {
        let (updated_at, reason) = db.query_row(
            "SELECT updated_at,reason FROM rating_run_seasons WHERE run_id=?1 AND season_id=?2",
            params![run, season.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (total_matches, rated_matches) = db.query_row(
            "SELECT count(*),coalesce(sum(d.rated),0) FROM match_season_assignments a
             JOIN match_decisions d USING(run_id,platform_id,game_id)
             WHERE a.run_id=?1 AND a.season_id=?2",
            params![run, season.id],
            |r| Ok((db::read_count(r, 0)?, db::read_count(r, 1)?)),
        )?;
        let (players, ranked) = db.query_row(
            "SELECT count(*),count(json_extract(rating_json,'$.rank')) FROM season_rating_snapshots
             WHERE run_id=?1 AND season_id=?2 AND json_extract(rating_json,'$.gamesCount')>0",
            params![run, season.id],
            |r| Ok((db::read_count(r, 0)?, db::read_count(r, 1)?)),
        )?;
        result.push(SeasonSummary {
            season,
            total_matches,
            rated_matches,
            players,
            ranked,
            updated_at,
            reason,
        });
    }
    Ok(result)
}

pub fn projection(db: &Connection, id: i64) -> Result<Vec<SeasonProjection>> {
    let run = active(db)?.id;
    if id <= 0 || scope(db, &run, None)? != Some(id) {
        return Err(ApiError::Conflict);
    }
    Ok(db::roster(db)?
        .players
        .into_iter()
        .map(|p| SeasonProjection {
            display_name: p.display_name,
            final_score: p.rating.display_score,
            opening_score: scoring::opening_score(&p.id, &p.rating),
            games: p.rating.games_count,
            rank: p.rating.rank,
        })
        .collect())
}

fn check_plan(plan: &[Season]) -> Result<()> {
    for (idx, s) in plan.iter().enumerate() {
        if s.id != idx as i64
            || (idx == 0 && (s.start_ms != 0 || s.end_ms.is_none()))
            || s.end_ms.is_some_and(|end| end <= s.start_ms)
            || plan
                .get(idx + 1)
                .is_some_and(|next| s.end_ms != Some(next.start_ms))
            || s.scheduled_end_ms
                .is_some_and(|end| idx != 0 || plan.len() != 1 || Some(end) <= s.end_ms)
            || !(420..=86400).contains(&s.min_duration_secs)
        {
            return Err(ApiError::Bad("赛季计划不连续或参数无效".into()));
        }
    }
    Ok(())
}

pub(crate) fn store_schedule(db: &Connection, run: &str, plan: &[Season]) -> Result<()> {
    check_plan(plan)?;
    for s in plan {
        db.execute(
            "INSERT INTO rating_run_seasons
            (run_id,season_id,start_ms,end_ms,scheduled_end_ms,min_duration_secs,updated_at,reason)
            VALUES(?1,?2,?3,?4,?5,?6,?7,'赛季初始化')",
            params![
                run,
                s.id,
                s.start_ms,
                s.end_ms,
                s.scheduled_end_ms,
                s.min_duration_secs,
                now()
            ],
        )?;
    }
    Ok(())
}

/// 不向成员暴露管理员自由填写的审核备注，不因另一个赛季的新局刷新历史修订时间。
pub(crate) fn track_changes(db: &Connection, before: &str, after: &str, kind: &str) -> Result<()> {
    let old = load(db, before)?;
    let plan = load(db, after)?;
    for (index, season) in plan.iter().enumerate() {
        let Some(previous) = old.get(index) else {
            continue;
        };
        let revised: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM match_season_assignments a
                JOIN match_decisions d USING(run_id,platform_id,game_id)
                LEFT JOIN match_decisions o ON o.run_id=?1 AND o.platform_id=a.platform_id AND o.game_id=a.game_id
                WHERE a.run_id=?2 AND a.season_id=?3 AND (o.revision_id IS NOT d.revision_id
                    OR d.decision_json IS NOT o.decision_json OR d.overrides_json IS NOT o.overrides_json))
             OR EXISTS(SELECT 1 FROM season_rating_snapshots n LEFT JOIN season_rating_snapshots o
                ON o.run_id=?1 AND o.season_id=n.season_id AND o.subject_id=n.subject_id
                WHERE n.run_id=?2 AND n.season_id=?3 AND n.rating_json IS NOT o.rating_json
                  AND (o.subject_id IS NOT NULL OR json_extract(n.rating_json,'$.gamesCount')>0
                       OR json_extract(n.rating_json,'$.inheritedFromSeason') IS NOT NULL))",
            params![before,after,season.id], |r|r.get(0))?;
        // 到点时预定的截止值本身没有变化，但旧季已从进行中切换为已结算。
        let closed_now = index + 1 == old.len() && plan.len() > old.len();
        if !closed_now && !revised && previous == season {
            db.execute("UPDATE rating_run_seasons SET (updated_at,reason)=(SELECT updated_at,reason
                FROM rating_run_seasons WHERE run_id=?1 AND season_id=?3) WHERE run_id=?2 AND season_id=?3",
                params![before,after,season.id])?;
        } else {
            let reason = match kind {
                "season" if index + 1 < plan.len() => "赛季结算",
                "season" => "调整赛季计划",
                "recalculation" => "历史战绩或成员变更自动重算",
                "automatic" if plan.len() > old.len() => "定时换季",
                "automatic" if index + 1 < plan.len() => "迟到战报联动重算",
                "automatic" => "自动结算",
                _ => "管理员核对后修订",
            };
            db.execute(
                "UPDATE rating_run_seasons SET reason=?3 WHERE run_id=?1 AND season_id=?2",
                params![after, season.id, reason],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn assign(db: &Connection, run: &str, g: &MatchIngestPayload) -> Result<()> {
    if available(db)? {
        db.prepare_cached(
            "INSERT INTO match_season_assignments(run_id,platform_id,game_id,season_id,ended_ms)
            SELECT ?1,?2,?3,season_id,?4 FROM rating_run_seasons WHERE run_id=?1 AND start_ms<=?4
            ORDER BY start_ms DESC LIMIT 1",
        )?
        .execute(params![run, g.platform_id, g.game_id, g.estimated_end_ms()])?;
    }
    Ok(())
}

/// 任何评分回退都只改变当季规则，不能抹去已发生的换季或变动已结束赛季的阈值。
pub(crate) fn validate_transition(
    db: &Connection,
    before: &str,
    after: &str,
    kind: &str,
) -> Result<()> {
    let old = load(db, before)?;
    let plan = load(db, after)?;
    if plan.is_empty() && old.is_empty() {
        return Ok(());
    }
    check_plan(&plan)?;
    let current = plan.last().ok_or(ApiError::Conflict)?;
    let rule: String = db.query_row(
        "SELECT rule_version FROM rating_runs WHERE id=?1",
        [after],
        |r| r.get(0),
    )?;
    let cfg = db::rule(db, &rule)?;
    if cfg.algorithm != RatingAlgorithm::V3 || cfg.min_duration_secs != current.min_duration_secs {
        return Err(ApiError::Bad("赛季模式要求使用 V3 第五版".into()));
    }
    let at = now();
    if current.end_ms.is_some_and(|end| end <= at)
        || (kind != "automatic"
            && old
                .last()
                .is_some_and(|s| s.end_ms.is_some_and(|end| end <= at)))
    {
        return Err(ApiError::ConflictMsg(
            "已到赛季分界，请刷新后重新试算".into(),
        ));
    }
    let valid = if kind == "season" && old.len() <= 1 {
        plan.len() <= 2
    } else if old.is_empty() || plan.len() < old.len() {
        false
    } else {
        let locked = old.len() - 1;
        let prev = &old[locked];
        let next = &plan[locked];
        old[..locked] == plan[..locked]
            && prev.start_ms == next.start_ms
            && match kind {
                "season" => {
                    plan.len() <= old.len() + 1 && prev.min_duration_secs == next.min_duration_secs
                }
                "automatic" if plan.len() > old.len() => {
                    prev.end_ms == next.end_ms && prev.min_duration_secs == next.min_duration_secs
                }
                _ => {
                    old.len() == plan.len()
                        && prev.end_ms == next.end_ms
                        && prev.scheduled_end_ms == next.scheduled_end_ms
                }
            }
    };
    if !valid {
        return Err(ApiError::ConflictMsg("已生效的赛季边界不可更改".into()));
    }
    if wrong_assignments(db, after)? != 0 {
        return Err(ApiError::Bad("赛季战报归属不完整或不一致".into()));
    }
    Ok(())
}

pub(crate) fn wrong_assignments(db: &Connection, run: &str) -> Result<usize> {
    Ok(db.query_row(
        "SELECT count(*) FROM match_decisions d JOIN matches m USING(platform_id,game_id)
         LEFT JOIN match_season_assignments a USING(run_id,platform_id,game_id)
         LEFT JOIN rating_run_seasons s USING(run_id,season_id)
         WHERE d.run_id=?1 AND (s.season_id IS NULL OR a.ended_ms!=m.game_creation_ms+m.game_duration*1000
            OR a.ended_ms<s.start_ms OR a.ended_ms>=s.end_ms OR (a.season_id=0 AND d.rated))",
        [run], |r| db::read_count(r,0),
    )?)
}

fn check_request(db: &Connection, req: &SeasonRequest) -> Result<Vec<Season>> {
    publication::check_reason(&req.reason)?;
    crate::recalculation::require_idle(db)?;
    if req.season_protocol != SEASON_PROTOCOL || req.rating_protocol != RATING_PROTOCOL {
        return Err(ApiError::Bad("请使用支持赛季管理的客户端".into()));
    }
    if active(db)?.id != req.run_id {
        return Err(ApiError::Conflict);
    }
    if db::scoring(db)?.algorithm != RatingAlgorithm::V3 {
        return Err(ApiError::Bad("请先试算并发布 V3 第五版，再启用赛季".into()));
    }
    if req
        .end_ms
        .flatten()
        .is_some_and(|end| chrono::DateTime::from_timestamp_millis(end).is_none())
    {
        return Err(ApiError::Bad("截止时间无效".into()));
    }
    load(db, &req.run_id)
}

fn append_season(plan: &mut Vec<Season>, start_ms: i64) {
    let prev = plan.last_mut().expect("换季前已有预赛季或正式季");
    prev.end_ms = Some(start_ms);
    let next = Season {
        id: prev.id + 1,
        start_ms,
        end_ms: prev.scheduled_end_ms.take(),
        scheduled_end_ms: None,
        min_duration_secs: prev.min_duration_secs,
    };
    plan.push(next);
}

pub fn preview(db: &Connection, req: SeasonRequest) -> Result<RatingRun> {
    let old = check_request(db, &req)?;
    let at = now();
    if old.len() > 1 || old.first().is_some_and(|s| s.end_ms <= Some(at)) {
        return Err(ApiError::ConflictMsg("S1 已开始，起点不可更改".into()));
    }
    let start = req
        .start_ms
        .filter(|s| *s > 0 && chrono::DateTime::from_timestamp_millis(*s).is_some())
        .ok_or_else(|| ApiError::Bad("请提供有效的 S1 起点".into()))?;
    let end_ms = req.end_ms.flatten();
    if end_ms.is_some_and(|end| end <= start.max(at)) {
        return Err(ApiError::Bad("预定截止时间须晚于当前时间和开季时间".into()));
    }
    let mut plan = vec![Season {
        id: 0,
        start_ms: 0,
        end_ms: Some(start),
        scheduled_end_ms: end_ms,
        min_duration_secs: db::scoring(db)?.min_duration_secs,
    }];
    if start <= at {
        append_season(&mut plan, start);
    }
    let run = rating_jobs::season_run(db, plan, &req.reason, false)?;
    db::audit(
        db,
        "admin",
        &format!("season:preview:{}", run.id),
        &req.reason,
    )?;
    Ok(run)
}

pub fn change(db: &Connection, id: i64, req: SeasonRequest, finish: bool) -> Result<RatingRun> {
    let mut plan = check_request(db, &req)?;
    let at = now();
    let current = plan
        .last_mut()
        .filter(|s| s.id == id && id > 0)
        .ok_or(ApiError::Conflict)?;
    if req.start_ms.is_some()
        || current.end_ms.is_some_and(|end| end <= at)
        || current.start_ms >= at
    {
        return Err(ApiError::ConflictMsg(
            "赛季分界已锁定或已到期，请刷新后重试".into(),
        ));
    }
    if finish {
        if req.end_ms.is_some() {
            return Err(ApiError::Bad("手动结束不接受自定截止时间".into()));
        }
        append_season(&mut plan, at);
    } else {
        let end_ms = req
            .end_ms
            .ok_or_else(|| ApiError::Bad("请提供 endMs，取消预定时传 null".into()))?;
        if end_ms.is_some_and(|end| end <= at) {
            return Err(ApiError::Bad("截止时间必须在未来".into()));
        }
        if current.end_ms == end_ms {
            return rating_jobs::get(db, &req.run_id);
        }
        current.end_ms = end_ms;
    }
    let run = rating_jobs::season_run(db, plan, &req.reason, false)?;
    publication::activate(db, &run.id, &req.reason)?;
    let action = if finish { "end" } else { "schedule" };
    db::audit(db, "admin", &format!("season:{id}:{action}"), &req.reason)?;
    rating_jobs::get(db, &run.id)
}

/// 调用方持有 IMMEDIATE 事务；只推进已公布的日程。重启越过 S1 起止两道分界也只发布一次。
pub fn advance(db: &Connection, at: i64) -> Result<bool> {
    let current = active(db)?;
    let mut plan = load(db, &current.id)?;
    let original = plan.len();
    while let Some(end) = plan.last().and_then(|s| s.end_ms).filter(|end| *end <= at) {
        append_season(&mut plan, end);
    }
    if plan.len() == original {
        return Ok(false);
    }
    let reason = format!("按预定时间开启 S{}", plan.len() - 1);
    let run = rating_jobs::season_run(db, plan, &reason, true)?;
    publication::activate(db, &run.id, &reason)?;
    Ok(true)
}
