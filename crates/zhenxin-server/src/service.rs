use crate::{
    capture::{self, MergeResult},
    db::*,
    error::{ApiError, Result},
    lobby,
    publication::{self, Change, LEGACY},
    rating_jobs, recalculation,
    scoring::{self, GameInput},
    stats,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use zhenxin_core::*;

fn required(s: &str) -> Result<&str> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 100 {
        Err(ApiError::Bad("名称须为 1～100 字".into()))
    } else {
        Ok(s)
    }
}

fn changed(n: usize) -> Result<()> {
    if n == 0 {
        Err(ApiError::Missing)
    } else {
        Ok(())
    }
}

pub fn create(db: &Connection, req: CreatePlayerRequest, role: AuthRole) -> Result<PlayerProfile> {
    let display_name = required(&req.display_name)?;
    let platform_id = lobby::platform(&req.platform_id)?;
    let puuid = req.puuid.trim();
    if !valid_capture_account(puuid) {
        return Err(ApiError::Bad("账号标识无效".into()));
    }
    let current = active(db)?;
    if let Some((existing_id, existing_name)) = db
        .query_row(
            "SELECT a.player_id, p.display_name FROM roster_accounts a JOIN roster_people p ON p.id=a.player_id WHERE a.puuid=?1",
            [puuid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        let in_active_accounts: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM subject_accounts WHERE run_id=?1 AND puuid=?2)",
            params![current.id, puuid],
            |r| r.get(0),
        )?;
        if in_active_accounts {
            return Err(ApiError::ConflictMsg(format!(
                "该账号已绑定到名单成员「{existing_name}」"
            )));
        }
        let owner_in_active: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rating_subjects WHERE run_id=?1 AND subject_id=?2 AND is_member=1)",
            params![current.id, existing_id],
            |r| r.get(0),
        )?;
        let automatic = recalculation::authorized(db, &format!("profile:{existing_id}"))?;
        let waiting = if automatic { "正在自动重算" } else { "等待管理员试算并发布" };
        if owner_in_active {
            return Err(ApiError::ConflictMsg(format!(
                "该账号已暂存绑定到名单成员「{existing_name}」，{waiting}"
            )));
        }
        if existing_name == display_name {
            let initial = scoring::initial(&rule(db, &current.rule)?);
            let mut profile = editable_profiles(db)?
                .into_iter()
                .find(|p| p.id == existing_id)
                .ok_or(ApiError::Internal)?;
            profile.rating = initial;
            profile.stats = PlayerStats::default();
            profile.pending_review = !automatic;
            if automatic {
                profile.auto_recalculation = Some(recalculation::status(db)?.auto_recalculation);
            }
            return Ok(profile);
        }
        return Err(ApiError::ConflictMsg(format!(
            "该账号已以「{existing_name}」提交加入名单，{waiting}"
        )));
    }
    if let Some(existing_id) = db
        .query_row(
            "SELECT id FROM roster_people WHERE display_name=?1",
            [display_name],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        let in_active: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rating_subjects WHERE run_id=?1 AND subject_id=?2 AND is_member=1)",
            params![current.id, existing_id],
            |r| r.get(0),
        )?;
        let msg = if in_active {
            format!(
                "显示名「{display_name}」已被名单成员占用，请更换名称或由管理员绑定为该成员小号"
            )
        } else if recalculation::authorized(db, &format!("profile:{existing_id}"))? {
            format!("显示名「{display_name}」正在自动重算，请更换名称或等待完成")
        } else {
            format!("显示名「{display_name}」已有待管理员发布的新增记录，请更换名称或等待发布")
        };
        return Err(ApiError::ConflictMsg(msg));
    }
    let id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO roster_people(id,display_name,note,created_at,updated_at) VALUES(?1,?2,?3,?4,?4)",
        params![id, display_name, req.note.unwrap_or_default(), now()],
    )?;
    bind(
        db,
        &id,
        BindAccountRequest {
            puuid: puuid.to_string(),
            platform_id,
            game_name: req.game_name,
            tag_line: req.tag_line,
            is_primary: Some(true),
        },
        role,
    )
}

/// Archived ordinary games don't make a new player a rating change. Include pending
/// revisions: an account only found in a staged battle report can still affect replay.
fn affects_history(db: &Connection, puuid: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM match_participants t JOIN matches m USING(platform_id,game_id)
        WHERE t.puuid=?1 AND (m.is_valid_custom=1 OR (upper(m.game_mode)='KIWI' AND m.map_id=12
          AND m.queue_id=3270 AND m.game_duration>=420 AND upper(m.game_type) IN ('','CUSTOM_GAME'))))
        OR EXISTS(SELECT 1 FROM rating_change_sets s JOIN match_revisions r ON r.id=json_extract(s.change_json,'$.Revision[1]')
          JOIN matches m USING(platform_id,game_id),json_each(r.payload_json,'$.participants') p
          WHERE s.published_run IS NULL AND upper(m.game_mode)='KIWI' AND m.map_id=12 AND m.queue_id=3270 AND json_extract(p.value,'$.puuid')=?1)
        OR EXISTS(SELECT 1 FROM match_identity_overrides WHERE subject_id='guest:'||?1)", [puuid], |r| r.get(0))?)
}

fn finish_profile(
    db: &Connection,
    id: &str,
    defer: bool,
    role: AuthRole,
    reason: &str,
) -> Result<Option<PlayerProfile>> {
    let draft = editable_profiles(db)?.into_iter().find(|p| p.id == id);
    let current = active(db)?;
    if defer || publication::pending_profile(db, id)? {
        publication::stage(db, Change::Profile(id.into()), role_name(role), reason)?;
        let official = profiles(db, &current.id)?.into_iter().find(|p| p.id == id);
        let initial = scoring::initial(&rule(db, &current.rule)?);
        return Ok(draft.map(|mut p| {
            (p.rating, p.stats) = official.map_or_else(
                || (initial, PlayerStats::default()),
                |old| (old.rating, old.stats),
            );
            p.pending_review = true;
            p
        }));
    }
    publication::refresh_profile(db, id, draft.as_ref())?;
    publication::index_members(db, &current.id)?;
    audit(db, role_name(role), "roster:profile", reason)?;
    draft.map(|_| player(db, id)).transpose()
}

pub fn update(db: &Connection, id: &str, req: UpdatePlayerRequest) -> Result<PlayerProfile> {
    let name = req.display_name.as_deref().map(required).transpose()?;
    if let Some(target_name) = name {
        let dup: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM roster_people WHERE display_name=?1 AND id!=?2)",
            params![target_name, id],
            |r| r.get(0),
        )?;
        if dup {
            return Err(ApiError::ConflictMsg(format!(
                "显示名「{target_name}」已被其他成员占用"
            )));
        }
    }
    changed(db.execute("UPDATE roster_people SET display_name=coalesce(?1,display_name),note=coalesce(?2,note),updated_at=?3 WHERE id=?4",
        params![name, req.note, now(), id])?)?;
    finish_profile(db, id, false, AuthRole::Admin, "更新名单资料")?.ok_or(ApiError::Missing)
}

