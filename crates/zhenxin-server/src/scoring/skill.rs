use super::{ReplayOutput, Seat};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    ConfidenceLevel, MatchPrediction, PlayerRating, RatingStatus, ScoringConfig, SkillEvent,
};

const MU: f64 = 25.0;
const SIGMA: f64 = MU / 3.0;
const BETA: f64 = MU / 6.0;
pub(super) const RANKED_GAMES: usize = 10;

pub fn initial(config: &ScoringConfig) -> PlayerRating {
    PlayerRating {
        mu: MU,
        sigma: SIGMA,
        display_score: config.display_base,
        ..Default::default()
    }
}

pub(super) fn initial_at_score(config: &ScoringConfig, score: i32) -> PlayerRating {
    PlayerRating {
        mu: MU + (f64::from(score) - f64::from(config.display_base)) / config.display_scale,
        display_score: score,
        season_start_score: Some(score),
        ..initial(config)
    }
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

fn variance(sigma: f64, config: &ScoringConfig) -> f64 {
    sigma * sigma + config.tau * config.tau
}

/// One probability model for both the solver and settlement. Each side supplies
/// `(mu, sigma)` in subject-ID order. Returns `(blue probability, c)`.
pub(super) fn predict(
    blue: impl Iterator<Item = (f64, f64)>,
    red: impl Iterator<Item = (f64, f64)>,
    config: &ScoringConfig,
) -> (f64, f64) {
    let add = |(mean, var), (mu, sigma)| (mean + mu, var + (variance(sigma, config) + BETA * BETA));
    let (bm, bv) = blue.fold((0.0, 0.0), add);
    let (rm, rv) = red.fold((0.0, 0.0), add);
    let c: f64 = (bv + rv).sqrt();
    (sigmoid((bm - rm) / c), c)
}

fn weights(p: f64, h: f64, repeats: usize, config: &ScoringConfig) -> MatchPrediction {
    let balance_factor = ((0.25 - (p - 0.5).abs()) / 0.20).clamp(0.0, 1.0);
    let repeat_factor = 1.0 / (1.0 + repeats as f64);
    let outcome_weight = config.outcome_min
        + (config.outcome_max - config.outcome_min) * balance_factor * h * repeat_factor;
    MatchPrediction {
        blue_win_probability: p,
        history_confidence: h,
        balance_factor,
        repeat_factor,
        personal_weight: 1.0 - outcome_weight,
        outcome_weight,
    }
}

#[test]
fn dynamic_weight_boundaries() {
    for (p, h, repeats, w) in [
        (0.50, 0.0, 0, 0.30),
        (0.55, 1.0, 0, 0.50),
        (0.6, 1.0, 0, 0.45),
        (0.65, 1.0, 0, 0.40),
        (0.7, 1.0, 0, 0.35),
        (0.75, 1.0, 0, 0.30),
        (0.85, 1.0, 0, 0.30),
        (0.5, 0.8, 0, 0.46),
        (0.5, 1.0, 1, 0.4),
        (0.5, 1.0, 7, 0.325),
    ] {
        for probability in [p, 1.0 - p] {
            let t = weights(probability, h, repeats, &Default::default());
            assert!((t.outcome_weight - w).abs() < 1e-12);
            assert!((t.personal_weight - (1.0 - w)).abs() < 1e-12);
        }
    }
}

/// Missing observations provide neither positive nor negative skill information.
/// Compare raw C, not the clamped display score.
fn personal(
    team: &[Seat<'_>],
    prior: &[PlayerRating],
    i: usize,
    c: f64,
    config: &ScoringConfig,
) -> (f64, f64) {
    let Some(mine) = &team[i].delta.contribution else {
        return (0.0, 0.0);
    };
    let mut residual = 0.0;
    let mut info = 0.0;
    for (j, peer) in prior.iter().enumerate() {
        if i == j {
            continue;
        }
        let other = team[j]
            .delta
            .contribution
            .as_ref()
            .expect("team-wide contribution quality");
        let d =
            (variance(prior[i].sigma, config) + variance(peer.sigma, config) + 2.0 * BETA * BETA)
                .sqrt();
        let expected = sigmoid((prior[i].mu - peer.mu) / d);
        let observed = sigmoid((mine.raw - other.raw) / config.personal_scale);
        residual += observed - expected;
        info += expected * (1.0 - expected) / (c * d);
    }
    (residual / 4.0, info / 4.0)
}

pub(super) fn settle(
    seats: &mut [Seat<'_>],
    ratings: &mut HashMap<String, PlayerRating>,
    repeats: usize,
    config: &ScoringConfig,
) -> MatchPrediction {
    // All ten posteriors must use exactly the same frozen prior, including guests.
    let prior: Vec<_> = seats
        .iter()
        .map(|s| {
            ratings
                .get(&s.delta.subject_id)
                .cloned()
                .unwrap_or_else(|| initial(config))
        })
        .collect();
    let (blue, red) = prior.split_at(5);
    let skill = |r: &PlayerRating| (r.mu, r.sigma);
    let (p, c) = predict(blue.iter().map(skill), red.iter().map(skill), config);
    let trust =
        |side: &[PlayerRating]| side.iter().map(|r| r.history_confidence).sum::<f64>() / 5.0;
    let w = weights(p, trust(blue).min(trust(red)), repeats, config);
    let (blue_seats, red_seats) = seats.split_at_mut(5);
    for (team, pre) in [(blue_seats, blue), (red_seats, red)] {
        let probability = if team[0].player.team_id == 100 {
            p
        } else {
            1.0 - p
        };
        let outcome = f64::from(team[0].player.win) - probability;
        let outcome_info = probability * (1.0 - probability) / (c * c);
        for (i, before) in pre.iter().enumerate() {
            let (residual, personal_info) = personal(team, pre, i, c, config);
            let u = variance(before.sigma, config);
            let gain = u / c;
            let personal_term = w.personal_weight * residual;
            let outcome_term = w.outcome_weight * outcome;
            let movement = (gain * (personal_term + outcome_term))
                .clamp(-config.max_delta_mu, config.max_delta_mu);
            let info = w.outcome_weight * outcome_info + w.personal_weight * personal_info;
            let mut after = before.clone();
            after.mu += movement;
            after.sigma = (1.0 / (1.0 / u + info))
                .clamp(config.sigma_min.powi(2), SIGMA * SIGMA)
                .sqrt();
            after.display_score = (config.display_base as f64
                + (after.mu - MU) * config.display_scale)
                .round() as i32;
            after.last_delta = after.display_score.saturating_sub(before.display_score);
            after.games_count += 1;
            let win = team[i].player.win;
            after.wins += usize::from(win);
            after.losses += usize::from(!win);
            after.confidence = match after.games_count {
                0..=4 => ConfidenceLevel::Provisional,
                RANKED_GAMES.. => ConfidenceLevel::Established,
                _ => ConfidenceLevel::Settling,
            };
            after.above_expected += usize::from(residual > 0.0);
            after.wins_with_loss += usize::from(win && after.last_delta < 0);
            after.losses_with_gain += usize::from(!win && after.last_delta > 0);
            let delta = &mut team[i].delta;
            delta.score_before = Some(before.display_score);
            delta.score_after = Some(after.display_score);
            delta.delta = Some(after.last_delta);
            delta.event = Some(SkillEvent {
                v3: None,
                mu_before: before.mu,
                sigma_before: before.sigma,
                mu_after: after.mu,
                sigma_after: after.sigma,
                personal_residual: residual,
                outcome_residual: outcome,
                personal_delta: gain * personal_term * config.display_scale,
                outcome_delta: gain * outcome_term * config.display_scale,
            });
            ratings.insert(delta.subject_id.clone(), after);
        }
    }
    w
}

pub(super) fn finalize(output: &mut ReplayOutput, roster: &HashSet<&str>) {
    // Contribution samples can be fewer than rated games (outcome-only fallback).
    let mut samples = HashMap::new();
    for delta in output
        .games
        .iter()
        .filter(|g| g.decision.status == RatingStatus::Rated)
        .flat_map(|g| &g.deltas)
    {
        if let Some(c) = &delta.contribution {
            let r = output
                .ratings
                .get_mut(&delta.subject_id)
                .expect("rated participant");
            let n = samples.entry(&delta.subject_id).or_insert(0usize);
            *n += 1;
            let mean = r.average_contribution.get_or_insert(0.0);
            *mean += (c.score - *mean) / *n as f64;
            r.mvp_count += usize::from(c.badge.as_deref() == Some("MVP"));
            r.svp_count += usize::from(c.badge.as_deref() == Some("SVP"));
        }
    }
    let mut ranked: Vec<_> = output
        .ratings
        .iter_mut()
        .filter(|(id, r)| roster.contains(id.as_str()) && r.games_count >= RANKED_GAMES)
        .collect();
    ranked.sort_by(|(a, x), (b, y)| y.mu.total_cmp(&x.mu).then_with(|| a.cmp(b)));
    let mut previous = None;
    let mut rank = 0;
    for (index, (_, r)) in ranked.into_iter().enumerate() {
        if previous != Some(r.mu) {
            rank = index + 1;
            previous = Some(r.mu);
        }
        r.rank = Some(rank);
    }
}
