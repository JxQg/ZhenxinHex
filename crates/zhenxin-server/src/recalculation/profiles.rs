//! 自动重算只合并可与生效名单核对的新增，不使用编辑区作为发布基线。
use crate::{
    db,
    error::{ApiError, Result},
    publication::Change,
};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{valid_capture_account, PlayerProfile};

struct Addition {
    profile: PlayerProfile,
    accounts: Vec<String>,
}

pub(crate) fn automatic_profiles(
    db: &Connection,
    run: &str,
    ids: &HashSet<String>,
) -> Result<Vec<PlayerProfile>> {
    let mut official = active_profiles(db, run)?;
    let additions = eligible_additions(db, run, ids, &official)?;
    if additions.len() != ids.len() {
        return Err(ApiError::ConflictMsg(
            "部分名单草稿不是无冲突的纯新增，请核对后由管理员发布".into(),
        ));
    }
    let mut additions: HashMap<_, _> = additions
        .into_iter()
        .map(|addition| (addition.profile.id.clone(), addition.profile))
        .collect();
    for profile in &mut official {
        if let Some(draft) = additions.remove(&profile.id) {
            profile.accounts = draft.accounts;
            profile.updated_at = draft.updated_at;
        }
    }
    official.extend(additions.into_values());
    official.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(official)
}

pub(crate) fn eligible_ids(
    db: &Connection,
    run: &str,
    ids: &HashSet<String>,
) -> Result<HashSet<String>> {
    let official = active_profiles(db, run)?;
    Ok(eligible_additions(db, run, ids, &official)?
        .into_iter()
        .map(|addition| addition.profile.id)
        .collect())
}

/// 在编辑区写入前检查；已确认的单局纠正优先于账号的名单归属。
pub(crate) fn ensure_no_collision(db: &Connection, run: &str, id: &str, puuid: &str) -> Result<()> {
    if !valid_capture_account(puuid) {
        return Err(ApiError::Bad("账号标识无效".into()));
    }
    let official = active_profiles(db, run)?;
    let candidates = candidate_additions(db, run, &HashSet::from([id.to_owned()]), &official)?;
    let mut accounts = added_accounts(&candidates);
    accounts.insert(puuid, id);
    if !collisions(db, run, &accounts, Some(puuid))?.is_empty() {
        return Err(ApiError::ConflictMsg(
            "该账号与该成员的其他账号或已确认参赛身份在同一场对局中重复，请先核对对局身份".into(),
        ));
    }
    Ok(())
}

fn active_profiles(db: &Connection, run: &str) -> Result<Vec<PlayerProfile>> {
    if db::active(db)?.id != run {
        return Err(ApiError::ConflictMsg("生效名单已更新，请重试".into()));
    }
    db::profiles(db, run)
}

fn added_accounts(additions: &[Addition]) -> HashMap<&str, &str> {
    additions
        .iter()
        .flat_map(|addition| {
            addition
                .accounts
                .iter()
                .map(|puuid| (puuid.as_str(), addition.profile.id.as_str()))
        })
        .collect()
}

fn eligible_additions(
    db: &Connection,
    run: &str,
    ids: &HashSet<String>,
    official: &[PlayerProfile],
) -> Result<Vec<Addition>> {
    let mut additions = candidate_additions(db, run, ids, official)?;
    let rejected = collisions(db, run, &added_accounts(&additions), None)?;
    additions.retain(|addition| !rejected.contains(&addition.profile.id));
    Ok(additions)
}