pub fn delete_player(db: &Connection, id: &str) -> Result<()> {
    let accounts = rows(
        db,
        "SELECT puuid FROM roster_accounts WHERE player_id=?1",
        [id],
        |r| r.get::<_, String>(0),
    )?;
    let mut defer = false;
    for puuid in accounts {
        defer |= affects_history(db, &puuid)?;
    }
    defer |= db.query_row(
        "SELECT EXISTS(SELECT 1 FROM rating_events WHERE run_id=?1 AND subject_id=?2)",
        params![active(db)?.id, id],
        |r| r.get::<_, bool>(0),
    )?;
    // Applied corrections must be undone before deleting the person to whom they refer.
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM match_identity_overrides WHERE subject_id=?1)",
        [id],
        |r| r.get::<_, bool>(0),
    )? || publication::pending(db)?
        .iter()
        .any(|change| matches!(change, Change::Identity(_, _, Some(subject)) if subject == id))
    {
        return Err(ApiError::Bad(
            "该玩家有单局身份纠正，请先撤销更正并发布".into(),
        ));
    }
    changed(db.execute("DELETE FROM roster_people WHERE id=?1", [id])?)?;
    finish_profile(db, id, defer, AuthRole::Admin, "从名单移除玩家")?;
    Ok(())
}

pub fn bind(
    db: &Connection,
    id: &str,
    account: BindAccountRequest,
    role: AuthRole,
) -> Result<PlayerProfile> {
    let p = lobby::platform(&account.platform_id)?;
    let puuid = account.puuid.trim();
    if !valid_capture_account(puuid) {
        return Err(ApiError::Bad("账号标识无效".into()));
    }
    changed(db.execute(
        "UPDATE roster_people SET updated_at=?1 WHERE id=?2",
        params![now(), id],
    )?)?;
    if let Some((existing_id, existing_name)) = db
        .query_row(
            "SELECT a.player_id, p.display_name FROM roster_accounts a JOIN roster_people p ON p.id=a.player_id WHERE a.puuid=?1",
            [puuid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        let current = active(db)?;
        let in_active_accounts: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM subject_accounts WHERE run_id=?1 AND puuid=?2)",
            params![current.id, puuid],
            |r| r.get(0),
        )?;
        let msg = if !in_active_accounts && recalculation::authorized(db, &format!("profile:{existing_id}"))? {
            format!("该账号已绑定到「{existing_name}」，正在自动重算")
        } else if existing_id == id {
            if in_active_accounts {
                "该账号已绑定在当前成员名下".to_string()
            } else {
                "该账号已暂存绑定在当前成员名下，等待管理员试算并发布".to_string()
            }
        } else if in_active_accounts {
            format!("该账号已绑定到其他名单成员「{existing_name}」")
        } else {
            format!("该账号已暂存绑定到「{existing_name}」，等待管理员试算并发布")
        };
        return Err(ApiError::ConflictMsg(msg));
    }
    let current = active(db)?;
    let historical = affects_history(db, puuid)?;
    if historical || role == AuthRole::Admin {
        recalculation::profiles::ensure_no_collision(db, &current.id, id, puuid)?;
    }
    let has_primary: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM roster_accounts WHERE player_id=?1 AND is_primary=1)",
        [id],
        |r| r.get(0),
    )?;
    let primary = account.is_primary.unwrap_or(false) || !has_primary;
    if primary {
        db.execute("UPDATE roster_accounts SET is_primary=0,updated_at=?1 WHERE player_id=?2 AND is_primary=1",params![now(),id])?;
    }
    db.execute("INSERT INTO roster_accounts(puuid,player_id,platform_id,game_name,tag_line,is_primary,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7)",params![puuid,id,p,account.game_name,account.tag_line,primary,now()])?;
    let official_owner: Option<String> = db
        .query_row(
            "SELECT subject_id FROM subject_accounts WHERE run_id=?1 AND puuid=?2",
            params![active(db)?.id, puuid],
            |r| r.get(0),
        )
        .optional()?;
    let mut profile = finish_profile(
        db,
        id,
        historical || official_owner.is_some_and(|owner| owner != id),
        role,
        "登记玩家或绑定账号",
    )?
    .ok_or(ApiError::Missing)?;
    if profile.pending_review
        && current.rule != LEGACY
        && recalculation::profiles::eligible_ids(db, &current.id, &HashSet::from([id.to_owned()]))?
            .contains(id)
    {
        recalculation::enqueue(db, &format!("profile:{id}"), "enrollment", false)?;
        profile.pending_review = false;
        profile.auto_recalculation = Some(recalculation::status(db)?.auto_recalculation);
    }
    Ok(profile)
}

