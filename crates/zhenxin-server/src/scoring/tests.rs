use super::*;
use zhenxin_core::{
    BalanceConstraints, BalanceMember, ConfidenceLevel, ContributionQuality, FieldQuality,
    MatchPrediction,
};

mod seasons;

// Synthetic two copies of the five archetypes in the design example, not player records.
fn fixture(id: i64) -> GameInput {
    let participants = (0..10)
        .map(|i| {
            let j = i % 5;
            IngestParticipant {
                participant_id: i as i32 + 1,
                team_id: if i < 5 { 100 } else { 200 },
                puuid: format!("p{i}"),
                win: i < 5,
                kills: [18, 5, 2, 20, 5][j],
                deaths: [8, 11, 7, 8, 16][j],
                assists: [17, 36, 41, 6, 11][j],
                gold_earned: [24, 19, 17, 22, 18][j] * 800,
                total_damage_to_champions: [35, 14, 10, 30, 11][j] * 2000,
                total_damage_taken: [12, 36, 12, 10, 30][j] * 2000,
                damage_to_turrets: [30, 5, 5, 60, 0][j] * 100,
                ..Default::default()
            }
        })
        .collect();
    GameInput {
        game: MatchIngestPayload {
            game_id: id,
            platform_id: "TEST".into(),
            game_creation_ms: id * 600_000,
            game_duration: 420,
            game_mode: "KIWI".into(),
            game_type: "CUSTOM_GAME".into(),
            queue_id: 3270,
            map_id: 12,
            participants,
            ..Default::default()
        },
        manual: None,
        registered: false,
        overrides: HashMap::new(),
    }
}

fn roster(count: usize) -> (Vec<String>, HashMap<String, String>) {
    let ids: Vec<_> = (0..count).map(|i| format!("s{i}")).collect();
    let accounts = ids
        .iter()
        .enumerate()
        .map(|(i, s)| (format!("p{i}"), s.clone()))
        .collect();
    (ids, accounts)
}

fn run(games: &[GameInput]) -> ReplayOutput {
    let (ids, accounts) = roster(10);
    replay(games, &accounts, &ids, &Default::default())
}

fn prediction(game: &GameResult) -> &MatchPrediction {
    game.decision.prediction.as_ref().unwrap()
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-10, "{a} != {b}");
}

#[test]
fn numerical_example_is_symmetric_but_can_reverse_outcomes() {
    let result = run(&[fixture(1)]);
    let game = &result.games[0];
    let pred = prediction(game);
    near(pred.blue_win_probability, 0.5);
    near(pred.outcome_weight, 0.30);
    near(pred.personal_weight, 0.70);
    near(pred.history_confidence, 0.0);
    // Unrounded third winner: +21.4177343826, not +22 from the draft example.
    let deltas = [27, 37, 21, 4, -18, -1, 8, -7, -25, -47];
    for (i, d) in game.deltas.iter().enumerate() {
        let c = d.contribution.as_ref().unwrap();
        assert_eq!((c.score * 10.0).round() as i32, [76, 81, 73, 62, 34][i % 5]);
        assert_eq!(d.delta, Some(deltas[i]));
        let event = d.event.as_ref().unwrap();
        near(
            (event.mu_after - event.mu_before) * 40.0,
            event.personal_delta + event.outcome_delta,
        );
        assert!(event.sigma_after < event.sigma_before);
        near(event.outcome_residual, if i < 5 { 0.5 } else { -0.5 });
        near(c.raw, game.deltas[i % 5].contribution.as_ref().unwrap().raw);
        near(
            c.score,
            result.ratings[&d.subject_id].average_contribution.unwrap(),
        );
    }
    assert_eq!(result.ratings["s1"].mvp_count, 1);
    assert_eq!(result.ratings["s6"].svp_count, 1);
    assert_eq!(result.ratings["s6"].losses_with_gain, 1);
    assert_eq!(result.ratings["s4"].wins_with_loss, 1);
    assert_eq!(result.ratings["s1"].above_expected, 1);
    near(
        game.deltas[1].contribution.as_ref().unwrap().frontline,
        5.0 / 6.0,
    );
    near(game.deltas[4].contribution.as_ref().unwrap().frontline, 0.0);
    near(
        game.deltas[2].event.as_ref().unwrap().personal_residual,
        0.11022265445317077,
    );
}

