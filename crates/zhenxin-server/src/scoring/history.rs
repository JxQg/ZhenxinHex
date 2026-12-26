use super::Seat;
use std::collections::{HashMap, HashSet, VecDeque};
use zhenxin_core::{MatchDecision, MatchIngestPayload, PlayerRating};

const WINDOW_MS: i64 = 90 * 60 * 1000;
type Team = Vec<String>;
type Lineup = [Team; 2];

/// Seats have already been ordered by side and then subject. Canonicalize mirror games too.
pub(super) fn lineup(seats: &[Seat<'_>]) -> Lineup {
    let mut teams = [100, 200].map(|side| {
        seats
            .iter()
            .filter(|s| s.player.team_id == side)
            .map(|s| s.delta.subject_id.clone())
            .collect::<Team>()
    });
    teams.sort();
    teams
}

struct Previous {
    platform: String,
    start: i64,
    lineup: Lineup,
    streak: usize,
}

#[derive(Default)]
pub(super) struct History {
    opponents: HashMap<String, HashSet<Team>>,
    // A rotating player breaks the old streak, an independent lobby does not.
    last_played: HashMap<String, usize>,
    recent: VecDeque<(usize, Previous)>,
    sequence: usize,
}

impl History {
    fn expire(&mut self, now: i64) {
        while self
            .recent
            .front()
            .is_some_and(|(_, g)| now.saturating_sub(g.start) > WINDOW_MS)
        {
            self.recent.pop_front();
        }
    }

    pub(super) fn repeats(&mut self, game: &MatchIngestPayload, lineup: &Lineup) -> usize {
        self.expire(game.game_creation_ms);
        self.recent
            .iter()
            .rev()
            .find(|(seq, g)| {
                g.platform == game.platform_id
                    && g.lineup == *lineup
                    && lineup
                        .iter()
                        .flatten()
                        .all(|id| self.last_played.get(id) == Some(seq))
            })
            .map_or(0, |(_, g)| g.streak)
    }

    pub(super) fn record(
        &mut self,
        game: &MatchIngestPayload,
        lineup: Lineup,
        repeats: usize,
        ratings: &mut HashMap<String, PlayerRating>,
    ) {
        self.sequence += 1;
        for (side, team) in lineup.iter().enumerate() {
            for id in team {
                self.last_played.insert(id.clone(), self.sequence);
                let opponents = self.opponents.entry(id.clone()).or_default();
                opponents.insert(lineup[1 - side].clone());
                let r = ratings.get_mut(id).expect("rated participant");
                r.distinct_opponents = opponents.len();
                r.history_confidence = (r.games_count.min(10) as f64 / 10.0)
                    * (r.distinct_opponents.min(4) as f64 / 4.0);
            }
        }
        self.recent.push_back((
            self.sequence,
            Previous {
                platform: game.platform_id.clone(),
                start: game.game_creation_ms,
                lineup,
                streak: repeats + 1,
            },
        ));
    }

    /// Advisory only. Never insert a suggested game into the history of rated matches.
    pub(super) fn suggest(
        &mut self,
        game: &MatchIngestPayload,
        seats: &[Seat<'_>],
        d: &mut MatchDecision,
    ) {
        if !d.reason_codes.iter().any(|s| s == "INSUFFICIENT_ROSTER") {
            return;
        }
        self.expire(game.game_creation_ms);
        let players: HashSet<_> = seats.iter().map(|s| &s.delta.subject_id).collect();
        if self.recent.iter().any(|(_, g)| {
            g.platform == game.platform_id
                && g.lineup
                    .iter()
                    .flatten()
                    .filter(|id| players.contains(id))
                    .count()
                    >= 8
        }) {
            d.reason_codes.push("RECENT_OVERLAP".into());
        }
        if seats.iter().any(|s| {
            !s.delta.is_roster_member && self.last_played.contains_key(&s.delta.subject_id)
        }) {
            d.reason_codes.push("RETURNING_GUEST".into());
        }
    }
}