pub fn unbind(db: &Connection, puuid: &str, expected_player_id: &str) -> Result<()> {
    let id: String = db
        .query_row(
            "DELETE FROM roster_accounts WHERE puuid=?1 AND player_id=?2 RETURNING player_id",
            [puuid, expected_player_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(ApiError::Conflict)?;
    db.execute("UPDATE roster_accounts SET is_primary=1,updated_at=?1 WHERE puuid=(SELECT puuid FROM roster_accounts
        WHERE player_id=?2 ORDER BY is_primary DESC,updated_at DESC,puuid LIMIT 1)",params![now(),id])?;
    db.execute(
        "UPDATE roster_people SET updated_at=?1 WHERE id=?2",
        params![now(), id],
    )?;
    finish_profile(
        db,
        &id,
        affects_history(db, puuid)?,
        AuthRole::Admin,
        "解除账号绑定",
    )?;
    Ok(())
}

const MAX_DETAIL_BACKFILL_ATTEMPTS: i64 = 3;
const MAX_TIMELINE_BACKFILL_ATTEMPTS: i64 = 3;

pub fn known(db: &Connection, req: KnownIdsRequest) -> Result<KnownIdsResponse> {
    let platform = lobby::platform(&req.platform_id)?;
    let mut stmt = db.prepare_cached(
        "SELECT m.raw_detail_json,coalesce(a.attempts,0),coalesce(t.attempts,0)
         FROM matches m LEFT JOIN backfill_attempts a USING(platform_id,game_id)
         LEFT JOIN timeline_backfill_attempts t USING(platform_id,game_id)
         WHERE m.platform_id=?1 AND m.game_id=?2",
    )?;
    let mut seen = HashSet::new();
    let mut known_game_ids = Vec::new();
    for id in req.game_ids {
        if !seen.insert(id) {
            continue;
        }
        if let Some((raw, detail_attempts, timeline_attempts)) = stmt
            .query_row(params![platform, id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .optional()?
        {
            let game = serde_json::from_str(&raw)?;
            let detail =
                detail_attempts < MAX_DETAIL_BACKFILL_ATTEMPTS && capture::needs_backfill(&game);
            let timeline = timeline_attempts < MAX_TIMELINE_BACKFILL_ATTEMPTS
                && capture::needs_timeline_backfill(&game, req.collector_version);
            if !(detail || timeline) || backfill_blocked(db, &platform, id)? {
                known_game_ids.push(id);
            }
        }
    }
    Ok(KnownIdsResponse { known_game_ids })
}

fn backfill_blocked(db: &Connection, platform: &str, game: i64) -> Result<bool> {
    Ok(pending_game(db, platform, game)? || has_ingest_conflict(db, platform, game)?)
}

fn has_ingest_conflict(db: &Connection, platform: &str, game: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND resolved_at IS NULL)",
        params![platform, game], |r| r.get(0),
    )?)
}

fn validate(g: &mut MatchIngestPayload) -> Result<()> {
    g.platform_id = lobby::platform(&g.platform_id)?;
    if g.game_creation_ms > now() + 300_000 {
        return Err(ApiError::Bad("战报开局时间异常".into()));
    }
    g.participants.sort_by_key(|p| p.participant_id);
    if g.participants
        .windows(2)
        .any(|w| w[0].participant_id == w[1].participant_id)
    {
        return Err(ApiError::Conflict);
    }
    capture::validate_report(g).map_err(|message| ApiError::Bad(message.into()))?;
    capture::normalize_timeline(g);
    Ok(())
}

fn insert_game(db: &Connection, g: &MatchIngestPayload, by: Option<&str>) -> Result<i64> {
    let raw = serde_json::to_string(g)?;
    db.execute("INSERT INTO matches(platform_id,game_id,game_creation_ms,game_duration,game_mode,game_type,queue_id,map_id,raw_detail_json,uploaded_by,created_at)
       VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",params![g.platform_id,g.game_id,g.game_creation_ms,g.game_duration,g.game_mode,g.game_type,g.queue_id,g.map_id,raw,by,now()])?;
    let mut stmt=db.prepare_cached("INSERT INTO match_participants(platform_id,game_id,participant_id,puuid,team_id,champion_id,win,kills,deaths,assists,gold_earned,damage_to_champions)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)")?;
    for p in &g.participants {
        stmt.execute(params![
            g.platform_id,
            g.game_id,
            p.participant_id,
            p.puuid,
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
    new_revision(db, g, true)
}

fn new_revision(db: &Connection, g: &MatchIngestPayload, current: bool) -> Result<i64> {
    Ok(db.query_row("INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active) VALUES(?1,?2,?3,?4,?5) RETURNING id",
        params![g.platform_id,g.game_id,serde_json::to_string(g)?,now(),current],|r|r.get(0))?)
}

fn approved_identities(
    db: &Connection,
    run: &str,
) -> Result<(Vec<String>, HashMap<String, String>)> {
    Ok(identities(profiles(db, run)?))
}

fn identities(profiles: Vec<PlayerProfile>) -> (Vec<String>, HashMap<String, String>) {
    let accounts = profiles
        .iter()
        .flat_map(|p| {
            p.accounts
                .iter()
                .map(move |a| (a.puuid.clone(), p.id.clone()))
        })
        .collect();
    (profiles.into_iter().map(|p| p.id).collect(), accounts)
}

fn check_registration(
    db: &Connection,
    input: &mut GameInput,
    ids: &[String],
    accounts: &HashMap<String, String>,
    cfg: &ScoringConfig,
) -> Result<()> {
    let manual = input.manual.replace(true);
    let eligible = scoring::inspect(input, accounts, ids, cfg).status == RatingStatus::Rated;
    input.manual = manual;
    if eligible {
        input.registered = lobby::match_registration(db, &input.game)?;
    }
    Ok(())
}

pub fn ingest(db: &Connection, mut req: IngestRequest) -> Result<IngestResponse> {
    if req.matches.len() > 1000 {
        return Err(ApiError::Bad("单次上传最多 1000 场".into()));
    }
    let at = now();
    crate::seasons::advance(db, at)?;
    let current = active(db)?;
    let schedule = crate::seasons::load(db, &current.id)?;
    let current_season = schedule.last().map(|s| s.id);
    for g in &mut req.matches {
        validate(g)?;
        if current_season.is_some() && g.estimated_end_ms() > at {
            return Err(ApiError::Bad(
                "推算结束时间晚于服务器当前时间，请稍后重新同步".into(),
            ));
        }
    }
    req.matches.sort_by(|a, b| {
        (a.game_creation_ms, a.game_id, &a.platform_id).cmp(&(
            b.game_creation_ms,
            b.game_id,
            &b.platform_id,
        ))
    });
    // 先按上传处理顺序合并同批证据。不能让两份相互矛盾的首报触发自动联动。
    let mut conflicts = HashSet::new();
    let mut conflicting_inputs = HashMap::new();
    {
        let mut seen = HashMap::new();
        for (index, game) in req.matches.iter().enumerate() {
            let key = (game.platform_id.as_str(), game.game_id);
            match seen.entry(key) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(std::borrow::Cow::Borrowed(game));
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    match capture::merge(entry.get(), game) {
                        MergeResult::Conflict(reason) => {
                            conflicts.insert((game.platform_id.clone(), game.game_id));
                            conflicting_inputs.insert(index, reason);
                        }
                        MergeResult::Enriched(g) | MergeResult::ScoringChange(g) => {
                            entry.insert(std::borrow::Cow::Owned(g));
                        }
                        MergeResult::Unchanged => {}
                    }
                }
            }
        }
    }
    let legacy = current.rule == LEGACY;
    let mut cfg = if legacy {
        publication::candidate_config(db)?
    } else {
        rule(db, &current.rule)?
    };
    let (ids, accounts) = approved_identities(db, &current.id)?;
    let mut pending: HashMap<_, _> = publication::pending_revisions(db)?
        .into_iter()
        .filter_map(|c| match c {
            Change::Revision(k, id) => Some((k, id)),
            _ => None,
        })
        .collect();
    let cutoff:Option<(i64,i64,String)>=db.query_row("SELECT m.game_creation_ms,m.game_id,m.platform_id FROM match_decisions d JOIN matches m USING(platform_id,game_id)
       LEFT JOIN match_season_assignments a USING(run_id,platform_id,game_id)
       WHERE d.run_id=?1 AND d.rated=1 AND (?2 IS NULL OR a.season_id=?2)
       ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT 1",params![current.id,current_season],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let mut result = IngestResponse {
        received: req.matches.len(),
        ..Default::default()
    };
    let mut sequential = Vec::new();
    let mut proposed_members = None;
    let mut scheduled = false;
    let mut refresh_stats = HashSet::new();
    // 同一请求中的重复战报不是额外的采集尝试。
    let mut timeline_attempts = HashSet::new();
    for (index, game) in req.matches.into_iter().enumerate() {
        let key = (game.platform_id.clone(), game.game_id);
        let existing = db
            .query_row(
                "SELECT raw_detail_json FROM matches WHERE platform_id=?1 AND game_id=?2",
                params![key.0, key.1],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(raw) = existing {
            let old: MatchIngestPayload = serde_json::from_str(&raw)?;
            let detail = capture::needs_backfill(&old);
            let timeline = capture::needs_timeline_backfill(&old, game.collector_version);
            if (detail || timeline) && !backfill_blocked(db, &key.0, key.1)? {
                if detail {
                    db.execute("INSERT INTO backfill_attempts VALUES(?1,?2,1) ON CONFLICT(platform_id,game_id) DO UPDATE SET attempts=min(attempts+1,?3)",params![key.0,key.1,MAX_DETAIL_BACKFILL_ATTEMPTS])?;
                }
                if timeline && timeline_attempts.insert(key.clone()) {
                    db.execute(
                        "INSERT INTO timeline_backfill_attempts(platform_id,game_id,attempts)
                         VALUES(?1,?2,1) ON CONFLICT(platform_id,game_id) DO UPDATE
                         SET attempts=attempts+1 WHERE attempts<?3",
                        params![key.0, key.1, MAX_TIMELINE_BACKFILL_ATTEMPTS],
                    )?;
                }
            }
            let staged = pending.get(&key);
            let disputed = has_ingest_conflict(db, &key.0, key.1)?;
            // 管理员已经选择保留原报的补包，即使原字段仍为空，也不能靠再次上传获得授权。
            if !disputed && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND payload_json=?3)",
                params![key.0,key.1,serde_json::to_string(&game)?], |r|r.get::<_,bool>(0),
            )? {
                result.skipped_existing+=1;
                continue;
            }
            let merge =
                if let Some(reason) = conflicting_inputs.remove(&index).filter(|_| old != game) {
                    // 两份补传可能分别能补齐原报的空值，互相却不一致。不能跳过两份后漏掉冲突。
                    MergeResult::Conflict(reason)
                } else if let Some(id) = staged {
                    let raw: String = db.query_row(
                        "SELECT payload_json FROM match_revisions WHERE id=?1",
                        [id],
                        |r| r.get(0),
                    )?;
                    capture::merge(&serde_json::from_str(&raw)?, &game)
                } else {
                    capture::merge(&old, &game)
                };
            match merge {
                MergeResult::Unchanged => result.skipped_existing += 1,
                MergeResult::Conflict(reason) => {
                    let added = db.execute("INSERT OR IGNORE INTO ingest_conflicts(platform_id,game_id,reason,payload_json,created_at) VALUES(?1,?2,?3,?4,?5)",
                        params![key.0,key.1,reason,serde_json::to_string(&game)?,now()])?;
                    if added != 0 {
                        // 冲突保留原报。未发布的补证修订留存在 match_revisions，不再作为可发布草稿。
                        let suffix = format!("{}:{}", key.0, key.1);
                        if !recalculation::authorized(db, &format!("decision:{suffix}"))? {
                            recalculation::detach(db, &format!("history:{suffix}"))?;
                        }
                        if pending.remove(&key).is_some() {
                            discard_revision(db, &suffix)?;
                        }
                        publication::bump(db)?;
                        result.conflicts += 1;
                    } else {
                        result.skipped_existing += 1;
                    }
                }
                _ if disputed || conflicts.contains(&key) => {
                    // 冲突未核对期间，连展示字段也不改写原报。
                    result.skipped_existing += 1;
                }
                MergeResult::Enriched(g) if staged.is_none() => {
                    let revision = new_revision(db, &g, false)?;
                    publication::select_revision(db, revision, &g)?;
                    if !legacy {
                        db.execute("UPDATE match_decisions SET revision_id=?1 WHERE run_id=?2 AND platform_id=?3 AND game_id=?4",
                            params![revision,current.id,key.0,key.1])?;
                        let changed_stats =
                            old.participants
                                .iter()
                                .zip(&g.participants)
                                .any(|(before, after)| {
                                    let a = &before.capture;
                                    let b = &after.capture;
                                    a.total_heal.available() != b.total_heal.available()
                                        || a.total_minions_killed.available()
                                            != b.total_minions_killed.available()
                                        || a.neutral_minions_killed.available()
                                            != b.neutral_minions_killed.available()
                                });
                        if changed_stats {
                            refresh_stats.extend(rows(db,
                                "SELECT subject_id FROM rating_events WHERE run_id=?1 AND platform_id=?2 AND game_id=?3",
                                params![current.id,key.0,key.1],|r|r.get::<_,String>(0))?);
                        }
                    }
                    publication::bump(db)?;
                    result.updated_existing += 1;
                }
                MergeResult::Enriched(g) | MergeResult::ScoringChange(g) => {
                    let change_key = format!("revision:{}:{}", key.0, key.1);
                    // 同场借号或资格草稿不妨碍补齐正式证据，但未授权的 History 不能被顺带释放。
                    let blocked:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM rating_change_sets s WHERE published_run IS NULL
                        AND change_key='history:'||?1||':'||?2 AND NOT EXISTS(SELECT 1 FROM automatic_changes a WHERE a.id=s.id))",
                        params![key.0,key.1],|r|r.get(0))?;
                    let safe = !legacy
                        && (staged.is_none() || recalculation::authorized(db, &change_key)?)
                        && !blocked;
                    let revision = new_revision(db, &g, false)?;
                    publication::stage(
                        db,
                        Change::Revision(key.clone(), revision),
                        "system",
                        "补传影响历史评分或参赛身份的证据",
                    )?;
                    pending.insert(key, revision);
                    if safe {
                        recalculation::enqueue(db, &change_key, "evidence", false)?;
                        scheduled = true;
                    } else {
                        result.pending_review += 1;
                    }
                    result.updated_existing += 1;
                }
            }
            continue;
        }
        let revision = insert_game(db, &game, req.uploaded_by.as_deref())?;
        result.inserted += 1;
        let mut input = GameInput {
            game,
            manual: None,
            registered: false,
            overrides: HashMap::new(),
        };
        let season = current_season.map(|_| season_for(&schedule, input.game.estimated_end_ms()));
        if let Some(id) = season {
            cfg.min_duration_secs = schedule
                .iter()
                .find(|s| s.id == id)
                .ok_or(ApiError::Internal)?
                .min_duration_secs;
        }
        let conflicting_reports = conflicts.contains(&key);
        if !conflicting_reports && season != Some(0) {
            check_registration(db, &mut input, &ids, &accounts, &cfg)?;
        }
        let g = &input.game;
        if season == Some(0) {
            let recap = scoring::preseason_game(&input, &accounts, &ids, &cfg);
            publication::save_game(db, &current.id, revision, &input, &recap, false)?;
            publication::bump(db)?;
            continue;
        }
        let mut decision = scoring::inspect(&input, &accounts, &ids, &cfg);
        // 成员提交与该账号补采可能只相隔几毫秒。若本局只差待自动入册的成员，
        // 让战报加入同一任务，但不把待入册身份写进当前正式投影。
        if !legacy
            && !conflicting_reports
            && decision
                .reason_codes
                .iter()
                .any(|r| r == "INSUFFICIENT_ROSTER")
            && recalculation::game_pending(db, &key.0, key.1)?
        {
            if proposed_members.is_none() {
                let ids = rows(
                    db,
                    "SELECT substr(change_key,9) FROM automatic_changes WHERE change_key GLOB 'profile:*'",
                    [],|r|r.get(0),
                )?.into_iter().collect();
                let allowed = recalculation::profiles::eligible_ids(db, &current.id, &ids)?;
                let members =
                    recalculation::profiles::automatic_profiles(db, &current.id, &allowed)?;
                proposed_members = Some(identities(members));
            }
            if let Some((proposed_ids, proposed_accounts)) = &proposed_members {
                if scoring::inspect(&input, proposed_accounts, proposed_ids, &cfg).status
                    == RatingStatus::Rated
                {
                    decision.status = RatingStatus::Rated;
                    decision.reason_codes.clear();
                }
            }
        }
        let old_season = season < current_season;
        if decision.status == RatingStatus::Rated && !legacy && !conflicting_reports {
            let in_order = !old_season
                && cutoff.as_ref().is_none_or(|k| {
                    (g.game_creation_ms, g.game_id, &g.platform_id) > (k.0, k.1, &k.2)
                });
            result.valid_custom += 1;
            if in_order {
                sequential.push((revision, input, decision));
            } else {
                queue_game(db, &current.id, revision, &input, decision, false)?;
                scheduled = true;
            }
            continue;
        }
        if decision.status == RatingStatus::Rated {
            publication::stage(
                db,
                Change::History(key),
                "system",
                if legacy {
                    "等待 V2 迁移发布"
                } else {
                    "同批首报存在冲突，须管理员核对"
                },
            )?;
            save_unrated(db, &current.id, revision, &input, decision, legacy)?;
            result.pending_review += 1;
            continue;
        }
        publication::bump(db)?;
        if decision.status == RatingStatus::Review {
            result.pending_review += 1;
        }
        let mut computed = scoring::replay(std::slice::from_ref(&input), &accounts, &ids, &cfg)
            .games
            .pop()
            .ok_or(ApiError::Internal)?;
        if legacy && computed.decision.status == RatingStatus::Archived {
            computed.decision.reason_codes.push("LEGACY".into());
        }
        publication::save_game(db, &current.id, revision, &input, &computed, legacy)?;
    }
    if !sequential.is_empty() && !recalculation::busy(db)? {
        rating_jobs::automatic(db)?;
        result.recomputed = true;
    } else if result.inserted > 0 || result.updated_existing > 0 {
        for (revision, input, decision) in sequential {
            queue_game(db, &current.id, revision, &input, decision, true)?;
            scheduled = true;
        }
        publication::refresh_stats(db, &current.id, &refresh_stats)?;
        // 非计分战绩和可见修订也会改变已打开的战绩页，通知客户端刷新同批次缓存。
        db.execute(
            "UPDATE rating_publications SET roster_revision=roster_revision+1,updated_at=?1",
            [now()],
        )?;
    }
    if result.inserted != 0 {
        publication::index_members(db, &active(db)?.id)?;
    }
    if scheduled {
        result.auto_recalculation = Some(recalculation::status(db)?.auto_recalculation);
    }
    Ok(result)
}