#[test]
fn manual_or_registration_never_overrides_hard_checks() {
    let archived: [fn(&mut MatchIngestPayload); 6] = [
        |g| g.game_mode = "TUTORIAL".into(),
        |g| g.game_type = "MATCHED_GAME".into(),
        |g| g.queue_id = 2400,
        |g| g.map_id = 11,
        |g| g.game_duration = 419,
        |g| g.participants[0].early_surrender = true,
    ];
    let review: [fn(&mut MatchIngestPayload); 10] = [
        |g| g.game_type.clear(),
        |g| g.queue_id = 9001,
        |g| g.participants[0].win = false,
        |g| g.participants[0].capture.win = FieldQuality::Missing,
        |g| g.participants[0].puuid.clear(),
        |g| g.participants[0].puuid = "0000-0000".into(),
        |g| g.participants[0].puuid = "p1".into(),
        |g| g.participants[0].participant_id = 0,
        |g| g.participants[0].participant_id = -2,
        |g| g.participants[0].participant_id = 2,
    ];
    for (status, cases) in [
        (RatingStatus::Archived, archived.as_slice()),
        (RatingStatus::Review, review.as_slice()),
    ] {
        for change in cases {
            let mut g = fixture(1);
            g.manual = Some(true);
            g.registered = true;
            change(&mut g.game);
            let r = run(&[g]);
            assert_eq!(r.games[0].decision.status, status);
            assert_eq!(r.games[0].deltas.len(), 10);
            assert!(r.games[0]
                .deltas
                .iter()
                .all(|d| d.delta.is_none() && d.event.is_none()));
            assert!(r.ratings.values().all(|v| v.games_count == 0));
        }
    }
}

#[test]
fn asymmetric_rosters_need_approval_and_suggestions_cannot_chain() {
    let (ids, mut accounts) = roster(10);
    accounts.retain(|id, _| !matches!(id.as_str(), "p3" | "p4" | "p8" | "p9"));
    let first = fixture(1);
    let mut second = fixture(2);
    second.game.participants[5].puuid = "sub1".into();
    second.game.participants[6].puuid = "sub2".into();
    let mut third = second.clone();
    third.game.game_id = 3;
    third.game.participants[7].puuid = "sub3".into();
    let r = replay(
        &[first, second.clone(), third],
        &accounts,
        &ids,
        &Default::default(),
    );
    assert_eq!(r.games[0].decision.status, RatingStatus::Rated);
    assert_eq!(r.games[1].decision.status, RatingStatus::Review);
    assert!(r.games[1]
        .decision
        .reason_codes
        .iter()
        .any(|s| s == "RECENT_OVERLAP"));
    assert!(!r.games[2]
        .decision
        .reason_codes
        .iter()
        .any(|s| s == "RECENT_OVERLAP"));
    accounts.insert("p3".into(), "s3".into());
    accounts.insert("p4".into(), "s4".into());
    for (manual, registered, expected) in [
        (None, false, RatingStatus::Review),
        (None, true, RatingStatus::Rated),
        (Some(true), false, RatingStatus::Rated),
        (Some(false), true, RatingStatus::Archived),
    ] {
        second.manual = manual;
        second.registered = registered;
        let r = replay(
            std::slice::from_ref(&second),
            &accounts,
            &ids,
            &Default::default(),
        );
        let d = &r.games[0].decision;
        assert_eq!((d.blue_roster, d.red_roster), (5, 1));
        assert_eq!(d.status, expected);
    }
}

