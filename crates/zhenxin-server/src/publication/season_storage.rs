use super::rated_history_for;
use crate::{db::rows, error::ApiError, error::Result, scoring, seasons, stats};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, HashMap};
use zhenxin_core::{ParticipantRatingDelta, PlayerRating, PlayerStats, ScoringConfig};

#[cfg(test)]
mod tests;

pub(super) fn save_snapshot(
    db: &Connection,
    run: &str,
    season: i64,
    id: &str,
    rating: &PlayerRating,
    stats: &PlayerStats,
) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO season_rating_snapshots(run_id,season_id,subject_id,rating_json,stats_json)
         VALUES(?1,?2,?3,?4,?5)",
    )?
    .execute(params![
        run,
        season,
        id,
        serde_json::to_string(rating)?,
        serde_json::to_string(stats)?
    ])?;
    Ok(())
}

pub(super) fn refresh_subject_stats(
    db: &Connection,
    run: &str,
    id: &str,
    season: Option<i64>,
    current: bool,
) -> Result<()> {
    let history = rated_history_for(db, run, id, None, -1, season)?;
    // 早季不一定已经出现此主体；零场快照不受战报补传影响。
    if season.is_some() && history.is_empty() {
        return Ok(());
    }
    let stats = stats::aggregate(history.iter().rev().map(|(g, i)| (g, &g.participants[*i])));
    let json = serde_json::to_string(&stats)?;
    if let Some(season) = season {
        if db.execute(
            "UPDATE season_rating_snapshots SET stats_json=?1 WHERE run_id=?2 AND season_id=?3 AND subject_id=?4",
            params![json, run, season, id],
        )? != 1 {
            return Err(ApiError::Internal);
        }
    }
    if current
        && db.execute(
            "UPDATE rating_snapshots SET stats_json=?1 WHERE run_id=?2 AND subject_id=?3",
            params![json, run, id],
        )? != 1
    {
        return Err(ApiError::Internal);
    }
    Ok(())
}

fn incomplete() -> ApiError {
    ApiError::Bad("候选赛季归属、能力快照或继承不一致，未发布".into())
}