fn discard_revision(db: &Connection, suffix: &str) -> Result<()> {
    let key = format!("revision:{suffix}");
    recalculation::detach(db, &key)?;
    db.execute(
        "DELETE FROM rating_change_sets WHERE change_key=?1 AND published_run IS NULL",
        [&key],
    )?;
    audit(db, "system", &key, "补传存在冲突，撤销修订提案并保留原报")
}

fn queue_game(
    db: &Connection,
    run: &str,
    revision: i64,
    input: &GameInput,
    decision: MatchDecision,
    urgent: bool,
) -> Result<()> {
    let g = &input.game;
    let change = Change::History((g.platform_id.clone(), g.game_id));
    let key = change.key();
    publication::stage(db, change, "system", "合格战报按时间顺序自动重算")?;
    recalculation::enqueue(
        db,
        &key,
        if urgent { "sequential" } else { "history" },
        urgent,
    )?;
    save_unrated(db, run, revision, input, decision, false)
}

/// 公开已收录的战报，正式批次中不写入试算事件、贡献或零分。
fn save_unrated(
    db: &Connection,
    run: &str,
    revision: i64,
    input: &GameInput,
    mut decision: MatchDecision,
    legacy: bool,
) -> Result<()> {
    let g = &input.game;
    decision.status = RatingStatus::Review;
    decision.contribution_quality = ContributionQuality::Unavailable;
    decision.reason_codes.insert(0, "PENDING_HISTORY".into());
    let pending = scoring::GameResult {
        platform_id: g.platform_id.clone(),
        game_id: g.game_id,
        decision,
        deltas: Vec::new(),
    };
    publication::save_game(db, run, revision, input, &pending, legacy)
}