#[test]
fn guest_history_promotes_via_replay_and_single_game_corrections_win() {
    let games: Vec<_> = (1..=10).map(fixture).collect();
    let (ids, accounts) = roster(9);
    let out = replay(&games, &accounts, &ids, &Default::default());
    let guest = &out.ratings["guest:p9"];
    assert_eq!(guest.games_count, 10);
    assert_eq!(guest.rank, None);
    assert_eq!(
        out.games[1].deltas[9].score_before,
        out.games[0].deltas[9].score_after
    );
    assert_eq!(out.games[1].deltas[9].player_id, None);
    let promoted = run(&games);
    assert_eq!(promoted.ratings["s9"].games_count, 10);
    near(promoted.ratings["s9"].mu, guest.mu);
    assert_eq!(promoted.ratings.len(), 10);
    let mut corrected = fixture(1);
    corrected.overrides.insert(1, "s1".into());
    assert_eq!(
        run(&[corrected.clone()]).games[0].decision.status,
        RatingStatus::Review
    );
    corrected.overrides.insert(1, "guest:other".into());
    let r = run(&[corrected, fixture(2)]);
    assert_eq!(r.ratings["guest:other"].games_count, 1);
    assert_eq!(r.ratings["s0"].games_count, 1);
}

#[test]
fn missing_stats_disable_both_sides_without_reweighting() {
    let mut g = fixture(1);
    g.game.participants[0].capture.damage_to_turrets = FieldQuality::Missing;
    let r = run(&[g.clone()]);
    assert_eq!(
        r.games[0].decision.contribution_quality,
        ContributionQuality::WithoutTurrets
    );
    assert!(r.games[0]
        .deltas
        .iter()
        .all(|d| d.contribution.as_ref().unwrap().turrets == 0.0));
    let cases: [fn(&mut [IngestParticipant]); 4] = [
        |p| p[0].capture.kills = FieldQuality::Conflict,
        |p| p[..5].iter_mut().for_each(|x| x.gold_earned = 0),
        |p| {
            p[5..].iter_mut().for_each(|x| {
                x.total_damage_taken = 0;
                x.total_damage_to_champions = 0;
            })
        },
        |p| {
            p[0] = IngestParticipant {
                team_id: 100,
                participant_id: 1,
                puuid: "p0".into(),
                win: true,
                ..Default::default()
            }
        },
    ];
    for change in cases {
        let mut missing = g.clone();
        change(&mut missing.game.participants);
        let out = run(&[missing, fixture(2)]);
        assert_eq!(
            out.games[0].decision.contribution_quality,
            ContributionQuality::OutcomeOnly
        );
        for d in &out.games[0].deltas {
            let e = d.event.as_ref().unwrap();
            assert!(d.contribution.is_none());
            near(e.personal_delta, 0.0);
            near(e.personal_residual, 0.0);
            let u = e.sigma_before.powi(2) + 0.083_f64.powi(2);
            let c = (10.0 * (u + (25.0_f64 / 6.0).powi(2))).sqrt();
            near(e.outcome_delta.abs(), 40.0 * u / c * 0.30 * 0.5);
            near(
                e.sigma_after.powi(2),
                1.0 / (1.0 / u + 0.30 * 0.25 / c.powi(2)),
            );
        }
        assert_eq!(out.ratings["s0"].games_count, 2);
        near(
            out.ratings["s0"].average_contribution.unwrap(),
            out.games[1].deltas[0].contribution.as_ref().unwrap().score,
        );
    }
}

