use super::{GameInput, Seat};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    valid_capture_account, ContributionQuality, FieldQuality, MatchDecision,
    ParticipantRatingDelta, RatingStatus, ScoringConfig,
};

pub(super) fn resolve<'a>(
    input: &'a GameInput,
    accounts: &HashMap<String, String>,
    roster: &HashSet<&str>,
) -> Vec<Seat<'a>> {
    let mut seats: Vec<_> = input
        .game
        .participants
        .iter()
        .map(|p| {
            let puuid = p.puuid.as_str();
            let id = input
                .overrides
                .get(&p.participant_id)
                .or_else(|| accounts.get(puuid))
                .cloned()
                .unwrap_or_else(|| format!("guest:{puuid}"));
            let member = roster.contains(id.as_str());
            Seat {
                player: p,
                delta: ParticipantRatingDelta {
                    participant_id: p.participant_id,
                    puuid: p.puuid.clone(),
                    player_id: member.then(|| id.clone()),
                    is_roster_member: member,
                    subject_id: id,
                    ..Default::default()
                },
            }
        })
        .collect();
    // Canonical diagnostic precedence and the same summation order as the room solver.
    seats.sort_by(|a, b| {
        a.player
            .team_id
            .cmp(&b.player.team_id)
            .then_with(|| a.delta.subject_id.cmp(&b.delta.subject_id))
            .then_with(|| a.player.participant_id.cmp(&b.player.participant_id))
    });
    seats
}

pub(super) fn decide(
    input: &GameInput,
    seats: &[Seat<'_>],
    config: &ScoringConfig,
) -> MatchDecision {
    let count = |team| {
        seats
            .iter()
            .filter(|s| s.player.team_id == team && s.delta.is_roster_member)
            .map(|s| &s.delta.subject_id)
            .collect::<HashSet<_>>()
            .len()
    };
    let blue_roster = count(100);
    let red_roster = count(200);
    let (status, code) = classify(input, seats, config, blue_roster.min(red_roster));
    let mut reason_codes = vec![code.to_string()];
    let recap = code == "NOT_5V5"
        && matches!(seats.len(), 6 | 8)
        && equal_teams(seats)
        && evidence(input, seats).is_ok();
    let contribution_quality = if !matches!(status, RatingStatus::Rated) && !recap {
        ContributionQuality::Unavailable
    } else if !usable_stats(seats) {
        if recap {
            ContributionQuality::Unavailable
        } else {
            reason_codes.push("CRITICAL_STATS_UNAVAILABLE".into());
            ContributionQuality::OutcomeOnly
        }
    } else if seats
        .iter()
        .any(|s| !s.player.capture.turrets_available() || s.player.damage_to_turrets < 0)
    {
        reason_codes.push("TURRETS_UNAVAILABLE".into());
        ContributionQuality::WithoutTurrets
    } else {
        ContributionQuality::Full
    };
    MatchDecision {
        status,
        reason_codes,
        blue_roster,
        red_roster,
        contribution_quality,
        prediction: None,
    }
}

fn equal_teams(seats: &[Seat<'_>]) -> bool {
    [100, 200]
        .iter()
        .all(|&side| seats.iter().filter(|s| s.player.team_id == side).count() * 2 == seats.len())
}

fn usable_stats(seats: &[Seat<'_>]) -> bool {
    // Legacy collectors could silently turn an entirely missing stats object into zeros.
    seats.iter().all(|s| {
        let p = s.player;
        let values = [
            p.kills,
            p.deaths,
            p.assists,
            p.gold_earned,
            p.total_damage_taken,
            p.total_damage_to_champions,
        ];
        let q = &p.capture;
        let verified = [
            q.kills,
            q.deaths,
            q.assists,
            q.gold_earned,
            q.total_damage_taken,
            q.total_damage_to_champions,
        ]
        .iter()
        .all(|&q| q == FieldQuality::Verified);
        q.critical_available()
            && values.iter().all(|&x| x >= 0)
            && (verified || values.iter().any(|&x| x > 0))
    }) && [100, 200].iter().all(|&side| {
        let team = || seats.iter().filter(|s| s.player.team_id == side);
        team().any(|s| s.player.gold_earned > 0)
            && team()
                .any(|s| s.player.total_damage_to_champions > 0 || s.player.total_damage_taken > 0)
    })
}

fn classify(
    input: &GameInput,
    seats: &[Seat<'_>],
    config: &ScoringConfig,
    weaker_roster_count: usize,
) -> (RatingStatus, &'static str) {
    use RatingStatus::{Archived, Rated, Review};
    let game = &input.game;
    if input.manual == Some(false) {
        return (Archived, "MANUAL_EXCLUDE");
    }
    if game.queue_id == 2400
        || game.map_id != 12
        || !game.game_mode.eq_ignore_ascii_case("KIWI")
        || (!game.game_type.is_empty() && !game.game_type.eq_ignore_ascii_case("CUSTOM_GAME"))
    {
        return (Archived, "UNSUPPORTED_MODE");
    }
    if game.game_duration < config.min_duration_secs.max(420) {
        return (Archived, "TOO_SHORT");
    }
    if seats.iter().any(|s| s.player.early_surrender) {
        return (Archived, "EARLY_SURRENDER");
    }
    if seats.len() != 10 || !equal_teams(seats) {
        return (Archived, "NOT_5V5");
    }
    if let Err(code) = evidence(input, seats) {
        return (Review, code);
    }
    if input.manual == Some(true) {
        (Rated, "MANUAL_INCLUDE")
    } else if weaker_roster_count >= 3 {
        (Rated, "ROSTER_BOTH_TEAMS")
    } else if input.registered {
        (Rated, "REGISTERED")
    } else {
        (Review, "INSUFFICIENT_ROSTER")
    }
}

fn evidence(input: &GameInput, seats: &[Seat<'_>]) -> Result<(), &'static str> {
    if input.game.game_type.is_empty() {
        return Err("MISSING_GAME_TYPE");
    }
    if input.game.queue_id != 3270 {
        return Err("UNKNOWN_QUEUE");
    }
    let mut slots = HashSet::new();
    let mut accounts = HashSet::new();
    let mut subjects = HashSet::new();
    let mut blue_win = None;
    for s in seats {
        let p = s.player;
        let account = p.puuid.as_str();
        let id = &s.delta.subject_id;
        let guest = id.strip_prefix("guest:").is_some_and(valid_capture_account)
            || (id.starts_with("guest:temporary:")
                && input.overrides.contains_key(&p.participant_id));
        if p.participant_id <= 0
            || !slots.insert(p.participant_id)
            || !valid_capture_account(account)
            || !accounts.insert(account)
            || id.trim().is_empty()
            || !(s.delta.is_roster_member || guest)
            || !subjects.insert(id)
        {
            return Err("INVALID_IDENTITY");
        }
        let implies_blue_win = (p.team_id == 100) == p.win;
        if !p.capture.outcome_available()
            || blue_win
                .replace(implies_blue_win)
                .is_some_and(|w| w != implies_blue_win)
        {
            return Err("INVALID_OUTCOME");
        }
    }
    if input.overrides.keys().any(|id| !slots.contains(id)) {
        return Err("INVALID_IDENTITY");
    }
    Ok(())
}
