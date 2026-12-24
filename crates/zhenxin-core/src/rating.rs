use crate::{
    complete_teams, ConfidenceLevel, IngestParticipant, MatchIngestPayload, PlayerRating,
    PlayerStats, ScoringConfig,
};
use std::collections::{HashMap, HashSet};

pub const DEFAULT_MU: f64 = 25.0;
pub const DEFAULT_SIGMA: f64 = 25.0 / 3.0;
pub const BETA: f64 = DEFAULT_SIGMA / 2.0;

pub fn display_score(mu: f64, config: &ScoringConfig) -> i32 {
    (config.display_base as f64 + (mu - DEFAULT_MU) * config.display_scale).round() as i32
}

pub fn confidence_of(games_count: usize) -> ConfidenceLevel {
    match games_count {
        0..=4 => ConfidenceLevel::Provisional,
        5..=14 => ConfidenceLevel::Settling,
        _ => ConfidenceLevel::Established,
    }
}

fn strength(team: &[(f64, f64)]) -> (f64, f64) {
    team.iter().fold((0.0, 0.0), |(m, v), &(mu, sigma)| {
        (m + mu, v + sigma * sigma + BETA * BETA)
    })
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

pub fn predict_win_prob(blue: &[(f64, f64)], red: &[(f64, f64)]) -> f64 {
    let (bm, bv) = strength(blue);
    let (rm, rv) = strength(red);
    let c = (bv + rv).sqrt() * std::f64::consts::PI / 3.0_f64.sqrt();
    if c == 0.0 || !c.is_finite() {
        return 0.5;
    }
    sigmoid((bm - rm) / c).clamp(f64::EPSILON, 1.0 - f64::EPSILON)
}

#[derive(Debug, Clone)]
pub struct ReplayMatchInput<'a> {
    pub payload: &'a MatchIngestPayload,
    pub is_valid_custom: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchDeltaRecord {
    pub platform_id: String,
    pub game_id: i64,
    pub player_id: String,
    pub score_before: i32,
    pub score_after: i32,
    pub delta: i32,
    pub mu_after: f64,
    pub sigma_after: f64,
}

#[derive(Default, Debug, PartialEq)]
pub struct ReplayOutput {
    pub ratings: HashMap<String, PlayerRating>,
    pub stats: HashMap<String, PlayerStats>,
    pub deltas: Vec<MatchDeltaRecord>,
}

pub fn initial_rating(config: &ScoringConfig) -> PlayerRating {
    PlayerRating {
        mu: DEFAULT_MU,
        sigma: DEFAULT_SIGMA,
        display_score: config.display_base,
        ..PlayerRating::default()
    }
}

#[derive(Default)]
struct Totals {
    kills: f64,
    damage: f64,
    damage_taken: f64,
    heal: f64,
    gold: f64,
}

impl Totals {
    fn metrics(&self, p: &IngestParticipant) -> [f64; 6] {
        let ka = p.kills.max(0) as f64 + p.assists.max(0) as f64;
        [
            (ka / p.deaths.max(1) as f64).ln_1p(),
            ka / self.kills.max(1.0),
            p.total_damage_to_champions.max(0) as f64 / self.damage.max(1.0),
            p.total_damage_taken.max(0) as f64 / self.damage_taken.max(1.0),
            p.total_heal.max(0) as f64 / self.heal.max(1.0),
            p.gold_earned.max(0) as f64 / self.gold.max(1.0),
        ]
    }
}

fn totals(game: &MatchIngestPayload, team: i32) -> Totals {
    let mut t = Totals::default();
    for p in game.participants.iter().filter(|p| p.team_id == team) {
        t.kills += p.kills.max(0) as f64;
        t.damage += p.total_damage_to_champions.max(0) as f64;
        t.damage_taken += p.total_damage_taken.max(0) as f64;
        t.heal += p.total_heal.max(0) as f64;
        t.gold += p.gold_earned.max(0) as f64;
    }
    t
}

pub fn aggregate_stats<'a>(
    games: impl IntoIterator<Item = (&'a MatchIngestPayload, &'a IngestParticipant)>,
) -> PlayerStats {
    let mut s = PlayerStats::default();
    for (game, p) in games {
        let [_, kp, damage, damage_taken, heal, gold] = totals(game, p.team_id).metrics(p);
        s.games_count += 1;
        s.wins += usize::from(p.win);
        s.kills += i64::from(p.kills);
        s.deaths += i64::from(p.deaths);
        s.assists += i64::from(p.assists);
        s.avg_kill_participation += kp;
        s.avg_damage_share += damage;
        s.avg_damage_taken_share += damage_taken;
        s.avg_heal_share += heal;
        s.avg_gold_share += gold;
    }
    let n = s.games_count.max(1) as f64;
    s.losses = s.games_count - s.wins;
    s.avg_kills = s.kills as f64 / n;
    s.avg_deaths = s.deaths as f64 / n;
    s.avg_assists = s.assists as f64 / n;
    s.kda = (s.kills + s.assists) as f64 / s.deaths.max(1) as f64;
    s.win_rate = s.wins as f64 / n;
    s.avg_kill_participation /= n;
    s.avg_damage_share /= n;
    s.avg_damage_taken_share /= n;
    s.avg_heal_share /= n;
    s.avg_gold_share /= n;
    s
}