#[test]
fn inspection_matches_replay_without_historical_or_prediction_fields() {
    let (ids, accounts) = roster(10);
    let config = ScoringConfig::default();
    let mut input = fixture(2);
    input.game.participants[1].capture.damage_to_turrets = FieldQuality::Conflict;
    let decision = inspect(&input, &accounts, &ids, &config);
    assert_eq!(decision.status, RatingStatus::Rated);
    assert_eq!(decision.blue_roster, 5);
    assert_eq!(
        decision.contribution_quality,
        ContributionQuality::WithoutTurrets
    );
    assert!(decision.prediction.is_none());
    let mut out = run(&[fixture(1), input.clone()]);
    assert!(out.games[1].decision.prediction.take().is_some());
    assert_eq!(out.games[1].decision, decision);
    input.manual = Some(true);
    for invalid in [
        " \tp0\r\n",
        "p 0",
        "p\t0",
        "p\u{3000}0",
        " 0000-0000 ",
        "temporary:other",
        "\n",
    ] {
        input.game.participants[0].puuid = invalid.into();
        let invalid_decision = inspect(&input, &accounts, &ids, &config);
        assert_eq!(invalid_decision.status, RatingStatus::Review);
        assert_eq!(invalid_decision.reason_codes, ["INVALID_IDENTITY"]);
    }
    input.manual = None;
    input.game.participants[0].puuid = "p0".into();
    for p in &mut input.game.participants[..3] {
        p.puuid.push_str("-new");
    }
    let d = inspect(&input, &accounts, &ids, &config);
    assert_eq!(d.reason_codes, ["INSUFFICIENT_ROSTER"]);
}

#[test]
fn verified_individual_zeros_are_not_a_missing_legacy_stats_object() {
    let (ids, accounts) = roster(10);
    let quality =
        |g: &GameInput| inspect(g, &accounts, &ids, &Default::default()).contribution_quality;
    let mut g = fixture(1);
    g.game.participants[0] = IngestParticipant {
        team_id: 100,
        participant_id: 1,
        puuid: "p0".into(),
        win: true,
        ..Default::default()
    };
    assert_eq!(quality(&g), ContributionQuality::OutcomeOnly);
    let q = &mut g.game.participants[0].capture;
    q.kills = FieldQuality::Verified;
    q.deaths = FieldQuality::Verified;
    q.assists = FieldQuality::Verified;
    q.gold_earned = FieldQuality::Verified;
    q.total_damage_taken = FieldQuality::Verified;
    q.total_damage_to_champions = FieldQuality::Verified;
    assert_eq!(quality(&g), ContributionQuality::Full);
    let verified = g.game.participants[0].capture.clone();
    for p in &mut g.game.participants[..5] {
        p.capture = verified.clone();
        p.gold_earned = 0;
    }
    assert_eq!(quality(&g), ContributionQuality::OutcomeOnly);
}

#[test]
fn smaller_teams_only_get_recaps() {
    for size in [3, 4] {
        let mut g = fixture(1);
        g.game
            .participants
            .retain(|p| (p.participant_id - 1) % 5 < size);
        g.manual = Some(true);
        let r = run(&[g]);
        assert_eq!(r.games[0].decision.status, RatingStatus::Archived);
        assert!(r.games[0]
            .deltas
            .iter()
            .all(|d| d.contribution.is_some() && d.event.is_none()));
        assert!(r
            .ratings
            .values()
            .all(|r| r == &initial(&Default::default())));
    }
}

#[test]
fn chronological_replay_is_permutation_invariant_and_ignores_v1_weight() {
    let (ids, accounts) = roster(10);
    let mut games: Vec<_> = (1..=10).map(fixture).collect();
    games[1].game.game_creation_ms = 600_000;
    let mut other = games[0].clone();
    other.game.platform_id = "OTHER".into();
    games.push(other);
    let baseline = run(&games);
    assert_eq!(baseline.games[0].platform_id, "OTHER");
    assert_eq!(baseline.games[1].game_id, 1);
    assert_eq!(baseline.games[2].game_id, 2);
    games.reverse();
    for g in &mut games {
        g.game.participants.reverse();
        for p in &mut g.game.participants {
            p.total_heal = i32::MAX;
        }
    }
    let changed = replay(
        &games,
        &accounts,
        &ids,
        &ScoringConfig {
            perf_weight: 0.0,
            ..Default::default()
        },
    );
    assert_eq!(baseline.ratings, changed.ratings);
    for (a, b) in baseline.games.iter().zip(&changed.games) {
        assert_eq!(a.decision, b.decision);
        assert_eq!(a.deltas, b.deltas);
        assert!(a
            .deltas
            .windows(2)
            .all(|pair| pair[0].participant_id < pair[1].participant_id));
    }
}

