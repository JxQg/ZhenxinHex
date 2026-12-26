use crate::{
    capture::{self, MergeResult},
    db::*,
    error::{ApiError, Result},
    lobby,
    publication::{self, Change, LEGACY},
    rating_jobs,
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
        if owner_in_active {
            return Err(ApiError::ConflictMsg(format!(
                "该账号已暂存绑定到名单成员「{existing_name}」，正在等待管理员试算并发布"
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
            profile.pending_review = true;
            return Ok(profile);
        }
        return Err(ApiError::ConflictMsg(format!(
            "该账号已以「{existing_name}」提交加入名单，正在等待管理员试算并发布"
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
        let msg = if existing_id == id {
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
    finish_profile(
        db,
        id,
        affects_history(db, puuid)? || official_owner.is_some_and(|owner| owner != id),
        role,
        "登记玩家或绑定账号",
    )?
    .ok_or(ApiError::Missing)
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

const MAX_BACKFILL_ATTEMPTS: i64 = 3;

pub fn known(db: &Connection, req: KnownIdsRequest) -> Result<KnownIdsResponse> {
    let platform = lobby::platform(&req.platform_id)?;
    let mut stmt=db.prepare_cached("SELECT m.raw_detail_json,coalesce(a.attempts,0) FROM matches m LEFT JOIN backfill_attempts a USING(platform_id,game_id)
      WHERE m.platform_id=?1 AND m.game_id=?2")?;
    let mut seen = HashSet::new();
    let mut known_game_ids = Vec::new();
    for id in req.game_ids {
        if !seen.insert(id) {
            continue;
        }
        if let Some((raw, attempts)) = stmt
            .query_row(params![platform, id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()?
        {
            if attempts >= MAX_BACKFILL_ATTEMPTS
                || !capture::needs_backfill(&serde_json::from_str(&raw)?)
            {
                known_game_ids.push(id);
            }
        }
    }
    Ok(KnownIdsResponse { known_game_ids })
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
    capture::validate_report(g).map_err(|message| ApiError::Bad(message.into()))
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
    let profiles = profiles(db, run)?;
    let accounts = profiles
        .iter()
        .flat_map(|p| {
            p.accounts
                .iter()
                .map(move |a| (a.puuid.clone(), p.id.clone()))
        })
        .collect();
    Ok((profiles.into_iter().map(|p| p.id).collect(), accounts))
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
    for g in &mut req.matches {
        validate(g)?;
    }
    req.matches.sort_by(|a, b| {
        (a.game_creation_ms, a.game_id, &a.platform_id).cmp(&(
            b.game_creation_ms,
            b.game_id,
            &b.platform_id,
        ))
    });
    let current = active(db)?;
    let legacy = current.rule == LEGACY;
    let cfg = if legacy {
        publication::candidate_config(db)?
    } else {
        rule(db, &current.rule)?
    };
    let (ids, accounts) = approved_identities(db, &current.id)?;
    let mut pending: HashMap<_, _> = publication::pending(db)?
        .into_iter()
        .filter_map(|c| match c {
            Change::Revision(k, id) => Some((k, id)),
            _ => None,
        })
        .collect();
    let cutoff:Option<(i64,i64,String)>=db.query_row("SELECT m.game_creation_ms,m.game_id,m.platform_id FROM match_decisions d JOIN matches m USING(platform_id,game_id)
       WHERE d.run_id=?1 AND d.rated=1 ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT 1",[&current.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let mut result = IngestResponse {
        received: req.matches.len(),
        ..Default::default()
    };
    let mut automatic = false;
    let mut refresh_stats = HashSet::new();
    for game in req.matches {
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
            if capture::needs_backfill(&old) {
                db.execute("INSERT INTO backfill_attempts VALUES(?1,?2,1) ON CONFLICT(platform_id,game_id) DO UPDATE SET attempts=min(attempts+1,?3)",params![key.0,key.1,MAX_BACKFILL_ATTEMPTS])?;
            }
            let staged = pending.get(&key);
            let merge = if let Some(id) = staged {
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
                        publication::bump(db)?;
                        result.conflicts += 1;
                    } else {
                        result.skipped_existing += 1;
                    }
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
                    let revision = new_revision(db, &g, false)?;
                    publication::stage(
                        db,
                        Change::Revision(key.clone(), revision),
                        "system",
                        "补传影响历史评分或参赛身份",
                    )?;
                    pending.insert(key, revision);
                    result.pending_review += 1;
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
        check_registration(db, &mut input, &ids, &accounts, &cfg)?;
        let g = &input.game;
        let decision = scoring::inspect(&input, &accounts, &ids, &cfg);
        if decision.status == RatingStatus::Rated
            && !legacy
            && cutoff
                .as_ref()
                .is_none_or(|k| (g.game_creation_ms, g.game_id, &g.platform_id) > (k.0, k.1, &k.2))
        {
            automatic = true;
            result.valid_custom += 1;
            continue;
        }
        let late = decision.status == RatingStatus::Rated;
        if late {
            publication::stage(
                db,
                Change::History(key),
                "system",
                if legacy {
                    "等待 V2 迁移发布"
                } else {
                    "早于或等于最后一次正式结算，须重放历史"
                },
            )?;
        } else {
            publication::bump(db)?;
        }
        if late || decision.status == RatingStatus::Review {
            result.pending_review += 1;
        }
        // A pending game has a public battle report, but its candidate events must not leak.
        let mut computed = if late {
            let mut decision = decision;
            decision.status = RatingStatus::Review;
            decision.contribution_quality = ContributionQuality::Unavailable;
            decision.reason_codes.insert(0, "PENDING_HISTORY".into());
            scoring::GameResult {
                platform_id: g.platform_id.clone(),
                game_id: g.game_id,
                decision,
                deltas: Vec::new(),
            }
        } else {
            scoring::replay(std::slice::from_ref(&input), &accounts, &ids, &cfg)
                .games
                .pop()
                .ok_or(ApiError::Internal)?
        };
        if legacy && computed.decision.status == RatingStatus::Archived {
            computed.decision.reason_codes.push("LEGACY".into());
        }
        publication::save_game(db, &current.id, revision, &input, &computed, legacy)?;
    }
    if automatic {
        rating_jobs::automatic(db)?;
        result.recomputed = true;
    } else if result.inserted > 0 || result.updated_existing > 0 {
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
    Ok(result)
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
        let d = scoring::inspect(g, &input.accounts, &ids, &input.config);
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
    let (raw,decision,manual): (String,Option<String>,Option<bool>) = db.query_row(
        "SELECT m.raw_detail_json,d.decision_json,m.manual_override FROM matches m LEFT JOIN match_decisions d
         ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id WHERE m.platform_id=?2 AND m.game_id=?3",
         params![current.id,p,game],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(ApiError::Missing)?;
    let match_data: MatchIngestPayload = serde_json::from_str(&raw)?;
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
    if pending_game(db, &p, game)? && !decision.reason_codes.iter().any(|c| c == "PENDING_HISTORY")
    {
        decision.reason_codes.push("PENDING_HISTORY".into());
    }
    if role == AuthRole::Admin && db.query_row(
        "SELECT EXISTS(SELECT 1 FROM ingest_conflicts WHERE platform_id=?1 AND game_id=?2 AND resolved_at IS NULL)",
        params![p,game], |r| r.get::<_,bool>(0),
    )? {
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
        if !d.is_roster_member && role!=AuthRole::Admin {
            d.event=None;
            d.score_before=None;
            d.score_after=None;
            d.delta=None;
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
    let player = player(db, key)?;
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
           WHERE t.resolved_player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) AND (?4=0 OR d.rated=1)
         )",
        params![player.id, query.champion_id, current.id, query.rated_only],
        |r| read_count(r, 0),
    )?;
    // 每页只取目标槽位的能力和贡献，不为每条摘要重复读取十人的完整详情。
    let mut stmt = db.prepare_cached(
        "WITH page AS (
           SELECT t.platform_id,t.game_id,min(t.participant_id) AS participant_id,m.game_creation_ms
           FROM match_participants t JOIN matches m USING(platform_id,game_id)
           JOIN match_decisions d ON d.run_id=?5 AND d.platform_id=t.platform_id AND d.game_id=t.game_id
           WHERE t.resolved_player_id=?1 AND (?2 IS NULL OR t.champion_id=?2) AND (?6=0 OR d.rated=1)
           GROUP BY t.platform_id,t.game_id
           ORDER BY m.game_creation_ms DESC,t.game_id DESC,t.platform_id DESC LIMIT ?3 OFFSET ?4
         )
         SELECT m.raw_detail_json,p.participant_id,d.decision_json,d.manual_override,
                json_extract(e.delta_json,'$.delta'),json_extract(e.delta_json,'$.scoreAfter'),
                json_extract(c.contribution_json,'$.score'),json_extract(c.contribution_json,'$.badge')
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
    ])?;
    let mut matches = Vec::new();
    while let Some(row) = page_rows.next()? {
        let game: MatchIngestPayload = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let slot: i32 = row.get(1)?;
        let d: MatchDecision = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let pending_publication = pending_game(db, &game.platform_id, game.game_id)?;
        let my_participant = game
            .participants
            .into_iter()
            .find(|p| p.participant_id == slot)
            .ok_or(ApiError::Internal)?;
        matches.push(PlayerMatchSummary {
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
            delta: row.get(4)?,
            score_after: row.get(5)?,
            contribution_score: row.get(6)?,
            badge: row.get(7)?,
            pending_publication,
            my_participant,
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
         ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC",
        params![current.id,player.id,query.champion_id],
        |r|Ok(RatingEntry {
            platform_id:r.get(0)?,game_id:r.get(1)?,game_creation_ms:r.get(2)?,champion_id:r.get(3)?,
            win:r.get(4)?,kills:r.get(5)?,deaths:r.get(6)?,assists:r.get(7)?,score_before:r.get(8)?,
            score_after:r.get(9)?,delta:r.get(10)?,contribution_score:r.get(11)?,matched_roster_count:read_count(r,12)?,
        }),
    )?;
    let recent = publication::rated_history(
        db,
        &current.id,
        &player.id,
        query.champion_id,
        if query.champion_id.is_none() { 100 } else { -1 },
    )?;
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
           WHERE t.resolved_player_id=?1 AND t.champion_id>0 AND (?3=0 OR d.rated=1)
         ) GROUP BY champion_id ORDER BY cnt DESC,champion_id",
        params![player.id, current.id, query.rated_only],
        |r| {
            Ok(ChampionCount {
                champion_id: r.get(0)?,
                count: read_count(r, 1)?,
            })
        },
    )?;
    Ok(PlayerRecordResponse {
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
        let detail = detail(db, &p, g, AuthRole::Admin)?;
        let d = detail.decision;
        if conflict.is_none()
            && d.status != RatingStatus::Review
            && !d.reason_codes.iter().any(|c| c == "PENDING_HISTORY")
        {
            continue;
        }
        let proximity=db.query_row("SELECT count(DISTINCT e.subject_id) AS overlap,abs(m.game_creation_ms-?4) AS ms
           FROM rating_events e JOIN matches m USING(platform_id,game_id)
           WHERE e.run_id=?1 AND e.platform_id=?2 AND e.game_id!=?3 AND m.game_creation_ms BETWEEN ?4-5400000 AND ?4+5400000
           AND e.subject_id IN (SELECT coalesce(i.subject_id,t.resolved_player_id,'guest:'||t.puuid) FROM match_participants t
                LEFT JOIN match_identity_overrides i USING(platform_id,game_id,participant_id)
                WHERE t.platform_id=?2 AND t.game_id=?3)
           GROUP BY e.game_id HAVING overlap>=8 ORDER BY overlap DESC,ms ASC,e.game_id DESC LIMIT 1",params![current.id,p,g,start],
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
