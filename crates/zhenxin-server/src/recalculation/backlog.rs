//! 从旧审核积压中只接管能用正式输入独立证明安全的变更。
use crate::{
    capture::{self, MergeResult},
    db,
    error::Result,
    lobby,
    publication::{self, Change, GameKey},
    scoring::{self, GameInput},
    seasons,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{season_for, valid_capture_account, MatchIngestPayload, RatingStatus};

/// 调用方已在启动写事务内检查迁移标记和 V1 快照。
pub(super) fn migrate(db: &Connection) -> Result<()> {
    let current = db::active(db)?;
    let pending_ids = db::rows(
        db,
        "SELECT substr(change_key,9) FROM rating_change_sets
         WHERE published_run IS NULL AND change_key GLOB 'profile:*'",
        [],
        |r| r.get(0),
    )?
    .into_iter()
    .collect();
    let allowed = super::profiles::eligible_ids(db, &current.id, &pending_ids)?;
    let profiles = super::profiles::automatic_profiles(db, &current.id, &allowed)?;
    let ids = profiles.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    let accounts = profiles
        .into_iter()
        .flat_map(|p| p.accounts.into_iter().map(move |a| (a.puuid, p.id.clone())))
        .collect::<HashMap<_, _>>();
    let config = db::rule(db, &current.rule)?;
    let mut schedule = seasons::load(db, &current.id)?;
    if let Some(season) = schedule.last_mut() {
        season.min_duration_secs = config.min_duration_secs;
    }

    let mut queue = allowed
        .into_iter()
        .map(|id| (Change::Profile(id), false))
        .collect::<Vec<_>>();
    queue.sort_unstable_by_key(|(change, _)| change.key());
    let mut claimed = HashSet::new();

    let mut stmt = db.prepare(
        "SELECT m.platform_id,m.game_id,r.payload_json,m.manual_override,
                h.change_json,s.change_json,coalesce(d.rated,0),
                EXISTS(SELECT 1 FROM lobby_registrations l
                       WHERE l.platform_id=m.platform_id AND l.game_id=m.game_id AND l.state='matched')
         FROM matches m
         JOIN match_revisions r ON r.platform_id=m.platform_id AND r.game_id=m.game_id AND r.active=1
         LEFT JOIN match_decisions d ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id
         LEFT JOIN rating_change_sets h ON h.published_run IS NULL
           AND h.change_key='history:'||m.platform_id||':'||m.game_id
         LEFT JOIN rating_change_sets s ON s.published_run IS NULL
           AND s.change_key='revision:'||m.platform_id||':'||m.game_id
         WHERE (h.id IS NOT NULL OR s.id IS NOT NULL
                OR (d.rated=0 AND json_extract(d.decision_json,'$.status')='review'))
           AND NOT EXISTS(SELECT 1 FROM ingest_conflicts c WHERE c.platform_id=m.platform_id
                          AND c.game_id=m.game_id AND c.resolved_at IS NULL)
           AND NOT EXISTS(SELECT 1 FROM rating_change_sets p WHERE p.published_run IS NULL
             AND (p.change_key IN ('decision:'||m.platform_id||':'||m.game_id,
                                  'conflict:'||m.platform_id||':'||m.game_id)
               OR (p.change_key >= 'identity:'||m.platform_id||':'||m.game_id||':'
               AND p.change_key <  'identity:'||m.platform_id||':'||m.game_id||';')))
         ORDER BY m.game_creation_ms,m.game_id,m.platform_id",
    )?;
    let mut games = stmt.query([&current.id])?;
    while let Some(row) = games.next()? {
        let key: GameKey = (row.get(0)?, row.get(1)?);
        let Some(base) = read_report(&row.get::<_, String>(2)?, &key) else {
            continue;
        };
        let manual: Option<bool> = row.get(3)?;
        let staged_history: Option<String> = row.get(4)?;
        let revision: Option<String> = row.get(5)?;
        let was_rated: bool = row.get(6)?;
        let registered: bool = row.get(7)?;
        let history = Change::History(key.clone());
        if let Some(json) = &staged_history {
            if manual.is_some()
                || was_rated
                || !matches!(serde_json::from_str(json), Ok(Change::History(staged_key)) if staged_key == key)
            {
                continue;
            }
        }
        let (game, revision) = if let Some(json) = revision {
            let Ok(Change::Revision(staged_key, revision)) = serde_json::from_str(&json) else {
                continue;
            };
            if staged_key != key {
                continue;
            }
            let Some(next) = safe_revision(db, &key, &base, revision)? else {
                continue;
            };
            (next, Some(Change::Revision(staged_key, revision)))
        } else {
            if manual.is_some() || was_rated {
                continue;
            }
            (base, None)
        };
        let mut rule = config.clone();
        let mut preseason = false;
        if !schedule.is_empty() {
            let id = season_for(&schedule, game.estimated_end_ms());
            let Some(season) = schedule.iter().find(|s| s.id == id) else {
                continue;
            };
            preseason = id == 0;
            rule.min_duration_secs = season.min_duration_secs;
        }
        let overrides: HashMap<_, _> = db::rows(
            db,
            "SELECT participant_id,subject_id FROM match_identity_overrides
             WHERE platform_id=?1 AND game_id=?2",
            params![key.0, key.1],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
        )?
        .into_iter()
        .map(|(slot, subject)| {
            let member = subject.strip_prefix("guest:").and_then(|p| accounts.get(p));
            (slot, member.cloned().unwrap_or(subject))
        })
        .collect();
        let input = GameInput {
            game,
            manual,
            registered,
            overrides,
        };
        let decision = scoring::inspect(&input, &accounts, &ids, &rule);
        let rated = decision.status == RatingStatus::Rated;
        let insufficient = decision
            .reason_codes
            .iter()
            .any(|c| c == "INSUFFICIENT_ROSTER");
        // 顺序与正式重放一致，每条未使用登记至多支持一局。这里不消费登记。
        let matched = if !preseason && !registered && (rated || insufficient) {
            match lobby::registration_candidates(db, &input.game)?.as_slice() {
                [id] if !claimed.contains(id) => Some(id.clone()),
                _ => None,
            }
        } else {
            None
        };
        let eligible = !preseason && (rated || matched.is_some());
        if let Some(revision) = revision {
            // 纯补证可为后续转正保留证据，也可用于预赛季复盘；不能消费一条仍需审核的 History。
            let evidence_only = staged_history.is_none()
                && (preseason || decision.status == RatingStatus::Review)
                && distinct_known_subjects(&input, &accounts, &ids);
            if (eligible || evidence_only) && manual != Some(false) {
                if staged_history.is_some() {
                    queue.push((history, false));
                }
                queue.push((revision, false));
            } else {
                continue;
            }
        } else if eligible {
            queue.push((history, staged_history.is_none()));
        } else {
            continue;
        }
        if let Some(id) = matched {
            claimed.insert(id);
        }
    }
    drop(games);
    drop(stmt);

    for (change, stage) in queue {
        let key = change.key();
        if stage {
            publication::stage(db, change, "system", "升级核对后符合自动计分条件")?;
        }
        super::enqueue(db, &key, "upgrade", false)?;
    }
    Ok(())
}

/// 身份尚缺可留待补齐，但不能把不同席位合并到同一个已知主体。
fn distinct_known_subjects(
    input: &GameInput,
    accounts: &HashMap<String, String>,
    ids: &[String],
) -> bool {
    let mut subjects = HashSet::new();
    input.game.participants.iter().all(|p| {
        if let Some(id) = input.overrides.get(&p.participant_id) {
            (ids.contains(id)
                || id.strip_prefix("guest:").is_some_and(valid_capture_account)
                || id.starts_with("guest:temporary:"))
                && subjects.insert(id.clone())
        } else if let Some(id) = accounts.get(&p.puuid) {
            subjects.insert(id.clone())
        } else {
            p.puuid.is_empty() || subjects.insert(format!("guest:{}", p.puuid))
        }
    }) && input.overrides.keys().all(|slot| {
        input
            .game
            .participants
            .iter()
            .any(|p| p.participant_id == *slot)
    })
}

fn read_report(json: &str, key: &GameKey) -> Option<MatchIngestPayload> {
    let report: MatchIngestPayload = serde_json::from_str(json).ok()?;
    (report.platform_id == key.0
        && report.game_id == key.1
        && capture::validate_report(&report).is_ok())
    .then_some(report)
}

fn safe_revision(
    db: &Connection,
    key: &GameKey,
    base: &MatchIngestPayload,
    revision: i64,
) -> Result<Option<MatchIngestPayload>> {
    let mut stmt = db.prepare_cached(
        "SELECT payload_json FROM match_revisions
         WHERE id=?1 AND platform_id=?2 AND game_id=?3 AND active=0",
    )?;
    let raw: Option<String> = stmt
        .query_row(params![revision, key.0, key.1], |r| r.get(0))
        .optional()?;
    let Some(next) = raw.and_then(|json| read_report(&json, key)) else {
        return Ok(None);
    };
    // 必须是服务器按补齐规则从正式战报得到的完整结果；不能附带替换已有值。
    Ok(
        matches!(capture::merge(base, &next), MergeResult::ScoringChange(merged) if merged == next)
            .then_some(next),
    )
}

#[cfg(test)]
mod tests;