#[test]
fn ratings_are_frozen_and_repeat_is_scoped_to_real_lineup() {
    let first = fixture(1);
    let mut separate = fixture(2);
    separate.registered = true;
    for p in &mut separate.game.participants {
        p.puuid.push_str("-other");
    }
    let mut mirror = fixture(3);
    for p in &mut mirror.game.participants {
        p.team_id = 300 - p.team_id;
    }
    let mut replacement = fixture(4);
    replacement.game.participants[0].puuid = "substitute".into();
    let out = run(&[
        first,
        separate,
        mirror,
        replacement,
        fixture(5),
        fixture(14),
        fixture(24),
    ]);
    for (game, factor) in out.games.iter().zip([1.0, 1.0, 0.5, 1.0, 1.0, 0.5, 1.0]) {
        near(prediction(game).repeat_factor, factor);
    }
    let pred = prediction(&out.games[2]);
    near(pred.history_confidence, 0.025);
    near(
        pred.outcome_weight,
        0.30 + 0.20 * pred.balance_factor * 0.025 * 0.5,
    );
    assert!(pred.blue_win_probability < 0.5);
    for d in &out.games[2].deltas {
        let event = d.event.as_ref().unwrap();
        let first = out.games[0].deltas[(d.participant_id - 1) as usize]
            .event
            .as_ref()
            .unwrap();
        near(event.mu_before, first.mu_after);
        near(event.sigma_before, first.sigma_after);
        near(
            event.outcome_residual,
            if d.participant_id <= 5 {
                pred.blue_win_probability
            } else {
                -pred.blue_win_probability
            },
        );
    }
    let prev = out.games[0].deltas[1].contribution.as_ref().unwrap();
    assert_eq!(prev, out.games[2].deltas[1].contribution.as_ref().unwrap());
    assert_eq!(out.ratings["s1"].distinct_opponents, 1);
    assert_eq!(out.ratings["s6"].distinct_opponents, 2);
}

fn uniform(id: i64) -> GameInput {
    let mut g = fixture(id);
    for p in &mut g.game.participants {
        p.kills = 0;
        p.assists = 0;
        p.deaths = 0;
        p.gold_earned = 100;
        p.total_damage_taken = 100;
        p.total_damage_to_champions = 100;
        p.damage_to_turrets = 0;
    }
    g
}

#[test]
fn full_coverage_enables_fifty_fifty_without_a_registration_reward() {
    let mut games: Vec<_> = (1..=11).map(uniform).collect();
    for (index, input) in games.iter_mut().enumerate() {
        // Rotate one position per side. Every player faces five different lineups twice.
        let slot = index % 5;
        let players = &mut input.game.participants;
        let (blue, red) = players.split_at_mut(5);
        std::mem::swap(&mut blue[slot].puuid, &mut red[slot].puuid);
        if (5..10).contains(&index) {
            for p in players {
                p.win = !p.win;
            }
        }
    }
    let manual = run(&games);
    let final_prediction = prediction(&manual.games[10]);
    near(final_prediction.history_confidence, 1.0);
    near(final_prediction.balance_factor, 1.0);
    near(final_prediction.repeat_factor, 1.0);
    near(final_prediction.outcome_weight, 0.50);
    assert!(manual.ratings.values().all(|r| r.distinct_opponents == 5));
    for g in &mut games {
        g.registered = true;
    }
    let registered = run(&games);
    assert_eq!(manual.ratings, registered.ratings);
    assert_eq!(prediction(&registered.games[10]), final_prediction);
}

