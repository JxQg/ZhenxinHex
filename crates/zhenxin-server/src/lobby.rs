//! Registration is server-timed evidence of the account set, not proof of who played.
use crate::{
    db::{self, active, audit, now, rows},
    error::{ApiError, Result},
    publication::{self, LEGACY},
    scoring,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};
use zhenxin_core::*;

const WINDOW_MS: i64 = 30 * 60_000;

pub(crate) fn platform(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 32
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ApiError::Bad("无效的平台代码".into()));
    }
    Ok(value.to_ascii_uppercase())
}

fn registration(row: &Row<'_>) -> rusqlite::Result<(LobbyRegistration, String)> {
    Ok((
        LobbyRegistration {
            id: row.get(0)?,
            platform_id: row.get(1)?,
            created_at: row.get(3)?,
            expires_at: row.get(4)?,
            state: row.get(5)?,
            game_id: row.get(6)?,
            ..Default::default()
        },
        row.get(2)?,
    ))
}

pub fn register(
    db: &Connection,
    mut req: RegistrationRequest,
    role: AuthRole,
) -> Result<LobbyRegistration> {
    let p = platform(&req.platform_id)?;
    req.puuids.sort_unstable();
    if req.puuids.len() != 10
        || req.puuids.windows(2).any(|w| w[0] == w[1])
        || req.puuids.iter().any(|id| !valid_capture_account(id))
    {
        return Err(ApiError::Bad("登记需要十个不同且完整的参赛账号".into()));
    }
    let created = now();
    let key = serde_json::to_string(&req.puuids)?;
    let existing = db.query_row("SELECT id,platform_id,puuids_json,created_at,expires_at,state,game_id FROM lobby_registrations
        WHERE platform_id=?1 AND puuids_json=?2 AND state='open' AND expires_at>?3 ORDER BY created_at DESC LIMIT 1", params![p,key,created], registration).optional()?;
    if let Some((mut old, _)) = existing {
        old.puuids = req.puuids;
        return Ok(old);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let expires = created + WINDOW_MS;
    db.execute("INSERT INTO lobby_registrations(id,platform_id,puuids_json,created_at,expires_at,role,state) VALUES(?1,?2,?3,?4,?5,?6,'open')",
        params![id,p,key,created,expires,db::role_name(role)])?;
    audit(db, db::role_name(role), "lobby:register", "登记十人阵容")?;
    publication::bump(db)?;
    Ok(LobbyRegistration {
        id,
        platform_id: p,
        puuids: req.puuids,
        created_at: created,
        expires_at: expires,
        state: "open".into(),
        game_id: None,
    })
}

pub fn status(db: &Connection, id: &str) -> Result<LobbyRegistration> {
    let (mut reg, accounts) = db
        .query_row(
            "SELECT id,platform_id,puuids_json,created_at,expires_at,state,game_id FROM lobby_registrations WHERE id=?1",
            [id],
            registration,
        )
        .optional()?
        .ok_or(ApiError::Missing)?;
    reg.puuids = serde_json::from_str(&accounts)?;
    // 过期只限制新开局，不改变历史登记证据。延后上传仍按真实开局时间匹配。
    if reg.state == "open" && reg.expires_at <= now() {
        reg.state = "expired".into();
    }
    Ok(reg)
}

pub fn cancel(db: &Connection, id: &str, role: AuthRole) -> Result<()> {
    match status(db, id)?.state.as_str() {
        "cancelled" => Ok(()),
        "open" => {
            db.execute(
                "UPDATE lobby_registrations SET state='cancelled' WHERE id=?1",
                [id],
            )?;
            publication::bump(db)?;
            audit(
                db,
                db::role_name(role),
                "lobby:cancel",
                "取消未使用的十人登记",
            )
        }
        _ => Err(ApiError::Conflict),
    }
}

/// Call only after validating the hard match eligibility conditions.
pub(crate) fn registration_candidates(
    db: &Connection,
    g: &MatchIngestPayload,
) -> Result<Vec<String>> {
    let mut accounts = g
        .participants
        .iter()
        .map(|p| p.puuid.as_str())
        .collect::<Vec<_>>();
    accounts.sort_unstable();
    if accounts.len() != 10
        || accounts.iter().any(|p| !valid_capture_account(p))
        || g.game_creation_ms > now()
    {
        return Ok(Vec::new());
    }
    let key = serde_json::to_string(&accounts)?;
    rows(db,"SELECT id FROM lobby_registrations WHERE platform_id=?1 AND puuids_json=?2 AND created_at<=?3 AND expires_at>?3 AND state='open'",params![g.platform_id,key,g.game_creation_ms],|r|r.get::<_,String>(0))
}

pub(crate) fn consume(db: &Connection, id: &str, game: i64) -> Result<()> {
    if db.execute(
        "UPDATE lobby_registrations SET state='matched',game_id=?1 WHERE id=?2 AND state='open'",
        params![game, id],
    )? != 1
    {
        return Err(ApiError::Conflict);
    }
    audit(
        db,
        "system",
        "lobby:matched",
        "战报开局时刻和十人账号集合吻合",
    )
}

pub(crate) fn match_registration(db: &Connection, g: &MatchIngestPayload) -> Result<bool> {
    let ids = registration_candidates(db, g)?;
    match ids.as_slice() {
        [] => Ok(false),
        [id] => {
            consume(db, id, g.game_id)?;
            Ok(true)
        }
        _ => {
            for id in ids {
                db.execute(
                    "UPDATE lobby_registrations SET state='ambiguous' WHERE id=?1",
                    [id],
                )?;
            }
            audit(
                db,
                "system",
                "lobby:ambiguous",
                "同一战报命中多条登记，未自动确认",
            )?;
            Ok(false)
        }
    }
}

fn label(name: &str, tag: &str) -> String {
    match (name.is_empty(), tag.is_empty()) {
        (true, _) => String::new(),
        (false, true) => name.into(),
        (false, false) => format!("{name}#{tag}"),
    }
}

pub fn resolve(db: &Connection, req: LobbyResolveRequest) -> Result<LobbyResolveResponse> {
    if req.members.len() > 100 {
        return Err(ApiError::Bad("成员过多".into()));
    }
    let current = active(db)?;
    let config = db::rule(db, &current.rule)?;
    let preseason = crate::seasons::scope(db, &current.id, None)? == Some(0);
    let profiles = db::profiles(db, &current.id)?;
    let owners: HashMap<_, _> = profiles
        .iter()
        .flat_map(|p| p.accounts.iter().map(move |a| (a.puuid.as_str(), (p, a))))
        .collect();
    let mut members = Vec::with_capacity(req.members.len());
    let mut guest = db.prepare_cached(
        "SELECT rating_json FROM rating_snapshots WHERE run_id=?1 AND subject_id=?2",
    )?;
    for m in req.members {
        let mut account_label = label(&m.game_name, &m.tag_line);
        let owner = owners.get(m.puuid.as_str());
        if account_label.is_empty() {
            account_label = owner.map_or_else(
                || "未知账号".into(),
                |(_, a)| label(&a.game_name, &a.tag_line),
            );
        }
        let r = if preseason {
            scoring::initial(&config)
        } else if let Some((p, _)) = owner {
            p.rating.clone()
        } else {
            guest
                .query_row(params![current.id, format!("guest:{}", m.puuid)], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or_else(|| scoring::initial(&config))
        };
        members.push(ResolvedLobbyMember {
            puuid: m.puuid,
            player_id: owner.map(|(p, _)| p.id.clone()),
            display_name: owner
                .map_or_else(|| account_label.clone(), |(p, _)| p.display_name.clone()),
            account_label,
            is_roster_member: owner.is_some(),
            score: r.display_score,
            mu: r.mu,
            sigma: r.sigma,
            confidence: r.confidence,
            games_count: r.games_count,
        });
    }
    Ok(LobbyResolveResponse {
        run_id: current.id,
        rule_version: current.rule,
        roster_revision: current.roster_revision,
        members,
        display_base: config.display_base,
    })
}

pub fn balance(db: &Connection, req: BalanceRequest) -> Result<BalanceResponse> {
    balance_with_accounts(db, req).map(|(response, _)| response)
}

pub(crate) fn balance_with_accounts(
    db: &Connection,
    req: BalanceRequest,
) -> Result<(BalanceResponse, HashMap<String, String>)> {
    let current = active(db)?;
    if req.run_id != current.id || req.roster_revision != current.roster_revision {
        return Err(ApiError::Conflict);
    }
    if current.rule == LEGACY {
        return Err(ApiError::Bad(
            "当前为 V1 只读快照，发布 V2 后方可分组".into(),
        ));
    }
    if !(2..=10).contains(&req.members.len())
        || req.members.iter().any(|m| !valid_capture_account(&m.puuid))
    {
        return Err(ApiError::Bad("分组仅接受 2～10 个完整账号".into()));
    }
    let cfg = db::rule(db, &current.rule)?;
    let season_id = crate::seasons::scope(db, &current.id, None)?;
    let mut resolved = resolve(
        db,
        LobbyResolveRequest {
            members: req.members,
        },
    )?;
    // The manual picker falls back to the published player ID if no account is bound.
    // Live accounts always take precedence over that fallback.
    let unbound: HashMap<_, _> = db::profiles(db, &current.id)?
        .into_iter()
        .filter(|p| p.accounts.is_empty())
        .map(|p| (p.id.clone(), p))
        .collect();
    for m in &mut resolved.members {
        if let Some(p) = unbound
            .get(&m.puuid)
            .filter(|_| m.player_id.is_none() && m.games_count == 0)
        {
            m.player_id = Some(p.id.clone());
            m.display_name.clone_from(&p.display_name);
            m.is_roster_member = true;
            if season_id != Some(0) {
                (m.score, m.mu, m.sigma) = (p.rating.display_score, p.rating.mu, p.rating.sigma);
            }
        }
    }
    let mut keys = HashMap::new();
    let mut external = HashMap::new();
    let mut accounts = HashMap::new();
    let mut members = Vec::new();
    for m in resolved.members {
        let (key, id) = m.player_id.map_or_else(
            || (m.puuid.clone(), format!("guest:{}", m.puuid)),
            |id| (id.clone(), id),
        );
        if keys.insert(key.clone(), id.clone()).is_some() {
            return Err(ApiError::Bad("房间中同一实际玩家出现多次".into()));
        }
        accounts.insert(key.clone(), m.puuid);
        external.insert(id.clone(), key.clone());
        let adjustment = req.adjustments.get(&key).copied().unwrap_or_default();
        if !(-1000..=1000).contains(&adjustment) || adjustment % 25 != 0 {
            return Err(ApiError::Bad("临时调分须为 ±1000 内的 25 分倍数".into()));
        }
        let score = m
            .score
            .checked_add(adjustment)
            .ok_or_else(|| ApiError::Bad("临时分数超出范围".into()))?;
        members.push(BalanceMember {
            id,
            name: m.display_name,
            score,
            mu: m.mu + f64::from(adjustment) / cfg.display_scale,
            sigma: m.sigma,
            is_roster_member: m.is_roster_member,
        });
    }
    if req.adjustments.keys().any(|k| !keys.contains_key(k)) {
        return Err(ApiError::Bad("临时调分引用了不在房间的成员".into()));
    }
    let key = |s: &String| {
        keys.get(s)
            .cloned()
            .ok_or_else(|| ApiError::Bad("分组约束引用了不在房间的成员".into()))
    };
    let pairs = |v: &[(String, String)]| {
        v.iter()
            .map(|(a, b)| Ok((key(a)?, key(b)?)))
            .collect::<Result<Vec<_>>>()
    };
    let locks = |v: &[String]| v.iter().map(key).collect::<Result<Vec<_>>>();
    let constraints = BalanceConstraints {
        same_team: pairs(&req.constraints.same_team)?,
        split_pairs: pairs(&req.constraints.split_pairs)?,
        locked_blue: locks(&req.constraints.locked_blue)?,
        locked_red: locks(&req.constraints.locked_red)?,
    };
    let requested: HashSet<_> = members.iter().map(|m| m.id.as_str()).collect();
    let mut recent = Vec::<Vec<(String, i32)>>::new();
    let mut last = None;
    for (p,g,id,team) in rows(db,"SELECT e.platform_id,e.game_id,e.subject_id,t.team_id FROM rating_events e
        JOIN matches m USING(platform_id,game_id) JOIN match_participants t USING(platform_id,game_id,participant_id)
        WHERE e.run_id=?1 AND (?2 IS NULL OR (?2>0 AND EXISTS (
            SELECT 1 FROM match_season_assignments a WHERE a.run_id=e.run_id
              AND a.platform_id=e.platform_id AND a.game_id=e.game_id AND a.season_id=?2
        ))) ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC,t.participant_id",params![current.id,season_id],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i32>(3)?)))? {
        if !requested.contains(id.as_str()){continue;}
        let game=(p,g);
        if last.as_ref()!=Some(&game){recent.push(Vec::new());last=Some(game);}
        recent.last_mut().ok_or(ApiError::Internal)?.push((id,team));
    }
    let mut plans =
        scoring::balance(&members, &constraints, &recent, &cfg).map_err(ApiError::Bad)?;
    for plan in &mut plans {
        plan.simulated |= req.adjustments.values().any(|v| *v != 0);
        for m in plan
            .blue
            .members
            .iter_mut()
            .chain(plan.red.members.iter_mut())
        {
            m.id = external.get(&m.id).ok_or(ApiError::Internal)?.clone();
        }
    }
    Ok((
        BalanceResponse {
            run_id: current.id,
            rule_version: current.rule,
            roster_revision: current.roster_revision,
            plans,
        },
        accounts,
    ))
}