fn candidate_additions(
    db: &Connection,
    run: &str,
    ids: &HashSet<String>,
    official: &[PlayerProfile],
) -> Result<Vec<Addition>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // v0.7.0 会覆盖待审行，却会追加独立审计。这里只认服务端为资料更新、解绑和删除
    // 写入的固定审计事件。上次发布是边界，不比较毫秒时间，也不使用草稿原因或成员备注。
    let pending = db::rows(
        db,
        "WITH unsafe_edits AS MATERIALIZED (
           SELECT action,max(id) AS id FROM admin_audit_log WHERE role='admin'
             AND action GLOB 'profile:*' AND reason IN ('更新名单资料','解除账号绑定','从名单移除玩家')
           GROUP BY action
         )
         SELECT wanted.value,c.change_json
         FROM json_each(?1) wanted
         JOIN rating_change_sets c ON c.change_key='profile:'||wanted.value
         LEFT JOIN unsafe_edits a ON a.action=c.change_key
         WHERE c.published_run IS NULL AND (a.id IS NULL OR a.id <= coalesce((
               SELECT max(marker.id) FROM rating_change_sets previous
               JOIN admin_audit_log marker ON marker.action='publish:'||previous.published_run
               WHERE previous.change_key=c.change_key
             ),0))",
        [serde_json::to_string(ids)?],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?
    .into_iter()
    .filter_map(|(id, json)| match serde_json::from_str::<Change>(&json) {
        Ok(Change::Profile(profile)) if profile == id => Some(id),
        _ => None,
    })
    .collect::<HashSet<_>>();
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let by_id: HashMap<_, _> = official.iter().map(|p| (p.id.as_str(), p)).collect();
    let names: HashSet<_> = official.iter().map(|p| p.display_name.as_str()).collect();
    let mut prior_member = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM rating_subjects s JOIN rating_runs r ON r.id=s.run_id
                       WHERE s.subject_id=?1
                         AND (s.run_id=?2 OR (r.status='published' AND s.is_member=1)))
             OR EXISTS(SELECT 1 FROM players WHERE id=?1)",
    )?;
    let mut prior_owner = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM rating_runs r JOIN subject_accounts a ON a.run_id=r.id
                       WHERE (r.status='published' OR r.id=?2) AND a.puuid=?1)
             OR EXISTS(SELECT 1 FROM player_accounts WHERE puuid=?1)",
    )?;
    let mut additions = Vec::new();
    'draft: for draft in db::editable_profiles(db)? {
        if !pending.contains(&draft.id)
            || draft.accounts.iter().filter(|a| a.is_primary).count() != 1
        {
            continue;
        }
        let added: Vec<_> = if let Some(old) = by_id.get(draft.id.as_str()) {
            if draft.display_name != old.display_name
                || draft.note != old.note
                || draft.created_at != old.created_at
                || draft.accounts.len() <= old.accounts.len()
            {
                continue;
            }
            let new_by_puuid: HashMap<_, _> = draft
                .accounts
                .iter()
                .map(|a| (a.puuid.as_str(), a))
                .collect();
            let old_puuids: HashSet<_> = old.accounts.iter().map(|a| a.puuid.as_str()).collect();
            let added: Vec<_> = draft
                .accounts
                .iter()
                .filter(|a| !old_puuids.contains(a.puuid.as_str()))
                .collect();
            let primary_added = added.iter().any(|a| a.is_primary);
            for before in &old.accounts {
                let Some(after) = new_by_puuid.get(before.puuid.as_str()) else {
                    continue 'draft;
                };
                if before.platform_id != after.platform_id
                    || before.game_name != after.game_name
                    || before.tag_line != after.tag_line
                    || (if primary_added && before.is_primary {
                        after.is_primary
                    } else {
                        before.is_primary != after.is_primary
                            || before.updated_at != after.updated_at
                    })
                {
                    continue 'draft;
                }
            }
            added
        } else {
            if draft.accounts.len() != 1
                || draft.id.starts_with("guest:")
                || draft.display_name.trim() != draft.display_name
                || !(1..=100).contains(&draft.display_name.chars().count())
                || names.contains(draft.display_name.as_str())
                || prior_member.query_row(params![draft.id, run], |row| row.get::<_, bool>(0))?
            {
                continue;
            }
            draft.accounts.iter().collect()
        };
        let mut puuids = Vec::with_capacity(added.len());
        for account in added {
            if !valid_capture_account(&account.puuid)
                || !crate::lobby::platform(&account.platform_id)
                    .is_ok_and(|platform| platform == account.platform_id)
                || prior_owner
                    .query_row(params![account.puuid, run], |row| row.get::<_, bool>(0))?
            {
                continue 'draft;
            }
            puuids.push(account.puuid.clone());
        }
        additions.push(Addition {
            profile: draft,
            accounts: puuids,
        });
    }
    Ok(additions)
}

fn collisions(
    db: &Connection,
    run: &str,
    accounts: &HashMap<&str, &str>,
    proposed: Option<&str>,
) -> Result<HashSet<String>> {
    if accounts.is_empty() {
        return Ok(HashSet::new());
    }
    // 每份战报单独分组，避免把同一局不同修订的席位拼成撞号。
    // 不使用 resolved_player_id（已派生的索引），不读取待审的单局身份纠正。
    Ok(db::rows(
        db,
        "WITH additions AS (SELECT key AS puuid,value AS owner FROM json_each(?1)),
         affected AS (
           SELECT p.platform_id,p.game_id FROM additions a
           JOIN match_participants p ON p.puuid=a.puuid WHERE ?3 IS NULL OR a.puuid=?3
           UNION
           SELECT i.platform_id,i.game_id FROM match_identity_overrides i
           JOIN additions a ON i.subject_id='guest:'||a.puuid WHERE ?3 IS NULL OR a.puuid=?3
         ), pending_revisions AS MATERIALIZED (
           SELECT change_key,change_json FROM rating_change_sets
           WHERE published_run IS NULL AND change_key GLOB 'revision:*'
         ), reports AS (
           SELECT p.platform_id,p.game_id,NULL AS revision,p.participant_id,p.puuid
           FROM affected JOIN match_participants p USING(platform_id,game_id)
           UNION ALL
           SELECT r.platform_id,r.game_id,r.id,json_extract(p.value,'$.participantId'),json_extract(p.value,'$.puuid')
           FROM pending_revisions c JOIN match_revisions r ON r.id=json_extract(c.change_json,'$.Revision[1]')
           JOIN json_each(r.payload_json,'$.participants') p
           WHERE c.change_key='revision:'||r.platform_id||':'||r.game_id
             AND json_extract(c.change_json,'$.Revision[0][0]')=r.platform_id
             AND json_extract(c.change_json,'$.Revision[0][1]')=r.game_id
         ), seats AS (
           SELECT p.platform_id,p.game_id,p.revision,i.subject_id,
             CASE WHEN i.subject_id IS NULL THEN p.puuid
                  WHEN substr(i.subject_id,1,6)='guest:' THEN substr(i.subject_id,7) END AS puuid
           FROM reports p LEFT JOIN match_identity_overrides i USING(platform_id,game_id,participant_id)
         ), resolved AS (
           SELECT s.platform_id,s.game_id,s.revision,coalesce(a.owner,b.subject_id,s.subject_id) AS owner,
             a.owner IS NOT NULL AND b.subject_id IS NOT a.owner AND (?3 IS NULL OR a.puuid=?3) AS changed
           FROM seats s LEFT JOIN additions a USING(puuid)
           LEFT JOIN subject_accounts b ON b.run_id=?2 AND b.puuid=s.puuid
         )
         SELECT owner FROM resolved WHERE owner IS NOT NULL
         GROUP BY platform_id,game_id,revision,owner HAVING count(*)>1 AND max(changed)",
        params![serde_json::to_string(accounts)?, run, proposed],
        |row| row.get(0),
    )?
    .into_iter()
    .collect())
}

#[cfg(test)]
mod tests;