#[test]
fn aliases_cannot_bypass_uniqueness_and_are_merged_across_games() {
    let (ids, mut accounts) = roster(10);
    accounts.insert("alt".into(), "s0".into());
    let first = fixture(1);
    let mut second = fixture(2);
    second.game.participants[0].puuid = "alt".into();
    let mut conflict = fixture(3);
    conflict.game.participants[9].puuid = "alt".into();
    conflict.manual = Some(true);
    let output = replay(
        &[first, second, conflict],
        &accounts,
        &ids,
        &Default::default(),
    );
    assert_eq!(output.ratings["s0"].games_count, 2);
    near(prediction(&output.games[1]).repeat_factor, 0.5);
    assert_eq!(output.games[2].decision.status, RatingStatus::Review);
    assert_eq!(output.games[2].decision.reason_codes, ["INVALID_IDENTITY"]);
}

#[test]
fn rank_uses_unrounded_mu_and_allows_ties_at_ten_games() {
    let (ids, accounts) = roster(10);
    let games: Vec<_> = (1..=10).map(uniform).collect();
    for (n, level) in [
        (4, ConfidenceLevel::Provisional),
        (5, ConfidenceLevel::Settling),
        (9, ConfidenceLevel::Settling),
    ] {
        let r = run(&games[..n]);
        assert_eq!(r.ratings["s0"].confidence, level);
        assert!(r.ratings.values().all(|p| p.rank.is_none()));
    }
    let r = replay(
        &games,
        &accounts,
        &ids,
        &ScoringConfig {
            display_scale: 0.01,
            ..Default::default()
        },
    );
    for (id, p) in &r.ratings {
        assert_eq!(p.confidence, ConfidenceLevel::Established);
        assert_eq!(p.rank, Some(if id.as_str() < "s5" { 1 } else { 6 }));
        assert_eq!(p.display_score, 1500);
        assert_eq!(p.average_contribution, Some(6.5));
        assert_eq!((p.mvp_count, p.svp_count), (0, 0));
        near(p.history_confidence, 0.25);
    }
    let mut g = uniform(1);
    g.game.participants[0].damage_to_turrets = 1;
    let out = run(&[g]);
    let c = out.games[0].deltas[0].contribution.as_ref().unwrap();
    assert!(c.turrets < 0.001 && c.badge.is_none());
    let mut g = uniform(1);
    g.game.participants[0].damage_to_turrets = 8000;
    g.game.participants[1].damage_to_turrets = 8000;
    let tied = run(&[g]);
    assert_eq!(
        tied.games[0]
            .deltas
            .iter()
            .filter(|d| d.contribution.as_ref().unwrap().badge.is_some())
            .count(),
        2
    );
}

#[test]
fn cap_applies_after_signal_combination_and_sigma_has_a_floor() {
    let (ids, accounts) = roster(10);
    let r = replay(
        &[fixture(1)],
        &accounts,
        &ids,
        &ScoringConfig {
            max_delta_mu: 0.1,
            sigma_min: 8.33,
            ..Default::default()
        },
    );
    let d = &r.games[0].deltas[1];
    let e = d.event.as_ref().unwrap();
    near(e.personal_delta + e.outcome_delta, 36.677844278634126);
    near(e.mu_after - e.mu_before, 0.1);
    near(e.sigma_after, 8.33);
    assert_eq!(d.delta, Some(4));
}

fn members(n: usize) -> Vec<BalanceMember> {
    (0..n)
        .map(|i| BalanceMember {
            id: format!("s{i}"),
            mu: 25.0,
            sigma: 25.0 / 3.0,
            score: 1500,
            ..Default::default()
        })
        .collect()
}

