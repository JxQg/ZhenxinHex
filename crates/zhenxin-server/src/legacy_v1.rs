//! 只供 V1 快照复核和离线对照；不参与 V2 在线评分。
use crate::legacy_eligibility::complete_teams;
use std::collections::{BTreeMap, HashMap, HashSet};
use zhenxin_core::{
    ConfidenceLevel, IngestParticipant, MatchIngestPayload, PlayerRating, PlayerStats,
    ScoringConfig,
};

pub const DEFAULT_MU: f64 = 25.0;
pub const DEFAULT_SIGMA: f64 = 25.0 / 3.0;
pub const BETA: f64 = DEFAULT_SIGMA / 2.0;
pub const MIN_RANKED_GAMES: usize = 10;

pub fn display_score(mu: f64, config: &ScoringConfig) -> i32 {
    (config.display_base as f64 + (mu - DEFAULT_MU) * config.display_scale).round() as i32
}

pub fn confidence_of(games_count: usize) -> ConfidenceLevel {
    match games_count {
        0..=4 => ConfidenceLevel::Provisional,
        MIN_RANKED_GAMES.. => ConfidenceLevel::Established,
        _ => ConfidenceLevel::Settling,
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
    cs: f64,
}

impl Totals {
    fn metrics(&self, p: &IngestParticipant) -> [f64; 6] {
        let ka = p.kills.max(0) as f64 + p.assists.max(0) as f64;
        let kp = if self.kills <= 0.0 {
            0.0
        } else {
            (ka / self.kills).clamp(0.0, 1.0)
        };
        [
            (ka / p.deaths.max(1) as f64).ln_1p(),
            kp,
            p.total_damage_to_champions.max(0) as f64 / self.damage.max(1.0),
            p.total_damage_taken.max(0) as f64 / self.damage_taken.max(1.0),
            p.total_heal.max(0) as f64 / self.heal.max(1.0),
            p.gold_earned.max(0) as f64 / self.gold.max(1.0),
        ]
    }

    fn cs_share(&self, p: &IngestParticipant) -> f64 {
        if self.cs <= 0.0 {
            0.0
        } else {
            let my_cs =
                p.total_minions_killed.max(0) as f64 + p.neutral_minions_killed.max(0) as f64;
            (my_cs / self.cs).clamp(0.0, 1.0)
        }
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
        t.cs += p.total_minions_killed.max(0) as f64 + p.neutral_minions_killed.max(0) as f64;
    }
    t
}

pub fn aggregate_stats<'a>(
    games: impl IntoIterator<Item = (&'a MatchIngestPayload, &'a IngestParticipant)>,
) -> PlayerStats {
    let mut s = PlayerStats::default();
    let mut total_damage = 0.0_f64;
    let mut total_gold = 0.0_f64;
    for (game, p) in games {
        let t = totals(game, p.team_id);
        let [_, kp, damage, damage_taken, heal, gold] = t.metrics(p);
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
        s.avg_cs_share += t.cs_share(p);
        total_damage += p.total_damage_to_champions.max(0) as f64;
        total_gold += p.gold_earned.max(0) as f64;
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
    s.avg_cs_share /= n;
    s.damage_conversion_rate = if total_gold > 0.0 {
        total_damage / total_gold
    } else {
        0.0
    };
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

#[derive(Clone, Debug, PartialEq)]
pub struct MatchParticipantScore {
    pub participant_id: i32,
    pub score: f64,
    pub kill_participation: f64,
    pub damage_share: f64,
    pub damage_taken_share: f64,
    pub heal_share: f64,
    pub is_mvp: bool,
    pub is_svp: bool,
}

pub fn score_match_participants(game: &MatchIngestPayload) -> HashMap<i32, MatchParticipantScore> {
    let mut by_team: BTreeMap<i32, Vec<&IngestParticipant>> = BTreeMap::new();
    for p in &game.participants {
        by_team.entry(p.team_id).or_default().push(p);
    }

    let mut result: HashMap<i32, MatchParticipantScore> =
        HashMap::with_capacity(game.participants.len());
    let mut best_winner: Option<(i32, f64, i32, i32)> = None;
    let mut best_loser: Option<(i32, f64, i32, i32)> = None;

    for (team_id, members) in by_team {
        let t = totals(game, team_id);
        let metrics: Vec<[f64; 6]> = members.iter().map(|p| t.metrics(p)).collect();
        let perf = if members.len() >= 2 {
            performance(&metrics)
        } else {
            vec![0.0; members.len()]
        };

        for ((p, m), rel) in members.into_iter().zip(metrics).zip(perf) {
            let ka = p.kills.max(0) as f64 + p.assists.max(0) as f64;
            let kda = ka / p.deaths.max(1) as f64;
            let kp = if m[1].is_finite() {
                m[1].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let damage_share = if m[2].is_finite() {
                m[2].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let damage_taken_share = if m[3].is_finite() {
                m[3].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let heal_share = if m[4].is_finite() {
                m[4].clamp(0.0, 1.0)
            } else {
                0.0
            };

            let base = if p.win { 7.5 } else { 6.0 };
            let kda_bonus = ((kda.ln_1p() - 1.2) * 0.6).clamp(-1.0, 1.8);
            let kp_bonus = ((kp - 0.45) * 2.0).clamp(-0.8, 1.2);
            let raw = base + rel * 2.5 + kda_bonus * 0.4 + kp_bonus * 0.4;
            let score = if raw.is_finite() {
                raw.clamp(1.0, 15.0)
            } else {
                base
            };

            let kda_net = p.kills.saturating_add(p.assists).saturating_sub(p.deaths);
            let cand = (
                p.participant_id,
                score,
                p.total_damage_to_champions,
                kda_net,
            );
            let slot = if p.win {
                &mut best_winner
            } else {
                &mut best_loser
            };
            let replace = match *slot {
                None => true,
                Some((best_id, best_score, best_dmg, best_net)) => score
                    .total_cmp(&best_score)
                    .then_with(|| p.total_damage_to_champions.cmp(&best_dmg))
                    .then_with(|| kda_net.cmp(&best_net))
                    .then_with(|| best_id.cmp(&p.participant_id))
                    .is_gt(),
            };
            if replace {
                *slot = Some(cand);
            }

            result.insert(
                p.participant_id,
                MatchParticipantScore {
                    participant_id: p.participant_id,
                    score,
                    kill_participation: kp,
                    damage_share,
                    damage_taken_share,
                    heal_share,
                    is_mvp: false,
                    is_svp: false,
                },
            );
        }
    }

    if let Some((pid, ..)) = best_winner {
        if let Some(entry) = result.get_mut(&pid) {
            entry.is_mvp = true;
        }
    }
    if let Some((pid, ..)) = best_loser {
        if let Some(entry) = result.get_mut(&pid) {
            entry.is_svp = true;
        }
    }

    result
}

pub fn replay_all_matches(
    player_ids: &[String],
    account_to_player: &HashMap<String, String>,
    matches: &[ReplayMatchInput<'_>],
    config: &ScoringConfig,
) -> ReplayOutput {
    replay(player_ids, account_to_player, matches, config, false)
}

pub fn replay_with_residual_fix(
    player_ids: &[String],
    account_to_player: &HashMap<String, String>,
    matches: &[ReplayMatchInput<'_>],
    config: &ScoringConfig,
) -> ReplayOutput {
    replay(player_ids, account_to_player, matches, config, true)
}

fn replay(
    player_ids: &[String],
    account_to_player: &HashMap<String, String>,
    matches: &[ReplayMatchInput<'_>],
    config: &ScoringConfig,
    fixed: bool,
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
            let omega = variance / c
                * if win {
                    1.0 - pw
                } else if fixed {
                    pw - 1.0
                } else {
                    -pw
                };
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
    fn confidence_changes_at_five_and_ten_games() {
        for (games, expected) in [
            (0, ConfidenceLevel::Provisional),
            (4, ConfidenceLevel::Provisional),
            (5, ConfidenceLevel::Settling),
            (9, ConfidenceLevel::Settling),
            (10, ConfidenceLevel::Established),
            (15, ConfidenceLevel::Established),
        ] {
            assert_eq!(confidence_of(games), expected, "{games} games");
        }
    }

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
        assert!(d[0].sigma_after < DEFAULT_SIGMA);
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
        assert_eq!(stats.avg_cs_share, 0.0);
        assert_eq!(stats.damage_conversion_rate, 0.0);
    }

    #[test]
    fn aggregates_damage_conversion_and_cs_share() {
        let game = MatchIngestPayload {
            participants: vec![
                IngestParticipant {
                    team_id: 100,
                    gold_earned: 10_000,
                    total_damage_to_champions: 18_000,
                    total_minions_killed: 50,
                    neutral_minions_killed: 10,
                    ..Default::default()
                },
                IngestParticipant {
                    team_id: 100,
                    gold_earned: 10_000,
                    total_damage_to_champions: 12_000,
                    total_minions_killed: 40,
                    neutral_minions_killed: 0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let stats = aggregate_stats([(&game, &game.participants[0])]);
        assert!((stats.damage_conversion_rate - 1.8).abs() < 1e-9);
        assert!((stats.avg_cs_share - 0.6).abs() < 1e-9);
        assert!((stats.avg_gold_share - 0.5).abs() < 1e-9);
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

    #[test]
    fn score_match_assigns_single_mvp_and_svp_with_finite_scores() {
        let mut participants = Vec::new();
        for i in 1..=5 {
            participants.push(IngestParticipant {
                participant_id: i,
                team_id: 100,
                win: true,
                kills: if i == 2 { 12 } else { 2 },
                deaths: if i == 2 { 1 } else { 4 },
                assists: if i == 2 { 10 } else { 3 },
                total_damage_to_champions: if i == 2 { 32000 } else { 9000 },
                total_damage_taken: if i == 2 { 18000 } else { 12000 },
                total_heal: if i == 2 { 6000 } else { 2000 },
                ..Default::default()
            });
        }
        for i in 6..=10 {
            participants.push(IngestParticipant {
                participant_id: i,
                team_id: 200,
                win: false,
                kills: if i == 8 { 9 } else { 1 },
                deaths: if i == 8 { 2 } else { 6 },
                assists: if i == 8 { 6 } else { 2 },
                total_damage_to_champions: if i == 8 { 28000 } else { 7000 },
                total_damage_taken: if i == 8 { 19000 } else { 11000 },
                total_heal: if i == 8 { 4500 } else { 1500 },
                ..Default::default()
            });
        }
        let game = MatchIngestPayload {
            participants,
            ..Default::default()
        };
        let scored = score_match_participants(&game);
        assert_eq!(scored.len(), 10);
        assert!(scored
            .values()
            .all(|s| s.score.is_finite() && (1.0..=15.0).contains(&s.score)));
        assert_eq!(scored.values().filter(|s| s.is_mvp).count(), 1);
        assert_eq!(scored.values().filter(|s| s.is_svp).count(), 1);
        assert!(scored[&2].is_mvp);
        assert!(scored[&8].is_svp);
        assert!(scored[&2].score > scored[&1].score);
        assert!(scored[&8].score > scored[&6].score);

        // 全零边界数据也必须安全且唯一给出 MVP / SVP。
        let zero_game = MatchIngestPayload {
            participants: vec![
                IngestParticipant {
                    participant_id: 1,
                    team_id: 100,
                    win: true,
                    ..Default::default()
                },
                IngestParticipant {
                    participant_id: 2,
                    team_id: 100,
                    win: true,
                    ..Default::default()
                },
                IngestParticipant {
                    participant_id: 3,
                    team_id: 200,
                    win: false,
                    ..Default::default()
                },
                IngestParticipant {
                    participant_id: 4,
                    team_id: 200,
                    win: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let zero_scores = score_match_participants(&zero_game);
        assert!(zero_scores.values().all(|s| s.score.is_finite()));
        assert!(zero_scores[&1].is_mvp);
        assert!(!zero_scores[&2].is_mvp);
        assert!(zero_scores[&3].is_svp);
        assert!(!zero_scores[&4].is_svp);
    }

    #[test]
    fn zero_team_kills_with_assists_clamps_kill_participation() {
        let game = MatchIngestPayload {
            participants: vec![IngestParticipant {
                participant_id: 1,
                team_id: 100,
                win: false,
                kills: 0,
                deaths: 3,
                assists: 4,
                ..Default::default()
            }],
            ..Default::default()
        };
        let scored = score_match_participants(&game);
        assert!(scored[&1].score.is_finite());
        assert_eq!(scored[&1].kill_participation, 0.0);
        let stats = aggregate_stats([(&game, &game.participants[0])]);
        assert_eq!(stats.avg_kill_participation, 0.0);
    }
}