fn manual_game(db: &Connection, platform: &str, game: i64) -> Result<bool> {
    let suffix = format!("{platform}:{game}");
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM rating_change_sets s WHERE published_run IS NULL
        AND (change_key IN ('history:'||?1,'decision:'||?1,'revision:'||?1) OR instr(change_key,'identity:'||?1||':')=1)
        AND NOT EXISTS(SELECT 1 FROM automatic_changes a WHERE a.id=s.id))",[suffix],|r|r.get(0))?)
}

fn pending_game(db: &Connection, platform: &str, game: i64) -> Result<bool> {
    let suffix = format!("{platform}:{game}");
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM rating_change_sets WHERE published_run IS NULL AND
        (change_key IN (?1,?2,?3) OR substr(change_key,1,length(?4))=?4))",
        params![
            format!("history:{suffix}"),
            format!("decision:{suffix}"),
            format!("revision:{suffix}"),
            format!("identity:{suffix}:")
        ],
        |r| r.get(0),
    )?)
}

pub fn set_override(
    db: &Connection,
    platform: &str,
    game: i64,
    req: MatchOverrideRequest,
) -> Result<MatchDetailResponse> {
    let p = lobby::platform(platform)?;
    if recalculation::game_pending(db, &p, game)? {
        return Err(ApiError::ConflictMsg("该场正在自动重算，请稍后刷新".into()));
    }
    let current = detail(db, &p, game, AuthRole::Admin)?;
    publication::stage(
        db,
        Change::Decision((p.clone(), game), req.manual_override),
        "admin",
        &req.reason,
    )?;
    if req.manual_override == Some(true) {
        let input = publication::snapshot(db, publication::candidate_config(db)?, true, None)?;
        let g = input
            .games
            .iter()
            .find(|g| g.game.platform_id == p && g.game.game_id == game)
            .ok_or(ApiError::Missing)?;
        let ids = input
            .profiles
            .iter()
            .map(|p| p.id.clone())
            .collect::<Vec<_>>();
        let mut cfg = input.config.clone();
        let season_id = season_for(&input.seasons, g.game.estimated_end_ms());
        if let Some(season) = input.seasons.iter().find(|s| s.id == season_id) {
            if season.id == 0 {
                return Err(ApiError::Bad("预赛季战报不能改为正式计分局".into()));
            }
            cfg.min_duration_secs = season.min_duration_secs;
        }
        let d = scoring::inspect(g, &input.accounts, &ids, &cfg);
        if d.status != RatingStatus::Rated {
            return Err(ApiError::Bad(format!(
                "不符合计分硬条件：{}",
                d.explanation()
            )));
        }
    }
    let last_conflict: Option<i64> = db.query_row(
        "SELECT max(id) FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND resolved_at IS NULL",
        params![p, game], |r| r.get(0),
    )?;
    if let Some(last) = last_conflict {
        publication::stage(
            db,
            Change::ConflictReview((p, game), req.manual_override.map(|_| last)),
            "admin",
            &req.reason,
        )?;
    }
    let mut current = current;
    if !current
        .decision
        .reason_codes
        .iter()
        .any(|c| c == "PENDING_HISTORY")
    {
        current.decision.reason_codes.push("PENDING_HISTORY".into());
    }
    Ok(current)
}

