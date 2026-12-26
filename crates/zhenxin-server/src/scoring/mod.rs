//! Server-only V2 scoring. Inputs are the approved, merged revision of each game.
//! No database, clock or client-supplied ratings participate in replay.

mod balance;
mod contribution;
mod eligibility;
mod history;
mod skill;

use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    IngestParticipant, MatchDecision, MatchIngestPayload, ParticipantRatingDelta, PlayerRating,
    RatingStatus, ScoringConfig,
};

pub use balance::balance;
pub use skill::initial;

#[derive(Clone, Debug)]
pub struct GameInput {
    pub game: MatchIngestPayload,
    pub manual: Option<bool>,
    /// Already matched by the server against the start time and ten actual accounts.
    pub registered: bool,
    pub overrides: HashMap<i32, String>,
}

#[derive(Clone, Debug, Default)]
pub struct ReplayOutput {
    pub games: Vec<GameResult>,
    /// Includes guests. Only established roster players have a public rank.
    pub ratings: HashMap<String, PlayerRating>,
}

#[derive(Clone, Debug)]
pub struct GameResult {
    pub platform_id: String,
    pub game_id: i64,
    pub decision: MatchDecision,
    /// One row per input participant, including archived and review games.
    pub deltas: Vec<ParticipantRatingDelta>,
}

struct Seat<'a> {
    player: &'a IngestParticipant,
    delta: ParticipantRatingDelta,
}

/// Inspect a single merged game without replay, suggestions, predictions or skill updates.
/// This returns exactly the same eligibility and data quality as the replay path.
pub fn inspect(
    input: &GameInput,
    accounts: &HashMap<String, String>,
    player_ids: &[String],
    config: &ScoringConfig,
) -> MatchDecision {
    let roster = player_ids.iter().map(String::as_str).collect();
    let seats = eligibility::resolve(input, accounts, &roster);
    eligibility::decide(input, &seats, config)
}

/// Replay from the initial prior. `accounts` maps PUUID to roster ID, not vice versa.
/// Call with a validated rule snapshot; never use a previous run as the starting state.
pub fn replay(
    games: &[GameInput],
    accounts: &HashMap<String, String>,
    player_ids: &[String],
    config: &ScoringConfig,
) -> ReplayOutput {
    let roster: HashSet<_> = player_ids.iter().map(String::as_str).collect();
    let mut output = ReplayOutput {
        games: Vec::with_capacity(games.len()),
        ratings: player_ids
            .iter()
            .map(|id| (id.clone(), initial(config)))
            .collect(),
    };
    let mut ordered: Vec<_> = games.iter().collect();
    ordered.sort_by_key(|input| {
        let g = &input.game;
        (g.game_creation_ms, g.game_id, &g.platform_id)
    });
    let mut history = history::History::default();
    for input in ordered {
        let game = &input.game;
        let mut seats = eligibility::resolve(input, accounts, &roster);
        let mut decision = eligibility::decide(input, &seats, config);
        contribution::score(&mut seats, decision.contribution_quality);
        match decision.status {
            RatingStatus::Rated => {
                let lineup = history::lineup(&seats);
                let repeats = history.repeats(game, &lineup);
                decision.prediction = Some(skill::settle(
                    &mut seats,
                    &mut output.ratings,
                    repeats,
                    config,
                ));
                history.record(game, lineup, repeats, &mut output.ratings);
            }
            RatingStatus::Review => history.suggest(game, &seats, &mut decision),
            RatingStatus::Archived => {}
        }
        let mut deltas: Vec<_> = seats.into_iter().map(|s| s.delta).collect();
        deltas.sort_by_key(|d| d.participant_id);
        output.games.push(GameResult {
            platform_id: game.platform_id.clone(),
            game_id: game.game_id,
            decision,
            deltas,
        });
    }
    skill::finalize(&mut output, &roster);
    output
}

#[cfg(test)]
mod tests;