/// 先核对归属与当前投影，再按开局顺序核对每季每人的能力链。
pub(super) fn validate(db: &Connection, run: &str, config: &ScoringConfig) -> Result<()> {
    let plan = seasons::load(db, run)?;
    let Some(current) = plan.last() else {
        let invalid: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rating_subjects s LEFT JOIN rating_snapshots r USING(run_id,subject_id)
               WHERE s.run_id=?1 AND json_extract(r.rating_json,'$.gamesCount') IS NOT
                 (SELECT count(*) FROM rating_events e WHERE e.run_id=s.run_id AND e.subject_id=s.subject_id))",
            [run], |r| r.get(0),
        )?;
        return if invalid {
            Err(ApiError::Bad("候选批次不完整，未发布".into()))
        } else {
            Ok(())
        };
    };
    let invalid: bool = db.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM match_decisions d LEFT JOIN match_season_assignments a USING(run_id,platform_id,game_id)
           LEFT JOIN rating_run_seasons s USING(run_id,season_id)
           WHERE d.run_id=?1 AND (s.season_id IS NULL OR a.season_id=0 AND
             (d.rated!=0 OR json_extract(d.decision_json,'$.prediction') IS NOT NULL)))
         OR EXISTS(
           SELECT 1 FROM rating_subjects s LEFT JOIN rating_snapshots r USING(run_id,subject_id)
           LEFT JOIN season_rating_snapshots t ON t.run_id=s.run_id AND t.subject_id=s.subject_id AND t.season_id=?2
           WHERE s.run_id=?1 AND (r.subject_id IS NULL OR (?2>0 AND
               (r.rating_json IS NOT t.rating_json OR r.stats_json IS NOT t.stats_json)) OR
               (?2=0 AND (json_extract(r.rating_json,'$.gamesCount') IS NOT 0 OR
                json_extract(r.stats_json,'$.gamesCount') IS NOT 0 OR json_extract(r.rating_json,'$.rank') IS NOT NULL))))
         OR EXISTS(
           SELECT 1 FROM season_rating_snapshots t LEFT JOIN rating_subjects s USING(run_id,subject_id)
           LEFT JOIN rating_run_seasons p USING(run_id,season_id)
           WHERE t.run_id=?1 AND (s.subject_id IS NULL OR p.season_id IS NULL OR t.season_id<=0))",
        params![run,current.id], |r|r.get(0),
    )?;
    if invalid {
        return Err(incomplete());
    }
    let default = scoring::initial(config);
    if current.id == 0 {
        let initial = serde_json::to_string(&default)?;
        let non_initial: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rating_snapshots WHERE run_id=?1 AND rating_json IS NOT ?2)",
            params![run, initial],
            |r| r.get(0),
        )?;
        if non_initial {
            return Err(incomplete());
        }
        return Ok(());
    }

    let mut snapshots = BTreeMap::<i64, HashMap<String, Snapshot>>::new();
    for (season, id, member, rating, stats) in rows(db,
        "SELECT r.season_id,r.subject_id,s.is_member,r.rating_json,r.stats_json
         FROM season_rating_snapshots r JOIN rating_subjects s USING(run_id,subject_id) WHERE r.run_id=?1",
        [run], |r| Ok((r.get::<_, i64>(0)?,r.get::<_,String>(1)?,r.get::<_,bool>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)),
    )? {
        snapshots.entry(season).or_default().insert(id, Snapshot {
            member,
            rating: serde_json::from_str(&rating)?,
            stats: serde_json::from_str(&stats)?,
            chain: None,
        });
    }
    let mut stmt = db.prepare_cached(
        "SELECT a.season_id,e.subject_id,e.delta_json,json_extract(p.value,'$.win')
         FROM rating_events e JOIN match_season_assignments a USING(run_id,platform_id,game_id)
         JOIN match_decisions d USING(run_id,platform_id,game_id)
         JOIN match_revisions r ON r.id=d.revision_id
         JOIN json_each(r.payload_json,'$.participants') p ON json_extract(p.value,'$.participantId')=e.participant_id
         JOIN matches m ON m.platform_id=e.platform_id AND m.game_id=e.game_id
         WHERE e.run_id=?1 ORDER BY m.game_creation_ms,m.game_id,m.platform_id",
    )?;
    let mut events = stmt.query([run])?;
    let total: usize = db.query_row(
        "SELECT count(*) FROM rating_events WHERE run_id=?1",
        [run],
        |r| crate::db::read_count(r, 0),
    )?;
    let mut seen = 0;
    while let Some(row) = events.next()? {
        let season: i64 = row.get(0)?;
        let id: String = row.get(1)?;
        let delta: ParticipantRatingDelta = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let won: bool = row.get(3)?;
        snapshots
            .get_mut(&season)
            .and_then(|s| s.get_mut(&id))
            .ok_or_else(incomplete)?
            .record(delta, won)?;
        seen += 1;
    }
    if seen != total {
        return Err(incomplete());
    }

    let mut previous = HashMap::<String, Snapshot>::new();
    for season in plan.iter().filter(|s| s.id > 0) {
        let current = snapshots.remove(&season.id).unwrap_or_default();
        if previous.keys().any(|id| !current.contains_key(id)) {
            return Err(incomplete());
        }
        for (id, snapshot) in &current {
            snapshot.validate(
                season.id,
                id,
                previous.get(id).map(|s| &s.rating),
                &default,
                config,
            )?;
        }
        previous = current;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
struct Skill {
    score: i32,
    mu: f64,
    sigma: f64,
}

struct Chain {
    first: Skill,
    last: Skill,
    games: usize,
    wins: usize,
}

struct Snapshot {
    member: bool,
    rating: PlayerRating,
    stats: PlayerStats,
    chain: Option<Chain>,
}

impl Snapshot {
    fn record(&mut self, delta: ParticipantRatingDelta, won: bool) -> Result<()> {
        let event = delta.event.ok_or_else(incomplete)?;
        let before = Skill {
            score: delta.score_before.ok_or_else(incomplete)?,
            mu: event.mu_before,
            sigma: event.sigma_before,
        };
        let after = Skill {
            score: delta.score_after.ok_or_else(incomplete)?,
            mu: event.mu_after,
            sigma: event.sigma_after,
        };
        if after.score.checked_sub(before.score) != delta.delta
            || delta.is_roster_member != self.member
        {
            return Err(incomplete());
        }
        let chain = self.chain.get_or_insert(Chain {
            first: before,
            last: before,
            games: 0,
            wins: 0,
        });
        if chain.last != before {
            return Err(incomplete());
        }
        chain.last = after;
        chain.games += 1;
        chain.wins += usize::from(won);
        Ok(())
    }

    fn validate(
        &self,
        season_id: i64,
        id: &str,
        prior: Option<&PlayerRating>,
        default: &PlayerRating,
        config: &ScoringConfig,
    ) -> Result<()> {
        let rating = &self.rating;
        let start = prior.map_or(default.display_score, |r| scoring::opening_score(id, r));
        let previous_final = prior.filter(|r| r.games_count > 0).map(|r| r.display_score);
        let inherited_from = prior
            .is_some_and(|r| scoring::can_inherit(id, r))
            .then_some(season_id - 1);
        let initial = Skill {
            score: start,
            mu: default.mu
                + (f64::from(start) - f64::from(default.display_score)) / config.display_scale,
            sigma: default.sigma,
        };
        let final_skill = Skill {
            score: rating.display_score,
            mu: rating.mu,
            sigma: rating.sigma,
        };
        let (first, last, games, wins) =
            self.chain.as_ref().map_or((initial, initial, 0, 0), |c| {
                (c.first, c.last, c.games, c.wins)
            });
        if rating.season_start_score != Some(start)
            || rating.previous_final_score != previous_final
            || rating.inherited_from_season != inherited_from
            || rating.season_net_delta != Some(last.score.saturating_sub(start))
            || first != initial
            || last != final_skill
            || final_skill.sigma <= 0.0
            || !final_skill.mu.is_finite()
            || !final_skill.sigma.is_finite()
            || games != rating.games_count
            || wins != rating.wins
            || games - wins != rating.losses
            || (games, wins, games - wins)
                != (self.stats.games_count, self.stats.wins, self.stats.losses)
            || rating.rank.is_some() != (self.member && games >= 10)
        {
            return Err(incomplete());
        }
        Ok(())
    }
}