/// 新版审核只确认当前可见的正式战报，不从规则、身份或补证编辑区推断硬条件。
pub(crate) fn automatic_override(
    db: &Connection,
    platform: &str,
    game: i64,
    req: MatchOverrideRequest,
) -> Result<MatchDetailResponse> {
    let p = lobby::platform(platform)?;
    let current = detail(db, &p, game, AuthRole::Admin)?;
    if current.rule_version == LEGACY {
        return Err(ApiError::LegacySnapshotUnsupported);
    }
    let key = (p.clone(), game);
    let suffix = format!("{p}:{game}");
    if recalculation::game_pending(db, &p, game)? {
        return Err(ApiError::ConflictMsg("该场正在自动重算，请稍后刷新".into()));
    }
    let last:Option<i64>=db.query_row(
        "SELECT max(id) FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND resolved_at IS NULL",
        params![p,game],|r| r.get(0),
    )?;
    if last.is_some() && req.manual_override.is_none() {
        return Err(ApiError::Bad(
            "战报存在冲突，请明确确认原报或排除计分".into(),
        ));
    }
    if req.manual_override == Some(true) {
        if current.season_id == Some(0) {
            return Err(ApiError::Bad("预赛季战报不能改为正式计分局".into()));
        }
        let mut cfg = scoring(db)?;
        if let Some(season) = crate::seasons::load(db, &current.run_id)?
            .iter()
            .find(|s| Some(s.id) == current.season_id)
        {
            cfg.min_duration_secs = season.min_duration_secs;
        }
        let (ids, accounts) = approved_identities(db, &current.run_id)?;
        let overrides=rows(
            db,
            "SELECT participant_id,subject_id FROM match_identity_overrides WHERE platform_id=?1 AND game_id=?2",
            params![p,game],|r| Ok((r.get(0)?,r.get(1)?)),
        )?.into_iter().collect();
        let input = GameInput {
            game: current.match_data,
            manual: Some(true),
            registered: false,
            overrides,
        };
        let decision = scoring::inspect(&input, &accounts, &ids, &cfg);
        if decision.status != RatingStatus::Rated {
            return Err(ApiError::Bad(format!(
                "不符合计分硬条件：{}",
                decision.explanation()
            )));
        }
    }
    if last.is_some() && db.query_row(
        "SELECT EXISTS(SELECT 1 FROM rating_change_sets WHERE change_key='revision:'||?1 AND published_run IS NULL)",
        [&suffix],|r|r.get::<_,bool>(0),
    )? {
        discard_revision(db, &suffix)?;
    }
    let decision = Change::Decision(key.clone(), req.manual_override);
    publication::stage(db, decision, "admin", &req.reason)?;
    recalculation::enqueue(db, &format!("decision:{suffix}"), "review", false)?;
    if let Some(last) = last {
        publication::stage(
            db,
            Change::ConflictReview(key, Some(last)),
            "admin",
            &req.reason,
        )?;
        recalculation::enqueue(db, &format!("conflict:{suffix}"), "conflict", false)?;
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM rating_change_sets WHERE change_key='history:'||?1 AND published_run IS NULL)",
        [&suffix],|r|r.get::<_,bool>(0),
    )? {
        recalculation::enqueue(db, &format!("history:{suffix}"), "review", false)?;
    }
    detail(db, &p, game, AuthRole::Admin)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IdentityRequest {
    pub subject_id: Option<String>,
    pub reason: String,
}

pub fn set_identity(
    db: &Connection,
    platform: &str,
    game: i64,
    slot: i32,
    req: IdentityRequest,
) -> Result<()> {
    let p = lobby::platform(platform)?;
    let found:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM match_participants WHERE platform_id=?1 AND game_id=?2 AND participant_id=?3)",params![p,game,slot],|r|r.get(0))?;
    if !found {
        return Err(ApiError::Missing);
    }
    let current = active(db)?;
    let subject = match req.subject_id {
        None => None,
        Some(s) if s == "temporary" => Some(format!("guest:temporary:{p}:{game}:{slot}")),
        Some(s) => {
            let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM roster_people WHERE id=?1) OR EXISTS(SELECT 1 FROM rating_subjects WHERE run_id=?2 AND subject_id=?1 AND is_member=0)",params![s,current.id],|r|r.get(0))?;
            if !exists || s.starts_with("guest:temporary:") {
                return Err(ApiError::Bad(
                    "请选择已知名单玩家、稳定访客或单局临时访客".into(),
                ));
            }
            Some(s)
        }
    };
    publication::stage(
        db,
        Change::Identity((p, game), slot, subject),
        "admin",
        &req.reason,
    )
}