#[test]
fn exhaustive_solver_respects_direction_and_hard_constraints() {
    let cfg = ScoringConfig::default();
    let mut players = members(10);
    let mut rules = BalanceConstraints::default();
    for (n, count) in [(2, 1), (4, 3), (6, 10), (8, 35), (10, 126)] {
        let plans = balance(&players[..n], &rules, &[], &cfg).unwrap();
        assert_eq!(plans.len(), count);
        assert_eq!(plans[0].simulated, n != 10);
        assert_eq!(plans.iter().filter(|p| p.recommended).count(), 1);
        assert_eq!(plans.iter().filter(|p| p.most_balanced).count(), 1);
    }
    rules.locked_red.push("s0".into());
    rules.locked_blue.push("s2".into());
    rules.same_team.push(("s0".into(), "s1".into()));
    rules.split_pairs.push(("s1".into(), "s2".into()));
    let plans = balance(&players[..4], &rules, &[], &cfg).unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].red.members[0].id, "s0");
    assert_eq!(plans[0].red.members[1].id, "s1");
    rules.split_pairs.push(("s0".into(), "s1".into()));
    assert!(balance(&players, &rules, &[], &cfg).is_err());
    rules.locked_blue.push("missing".into());
    assert!(balance(&players, &rules, &[], &cfg).is_err());
    players[1].id = "s0".into();
    assert!(balance(&players, &Default::default(), &[], &cfg).is_err());
    assert!(balance(&players[..1], &Default::default(), &[], &cfg).is_err());
}

#[test]
fn rotation_uses_pair_local_clock_and_cannot_exceed_one_point() {
    let cfg = ScoringConfig::default();
    let mut players = members(4);
    let rules = BalanceConstraints::default();
    let mut recent = vec![vec![("elsewhere".into(), 100)]; 12];
    recent.push(vec![("s0".into(), 100)]);
    recent.push(vec![
        ("s0".into(), 100),
        ("s1".into(), 100),
        ("s2".into(), 200),
        ("s3".into(), 200),
    ]);
    for (adjust, rotated) in [(0.2, true), (2.0, false)] {
        for (player, offset) in players.iter_mut().zip([0.0, 3.0, 3.0 - adjust, adjust]) {
            player.mu = 25.0 + offset;
        }
        let plans = balance(&players, &rules, &recent, &cfg).unwrap();
        let exact = plans.iter().find(|p| p.most_balanced).unwrap();
        near(exact.prob_gap, 0.0);
        assert_eq!(exact.repeat_cost, 19);
        assert_eq!(plans[0].most_balanced, !rotated);
        assert!(plans[0].prob_gap <= 0.01 && plans[0].recommended);
        let mut reversed = players.clone();
        reversed.reverse();
        assert_eq!(plans, balance(&reversed, &rules, &recent, &cfg).unwrap());
    }
}

#[test]
fn room_and_replay_share_prediction_including_tau() {
    let cfg = ScoringConfig {
        tau: 3.0,
        ..Default::default()
    };
    let (ids, accounts) = roster(10);
    let out = replay(&[fixture(1), fixture(2)], &accounts, &ids, &cfg);
    let mut players = members(10);
    for (p, d) in players.iter_mut().zip(&out.games[0].deltas) {
        let e = d.event.as_ref().unwrap();
        p.mu = e.mu_after;
        p.sigma = e.sigma_after;
        p.score = d.score_after.unwrap();
    }
    let mut probabilities = Vec::new();
    for side in [&ids[..5], &ids[5..]] {
        let rules = BalanceConstraints {
            locked_blue: side.to_vec(),
            ..Default::default()
        };
        probabilities.push(balance(&players, &rules, &[], &cfg).unwrap()[0].blue_win_prob);
    }
    assert_eq!(
        probabilities[0],
        prediction(&out.games[1]).blue_win_probability
    );
    near(probabilities[0] + probabilities[1], 1.0);
}