fn performance(metrics: &[[f64; 6]]) -> Vec<f64> {
    let n = metrics.len() as f64;
    let mut scores = vec![0.0_f64; metrics.len()];
    for col in [0, 1, 2, 3, 4] {
        let mean = metrics.iter().map(|m| m[col]).sum::<f64>() / n;
        let sd = (metrics.iter().map(|m| (m[col] - mean).powi(2)).sum::<f64>() / n).sqrt();
        if sd >= 1e-9 {
            for (s, m) in scores.iter_mut().zip(metrics) {
                *s += (m[col] - mean) / sd / 5.0;
            }
        }
    }
    for v in &mut scores {
        *v = (*v).clamp(-1.0, 1.0);
    }
    scores
}

pub fn replay_all_matches(
    player_ids: &[String],
    account_to_player: &HashMap<String, String>,
    matches: &[ReplayMatchInput<'_>],
    config: &ScoringConfig,
) -> ReplayOutput {
    let mut out = ReplayOutput::default();
    let mut samples = HashMap::<String, Vec<_>>::new();
    for id in player_ids {
        out.ratings.insert(id.clone(), initial_rating(config));
        samples.insert(id.clone(), Vec::new());
    }
    let mut ordered: Vec<_> = matches
        .iter()
        .filter(|m| m.is_valid_custom)
        .map(|m| m.payload)
        .collect();
    ordered.sort_by(|a, b| {
        (a.game_creation_ms, a.game_id, &a.platform_id).cmp(&(
            b.game_creation_ms,
            b.game_id,
            &b.platform_id,
        ))
    });
    let weight = config.perf_weight.clamp(0.0, 0.30);
    for game in ordered {
        if !complete_teams(game) {
            continue;
        }
        let mut seen = HashSet::new();
        let resolve = |p: &IngestParticipant| {
            account_to_player
                .get(&p.puuid)
                .filter(|_| !p.puuid.is_empty())
        };
        if game
            .participants
            .iter()
            .filter_map(resolve)
            .any(|id| !seen.insert(id))
        {
            continue;
        }
        // Freeze both teams before applying either update. Guests never carry state forward.
        let sides = [true, false].map(|win| {
            let members: Vec<_> = game.participants.iter().filter(|p| p.win == win).collect();
            let skills: Vec<_> = members
                .iter()
                .map(|p| {
                    let r = resolve(p).and_then(|id| out.ratings.get(id));
                    let (mu, sigma) = r.map_or((DEFAULT_MU, DEFAULT_SIGMA), |r| (r.mu, r.sigma));
                    (mu, sigma.hypot(config.tau))
                })
                .collect();
            (strength(&skills), members, skills)
        });
        let (winner_mu, winner_variance) = sides[0].0;
        let (loser_mu, loser_variance) = sides[1].0;
        let c = (winner_variance + loser_variance).sqrt();
        let pw = sigmoid((winner_mu - loser_mu) / c);
        for ((_, variance), members, skills) in sides {
            let win = members[0].win;
            let omega = variance / c * if win { 1.0 - pw } else { -pw };
            let delta = variance.sqrt() / c * (variance / c.powi(2)) * pw * (1.0 - pw);
            let perf = if weight > 0.0 && members.len() >= 2 {
                let t = totals(game, members[0].team_id);
                performance(&members.iter().map(|p| t.metrics(p)).collect::<Vec<_>>())
            } else {
                vec![0.0; members.len()]
            };
            for ((p, (mu, sigma)), bonus) in members.into_iter().zip(skills).zip(perf) {
                let Some(id) = resolve(p) else { continue };
                let Some(r) = out.ratings.get_mut(id) else {
                    continue;
                };
                let before = r.display_score;
                let share = sigma.powi(2) / variance;
                let factor = if win {
                    1.0 + weight * bonus
                } else {
                    1.0 - weight * bonus
                };
                r.mu = mu + share * omega * factor;
                r.sigma = sigma * (1.0 - share * delta).max(0.0001).sqrt();
                r.display_score = display_score(r.mu, config);
                r.last_delta = r.display_score.saturating_sub(before);
                r.games_count += 1;
                r.wins += usize::from(win);
                r.losses = r.games_count - r.wins;
                r.confidence = confidence_of(r.games_count);
                samples.get_mut(id).unwrap().push((game, p));
                out.deltas.push(MatchDeltaRecord {
                    platform_id: game.platform_id.clone(),
                    game_id: game.game_id,
                    player_id: id.clone(),
                    score_before: before,
                    score_after: r.display_score,
                    delta: r.last_delta,
                    mu_after: r.mu,
                    sigma_after: r.sigma,
                });
            }
        }
    }
    out.stats = samples
        .into_iter()
        .map(|(id, games)| (id, aggregate_stats(games)))
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upset_and_alias_replay() {
        let ids = ["a".to_owned(), "b".to_owned()];
        let map = HashMap::from([
            ("a".into(), ids[0].clone()),
            ("alt".into(), ids[0].clone()),
            ("b".into(), ids[1].clone()),
        ]);
        let player = |id: &str, win| IngestParticipant {
            puuid: id.into(),
            team_id: if win { 100 } else { 200 },
            win,
            ..Default::default()
        };
        let first = MatchIngestPayload {
            game_id: 1,
            participants: vec![player("a", true), player("b", false)],
            ..Default::default()
        };
        let second = MatchIngestPayload {
            game_id: 2,
            participants: vec![player("alt", false), player("b", true)],
            ..Default::default()
        };
        let inputs = [&second, &first].map(|payload| ReplayMatchInput {
            payload,
            is_valid_custom: true,
        });
        let config = ScoringConfig {
            perf_weight: 0.0,
            tau: 0.0,
            ..Default::default()
        };
        let run = |cfg: &ScoringConfig| replay_all_matches(&ids, &map, &inputs, cfg);
        let result = run(&config);
        assert_eq!(result, run(&config));
        let d = &result.deltas;
        let pure =
            DEFAULT_SIGMA.powi(2) / (2.0 * (DEFAULT_SIGMA.powi(2) + BETA.powi(2))).sqrt() / 2.0;
        assert!((d[0].mu_after - DEFAULT_MU - pure).abs() < 1e-10);
        assert!(d[0].delta > 0 && d[1].delta < 0 && d[2].delta > d[0].delta && d[3].delta < 0);
        assert_eq!(result.ratings["a"].games_count, 2);
        assert_ne!(
            result,
            run(&ScoringConfig {
                display_scale: 20.0,
                ..config.clone()
            })
        );
        let mut guests = first.clone();
        guests.participants.push(player("guest", true));
        let replay = |payload: &MatchIngestPayload| {
            replay_all_matches(
                &ids,
                &map,
                &[ReplayMatchInput {
                    payload,
                    is_valid_custom: true,
                }],
                &config,
            )
        };
        let g = replay(&guests);
        assert_eq!(g.ratings.len(), 2);
        assert!(g.ratings["a"].mu < d[0].mu_after);
        guests.participants.push(player("alt", true));
        assert!(replay(&guests).deltas.is_empty());
    }

    #[test]
    fn damage_taken_and_healing_independently_increase_winner_gain() {
        let ids = ["a", "b", "c"].map(str::to_owned);
        let accounts = ids.iter().map(|id| (id.clone(), id.clone())).collect();
        for (taken, heal) in [(300, 0), (0, 300)] {
            let game = MatchIngestPayload {
                participants: vec![
                    IngestParticipant {
                        puuid: "a".into(),
                        team_id: 100,
                        win: true,
                        total_damage_taken: taken,
                        total_heal: heal,
                        ..Default::default()
                    },
                    IngestParticipant {
                        puuid: "b".into(),
                        team_id: 100,
                        win: true,
                        ..Default::default()
                    },
                    IngestParticipant {
                        puuid: "c".into(),
                        team_id: 200,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            let run = |perf_weight| {
                replay_all_matches(
                    &ids,
                    &accounts,
                    &[ReplayMatchInput {
                        payload: &game,
                        is_valid_custom: true,
                    }],
                    &ScoringConfig {
                        perf_weight,
                        ..Default::default()
                    },
                )
            };
            let pure = run(0.0);
            for weight in [0.05, 0.15, 0.30, 1.0] {
                let result = run(weight);
                assert!(result.ratings["a"].mu > result.ratings["b"].mu);
                assert!(result.ratings["b"].mu > DEFAULT_MU);
                for id in &ids {
                    assert_eq!(result.ratings[id].sigma, pure.ratings[id].sigma);
                }
            }
        }
    }

    #[test]
    fn zero_team_totals_are_finite_and_gold_is_display_only() {
        let game = MatchIngestPayload {
            participants: vec![
                IngestParticipant {
                    gold_earned: 100,
                    ..Default::default()
                },
                IngestParticipant::default(),
            ],
            ..Default::default()
        };
        let team = totals(&game, 0);
        let metrics: Vec<_> = game.participants.iter().map(|p| team.metrics(p)).collect();
        assert!(metrics.iter().flatten().all(|v| v.is_finite()));
        assert_eq!(performance(&metrics), vec![0.0, 0.0]);
        let stats = aggregate_stats([(&game, &game.participants[0])]);
        assert_eq!(stats.avg_damage_taken_share, 0.0);
        assert_eq!(stats.avg_heal_share, 0.0);
        assert_eq!(stats.avg_gold_share, 1.0);
    }

    #[test]
    fn performance_preserves_outcome_and_uncertainty() {
        let ids = ["a", "b", "c", "d"].map(str::to_owned);
        let accounts = ids.iter().map(|id| (id.clone(), id.clone())).collect();
        let game = MatchIngestPayload {
            participants: ids
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let strong = i & 1 == 0;
                    IngestParticipant {
                        puuid: id.clone(),
                        team_id: if i < 2 { 100 } else { 200 },
                        win: i < 2,
                        kills: if strong { 8 } else { 0 },
                        deaths: 1,
                        total_damage_to_champions: if strong { 8000 } else { 0 },
                        ..Default::default()
                    }
                })
                .collect(),
            ..Default::default()
        };
        let run = |perf_weight| {
            replay_all_matches(
                &ids,
                &accounts,
                &[ReplayMatchInput {
                    payload: &game,
                    is_valid_custom: true,
                }],
                &ScoringConfig {
                    perf_weight,
                    ..Default::default()
                },
            )
        };
        let pure = run(0.0);
        let weighted = run(0.30);
        assert_eq!(weighted, run(1.0));
        let ratings = &weighted.ratings;
        assert!(ratings["a"].mu > ratings["b"].mu && ratings["b"].mu > DEFAULT_MU);
        assert!(ratings["d"].mu < ratings["c"].mu && ratings["c"].mu < DEFAULT_MU);
        for id in &ids {
            assert!((ratings[id].sigma - pure.ratings[id].sigma).abs() < 1e-10);
        }
        let a = [(29.0, 4.0)];
        let b = [(22.0, 6.0)];
        assert!((predict_win_prob(&a, &b) + predict_win_prob(&b, &a) - 1.0).abs() < 1e-12);
    }
}