pub fn detail(
    db: &Connection,
    platform: &str,
    game: i64,
    role: AuthRole,
) -> Result<MatchDetailResponse> {
    let p = lobby::platform(platform)?;
    let current = active(db)?;
    let (raw, decision, manual, season_id, estimated_end_ms) = db
        .query_row(
            "SELECT m.raw_detail_json,d.decision_json,m.manual_override,a.season_id,a.ended_ms
         FROM matches m LEFT JOIN match_decisions d
           ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id
         LEFT JOIN match_season_assignments a
           ON a.run_id=d.run_id AND a.platform_id=d.platform_id AND a.game_id=d.game_id
         WHERE m.platform_id=?2 AND m.game_id=?3",
            params![current.id, p, game],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<bool>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .optional()?
        .ok_or(ApiError::Missing)?;
    let match_data: MatchIngestPayload = serde_json::from_str(&raw)?;
    let estimated_end_ms = estimated_end_ms.unwrap_or_else(|| match_data.estimated_end_ms());
    // 审核中的战报也标注归属，但已发布的归属始终以批次为准。
    let season_id = if season_id.is_some() {
        season_id
    } else {
        let plan = crate::seasons::load(db, &current.id)?;
        (!plan.is_empty()).then(|| season_for(&plan, estimated_end_ms))
    };
    let mut decision: MatchDecision = if let Some(raw) = decision {
        serde_json::from_str(&raw)?
    } else {
        let (ids, accounts) = approved_identities(db, &current.id)?;
        let mut d = scoring::inspect(
            &GameInput {
                game: match_data.clone(),
                manual,
                registered: false,
                overrides: HashMap::new(),
            },
            &accounts,
            &ids,
            &scoring(db)?,
        );
        if d.status == RatingStatus::Rated {
            d.status = RatingStatus::Review;
            d.contribution_quality = ContributionQuality::Unavailable;
        }
        d
    };
    if season_id == Some(0) {
        if decision.status == RatingStatus::Rated {
            decision.status = RatingStatus::Archived;
        }
        decision.prediction = None;
        if !decision.reason_codes.iter().any(|c| c == "PRESEASON") {
            decision.reason_codes.push("PRESEASON".into());
        }
    }
    let auto_recalculation = if recalculation::game_pending(db, &p, game)? {
        decision.reason_codes.retain(|c| c != "PENDING_HISTORY");
        decision.reason_codes.insert(0, "AUTO_RECALCULATING".into());
        Some(recalculation::status(db)?.auto_recalculation)
    } else {
        None
    };
    if manual_game(db, &p, game)? && !decision.reason_codes.iter().any(|c| c == "PENDING_HISTORY") {
        decision.reason_codes.push("PENDING_HISTORY".into());
    }
    if role == AuthRole::Admin
        && has_ingest_conflict(db, &p, game)?
        && !decision.reason_codes.iter().any(|c| c == "INGEST_CONFLICT")
    {
        decision.reason_codes.push("INGEST_CONFLICT".into());
    }
    let mut deltas = HashMap::new();
    for (slot,puuid,member,name,subject,event,contribution) in rows(db,
        "SELECT t.participant_id,t.puuid,t.resolved_player_id,s.display_name,coalesce(e.subject_id,i.subject_id),e.delta_json,c.contribution_json
         FROM match_participants t LEFT JOIN rating_subjects s ON s.run_id=?1 AND s.subject_id=t.resolved_player_id
         LEFT JOIN match_identity_overrides i USING(platform_id,game_id,participant_id)
         LEFT JOIN rating_events e ON e.run_id=?1 AND e.platform_id=t.platform_id AND e.game_id=t.game_id AND e.participant_id=t.participant_id
         LEFT JOIN match_contributions c ON c.run_id=?1 AND c.platform_id=t.platform_id AND c.game_id=t.game_id AND c.participant_id=t.participant_id
         WHERE t.platform_id=?2 AND t.game_id=?3",params![current.id,p,game],|r|Ok((
           r.get::<_,i32>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,
           r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?,r.get::<_,Option<String>>(6)?)))? {
        let mut d:ParticipantRatingDelta=event.map(|s|serde_json::from_str(&s)).transpose()?.unwrap_or_else(||ParticipantRatingDelta{
            participant_id:slot,subject_id:subject.or_else(||member.clone()).unwrap_or_else(||format!("guest:{puuid}")),puuid,
            is_roster_member:member.is_some(),player_id:member.clone(),..Default::default()
        });
        d.display_name=name;
        d.contribution=contribution.map(|s|serde_json::from_str(&s)).transpose()?;
        if season_id == Some(0) || (!d.is_roster_member && role!=AuthRole::Admin) {
            d.event=None;
            d.score_before=None;
            d.score_after=None;
            d.delta=None;
        }
        if !d.is_roster_member && role!=AuthRole::Admin {
            d.subject_id.clear();
        }
        deltas.insert(slot,d);
    }
    let deltas = match_data
        .participants
        .iter()
        .map(|p| deltas.remove(&p.participant_id).ok_or(ApiError::Internal))
        .collect::<Result<Vec<_>>>()?;
    Ok(MatchDetailResponse {
        auto_recalculation,
        review_revision: (role == AuthRole::Admin && current.rule != LEGACY)
            .then_some(current.revision),
        season_id,
        estimated_end_ms: season_id.map(|_| estimated_end_ms),
        run_id: current.id,
        rule_version: current.rule,
        roster_revision: current.roster_revision,
        matched_roster_count: decision.blue_roster + decision.red_roster,
        is_valid_custom: decision.status == RatingStatus::Rated,
        decision,
        match_data,
        manual_override: manual,
        deltas,
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RecordQuery {
    #[serde(alias = "seasonId")]
    pub season_id: Option<i64>,
    #[serde(alias = "championId")]
    pub champion_id: Option<i32>,
    pub page: Option<usize>,
    #[serde(alias = "pageSize")]
    pub page_size: Option<usize>,
    #[serde(alias = "ratedOnly")]
    pub rated_only: bool,
}

pub fn record(db: &Connection, key: &str, query: RecordQuery) -> Result<PlayerRecordResponse> {
    let current = active(db)?;
    let season_id = crate::seasons::scope(db, &current.id, query.season_id)?;
    let player = player_for(db, &current, key, season_id)?;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let limit = sql_count(page_size)?;
    let offset = (page - 1)
        .checked_mul(page_size)
        .and_then(|n| i64::try_from(n).ok())
        .ok_or_else(|| ApiError::Bad("页码过大".into()))?;
    let total_matches = db.query_row(
        "SELECT count(*) FROM (
           SELECT DISTINCT t.platform_id,t.game_id FROM match_participants t
           JOIN match_decisions d ON d.run_id=?3 AND d.platform_id=t.platform_id AND d.game_id=t.game_id
           LEFT JOIN match_season_assignments a ON a.run_id=d.run_id AND a.platform_id=d.platform_id AND a.game_id=d.game_id
           WHERE t.resolved_player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) AND (?4=0 OR d.rated=1)
             AND (?5 IS NULL OR a.season_id=?5)
         )",
        params![player.id, query.champion_id, current.id, query.rated_only, season_id],
        |r| read_count(r, 0),
    )?;
    // 能力和贡献只取目标槽位，荣誉复用已读出的整份原始战报。
    let mut stmt = db.prepare_cached(
        "WITH page AS (
           SELECT t.platform_id,t.game_id,min(t.participant_id) AS participant_id,m.game_creation_ms,a.season_id
           FROM match_participants t JOIN matches m USING(platform_id,game_id)
           JOIN match_decisions d ON d.run_id=?5 AND d.platform_id=t.platform_id AND d.game_id=t.game_id
           LEFT JOIN match_season_assignments a ON a.run_id=d.run_id AND a.platform_id=d.platform_id AND a.game_id=d.game_id
           WHERE t.resolved_player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) AND (?6=0 OR d.rated=1)
             AND (?7 IS NULL OR a.season_id=?7)
           GROUP BY t.platform_id,t.game_id
           ORDER BY m.game_creation_ms DESC,t.game_id DESC,t.platform_id DESC LIMIT ?3 OFFSET ?4
         )
         SELECT m.raw_detail_json,p.participant_id,d.decision_json,d.manual_override,
                json_extract(e.delta_json,'$.delta'),json_extract(e.delta_json,'$.scoreAfter'),
                json_extract(c.contribution_json,'$.score'),json_extract(c.contribution_json,'$.badge'),p.season_id
         FROM page p JOIN matches m USING(platform_id,game_id)
         JOIN match_decisions d ON d.run_id=?5 AND d.platform_id=p.platform_id AND d.game_id=p.game_id
         LEFT JOIN rating_events e USING(run_id,platform_id,game_id,participant_id)
         LEFT JOIN match_contributions c USING(run_id,platform_id,game_id,participant_id)
         ORDER BY p.game_creation_ms DESC,p.game_id DESC,p.platform_id DESC",
    )?;
    let mut page_rows = stmt.query(params![
        player.id,
        query.champion_id,
        limit,
        offset,
        current.id,
        query.rated_only,
        season_id,
    ])?;
    let mut matches = Vec::new();
    while let Some(row) = page_rows.next()? {
        let game: MatchIngestPayload = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let slot: i32 = row.get(1)?;
        let d: MatchDecision = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let pending_publication = manual_game(db, &game.platform_id, game.game_id)?;
        let recalculating = recalculation::game_pending(db, &game.platform_id, game.game_id)?;
        let honors = match_honors(&game.participants)
            .remove(&slot)
            .unwrap_or_default();
        let my_participant = game
            .participants
            .into_iter()
            .find(|p| p.participant_id == slot)
            .ok_or(ApiError::Internal)?;
        matches.push(PlayerMatchSummary {
            season_id: row.get(8)?,
            platform_id: game.platform_id,
            game_id: game.game_id,
            game_creation_ms: game.game_creation_ms,
            game_duration: game.game_duration,
            game_mode: game.game_mode,
            queue_id: game.queue_id,
            map_id: game.map_id,
            matched_roster_count: d.blue_roster + d.red_roster,
            is_valid_custom: d.status == RatingStatus::Rated,
            rating_status: d.status,
            manual_override: row.get(3)?,
            delta: if season_id == Some(0) {
                None
            } else {
                row.get(4)?
            },
            score_after: if season_id == Some(0) {
                None
            } else {
                row.get(5)?
            },
            contribution_score: row.get(6)?,
            badge: row.get(7)?,
            pending_publication,
            recalculating,
            my_participant,
            honors,
        });
    }
    // 趋势取完整计分历史；仅还原实际参与统计窗口的战报。全量未筛选统计直接取快照。
    let entries=rows(db,
        "SELECT e.platform_id,e.game_id,m.game_creation_ms,t.champion_id,t.win,t.kills,t.deaths,t.assists,
                json_extract(e.delta_json,'$.scoreBefore'),json_extract(e.delta_json,'$.scoreAfter'),
                json_extract(e.delta_json,'$.delta'),json_extract(e.delta_json,'$.contribution.score'),
                json_extract(d.decision_json,'$.blueRoster')+json_extract(d.decision_json,'$.redRoster')
         FROM rating_events e JOIN match_decisions d USING(run_id,platform_id,game_id)
         JOIN matches m USING(platform_id,game_id) JOIN match_participants t USING(platform_id,game_id,participant_id)
         WHERE e.run_id=?1 AND e.subject_id=?2 AND (?3 IS NULL OR t.champion_id=?3)
           AND (?4 IS NULL OR (?4>0 AND EXISTS (SELECT 1 FROM match_season_assignments a
                WHERE a.run_id=e.run_id AND a.platform_id=e.platform_id AND a.game_id=e.game_id AND a.season_id=?4)))
         ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC",
        params![current.id,player.id,query.champion_id,season_id],
        |r|Ok(RatingEntry {
            platform_id:r.get(0)?,game_id:r.get(1)?,game_creation_ms:r.get(2)?,champion_id:r.get(3)?,
            win:r.get(4)?,kills:r.get(5)?,deaths:r.get(6)?,assists:r.get(7)?,score_before:r.get(8)?,
            score_after:r.get(9)?,delta:r.get(10)?,contribution_score:r.get(11)?,matched_roster_count:read_count(r,12)?,
        }),
    )?;
    let recent = if season_id == Some(0) {
        Vec::new()
    } else {
        publication::rated_history_for(
            db,
            &current.id,
            &player.id,
            query.champion_id,
            if query.champion_id.is_none() { 100 } else { -1 },
            season_id,
        )?
    };
    let samples = [0, 100, 50, 20]
        .into_iter()
        .map(|limit| {
            let stats = if limit == 0 && query.champion_id.is_none() {
                player.stats.clone()
            } else {
                let data = recent
                    .iter()
                    .take(if limit == 0 { recent.len() } else { limit })
                    .map(|(g, p)| (g, &g.participants[*p]));
                if current.rule == LEGACY {
                    crate::legacy_v1::aggregate_stats(data)
                } else {
                    stats::aggregate(data)
                }
            };
            StatsSample { limit, stats }
        })
        .collect();
    let champion_counts = rows(
        db,
        "SELECT champion_id,count(*) AS cnt FROM (
           SELECT DISTINCT t.platform_id,t.game_id,t.champion_id FROM match_participants t
           JOIN match_decisions d ON d.run_id=?2 AND d.platform_id=t.platform_id AND d.game_id=t.game_id
           LEFT JOIN match_season_assignments a ON a.run_id=d.run_id AND a.platform_id=d.platform_id AND a.game_id=d.game_id
           WHERE t.resolved_player_id=?1 AND t.champion_id>0 AND (?3=0 OR d.rated=1)
             AND (?4 IS NULL OR a.season_id=?4)
         ) GROUP BY champion_id ORDER BY cnt DESC,champion_id",
        params![player.id, current.id, query.rated_only, season_id],
        |r| {
            Ok(ChampionCount {
                champion_id: r.get(0)?,
                count: read_count(r, 1)?,
            })
        },
    )?;
    Ok(PlayerRecordResponse {
        season_id,
        run_id: current.id,
        rule_version: current.rule,
        roster_revision: current.roster_revision,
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

pub fn guests(db: &Connection) -> Result<Vec<GuestSummary>> {
    let run = active(db)?.id;
    rows(db,"SELECT subject_id,display_name,rating_json FROM rating_subjects JOIN rating_snapshots USING(run_id,subject_id)
        WHERE run_id=?1 AND is_member=0 AND subject_id NOT LIKE 'guest:temporary:%'
        ORDER BY json_extract(rating_json,'$.gamesCount') DESC,subject_id",[run],
        |r|Ok((r.get(0)?,r.get(1)?,r.get::<_,String>(2)?)))?.into_iter().map(|(subject_id,account_label,raw)| {
        let r:PlayerRating=serde_json::from_str(&raw)?;
        Ok(GuestSummary{subject_id,account_label,games_count:r.games_count,display_score:r.display_score})
    }).collect()
}

pub fn audit_log(db: &Connection) -> Result<Vec<AuditEntry>> {
    rows(
        db,
        "SELECT action,reason,created_at,role FROM admin_audit_log ORDER BY id DESC LIMIT 200",
        [],
        |r| {
            Ok(AuditEntry {
                action: r.get(0)?,
                reason: r.get(1)?,
                created_at: r.get(2)?,
                role: r.get(3)?,
            })
        },
    )
}

pub fn reviews(db: &Connection) -> Result<Vec<ReviewItem>> {
    let current = active(db)?;
    let candidates=rows(db,"SELECT m.platform_id,m.game_id,m.game_creation_ms,
        (SELECT reason FROM ingest_conflicts c WHERE c.platform_id=m.platform_id AND c.game_id=m.game_id AND c.resolved_at IS NULL ORDER BY id DESC LIMIT 1)
        FROM matches m LEFT JOIN match_decisions d ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id
        WHERE d.run_id IS NULL OR json_extract(d.decision_json,'$.status')='review'
        OR EXISTS (SELECT 1 FROM ingest_conflicts c WHERE c.platform_id=m.platform_id AND c.game_id=m.game_id AND c.resolved_at IS NULL)
        OR EXISTS (SELECT 1 FROM rating_change_sets s WHERE s.published_run IS NULL AND
          (s.change_key IN ('history:'||m.platform_id||':'||m.game_id,'decision:'||m.platform_id||':'||m.game_id,'revision:'||m.platform_id||':'||m.game_id)
          OR substr(s.change_key,1,length('identity:'||m.platform_id||':'||m.game_id||':'))='identity:'||m.platform_id||':'||m.game_id||':'))
        ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC",[&current.id],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,Option<String>>(3)?)))?;
    let mut list = Vec::new();
    for (p, g, start, conflict) in candidates {
        if conflict.is_none() && recalculation::game_pending(db, &p, g)? && !manual_game(db, &p, g)?
        {
            continue;
        }
        let detail = detail(db, &p, g, AuthRole::Admin)?;
        let d = detail.decision;
        // 明确不满足对局硬条件时无需人工决定，冲突证据仍可在详情查阅。
        if d.status == RatingStatus::Archived
            && d.reason_codes.iter().any(|code| {
                matches!(
                    code.as_str(),
                    "UNSUPPORTED_MODE" | "NOT_5V5" | "TOO_SHORT" | "EARLY_SURRENDER"
                )
            })
        {
            continue;
        }
        if conflict.is_none()
            && (d.status != RatingStatus::Review || detail.auto_recalculation.is_some())
            && !d.reason_codes.iter().any(|c| c == "PENDING_HISTORY")
        {
            continue;
        }
        let proximity=db.query_row("SELECT count(DISTINCT e.subject_id) AS overlap,abs(m.game_creation_ms-?4) AS ms
           FROM rating_events e JOIN matches m USING(platform_id,game_id)
           WHERE e.run_id=?1 AND e.platform_id=?2 AND e.game_id!=?3 AND m.game_creation_ms BETWEEN ?4-5400000 AND ?4+5400000
           AND (?5 IS NULL OR (?5>0 AND EXISTS (SELECT 1 FROM match_season_assignments a
               WHERE a.run_id=e.run_id AND a.platform_id=e.platform_id AND a.game_id=e.game_id AND a.season_id=?5)))
           AND e.subject_id IN (SELECT coalesce(i.subject_id,t.resolved_player_id,'guest:'||t.puuid) FROM match_participants t
                LEFT JOIN match_identity_overrides i USING(platform_id,game_id,participant_id)
                WHERE t.platform_id=?2 AND t.game_id=?3)
           GROUP BY e.game_id HAVING overlap>=8 ORDER BY overlap DESC,ms ASC,e.game_id DESC LIMIT 1",params![current.id,p,g,start,detail.season_id],
           |r|Ok((read_count(r,0)?,r.get::<_,i64>(1)?))).optional()?;
        let mut reason = d.explanation();
        if let Some(c) = conflict {
            reason.push_str(&format!("：{c}"));
        }
        list.push(ReviewItem {
            platform_id: p,
            game_id: g,
            game_creation_ms: start,
            blue_roster: d.blue_roster,
            red_roster: d.red_roster,
            reason,
            overlap: proximity.map_or(0, |(n, _)| n),
            minutes_apart: proximity.map(|(_, ms)| ms / 60_000),
        });
    }
    list.sort_by_key(|item| {
        (
            std::cmp::Reverse(item.overlap),
            item.minutes_apart.unwrap_or(i64::MAX),
        )
    });
    Ok(list)
}
