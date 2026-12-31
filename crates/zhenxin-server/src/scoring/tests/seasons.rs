use super::*;
use zhenxin_core::Season;

fn season(id: i64, start_ms: i64, end_ms: Option<i64>, min_duration_secs: i32) -> Season {
    Season {
        id,
        start_ms,
        end_ms,
        min_duration_secs,
        ..Default::default()
    }
}

fn comparing_games(a: &[GameResult], b: &[GameResult]) {
    assert_eq!(a.len(), b.len());
    for (a, b) in a.iter().zip(b) {
        assert_eq!(a.platform_id, b.platform_id);
        assert_eq!(a.game_id, b.game_id);
        assert_eq!(a.decision, b.decision);
        assert_eq!(a.deltas, b.deltas);
    }
}

#[test]
fn no_season_plan_keeps_original_rating_algorithms() {
    let (ids, accounts) = roster(10);
    let games = [fixture(3), fixture(1), fixture(2)];
    for config in [ScoringConfig::default(), ScoringConfig::v3()] {
        let legacy = replay(&games, &accounts, &ids, &config);
        let output = replay_seasons(&games, &accounts, &ids, &config, &[]);
        assert!(output.seasons.is_empty());
        assert_eq!(output.ratings, legacy.ratings);
        comparing_games(&output.games, &legacy.games);
    }
}

#[test]
fn preseason_keeps_eligible_recaps_with_fixed_duration_but_no_ability() {
    let (ids, accounts) = roster(10);
    let mut games = [fixture(1), fixture(2)];
    games[1].game.game_duration = 600;
    let config = ScoringConfig::v3();
    let output = replay_seasons(
        &games,
        &accounts,
        &ids,
        &config,
        &[season(0, 0, Some(2_000_000), 600)],
    );
    assert!(output.seasons.is_empty());
    assert!(output.ratings.values().all(|r| *r == initial(&config)));
    let too_short = &output.games[0];
    assert!(too_short
        .decision
        .reason_codes
        .iter()
        .any(|c| c == "TOO_SHORT"));
    assert!(too_short.deltas.iter().all(|d| d.contribution.is_none()));

    let recap = &output.games[1];
    let fixed = ScoringConfig {
        min_duration_secs: 600,
        ..config
    };
    let single = preseason_game(&games[1], &accounts, &ids, &fixed);
    comparing_games(std::slice::from_ref(recap), std::slice::from_ref(&single));
    for g in &output.games {
        assert_eq!(g.decision.status, RatingStatus::Archived);
        assert_eq!(g.decision.reason_codes[0], "PRESEASON");
        assert!(g.decision.prediction.is_none());
        assert!(g.deltas.iter().all(|d| d.event.is_none()
            && d.delta.is_none()
            && d.score_before.is_none()
            && d.score_after.is_none()));
    }
    let mut badges: Vec<_> = recap
        .deltas
        .iter()
        .filter_map(|d| d.contribution.as_ref().unwrap().badge.as_deref())
        .collect();
    badges.sort_unstable();
    assert_eq!(badges, ["MVP", "SVP"]);
}

#[test]
fn exclusive_end_boundary_uses_each_season_rule_but_retains_start_order() {
    let (ids, accounts) = roster(10);
    let cutoffs = [1_000_000, 2_000_000];
    let schedule = [
        season(0, 0, Some(cutoffs[0]), 420),
        season(1, cutoffs[0], Some(cutoffs[1]), 600),
        season(2, cutoffs[1], None, 660),
    ];
    let game = |id, end, duration| {
        let mut input = fixture(id);
        input.game.game_creation_ms = end - i64::from(duration) * 1_000;
        input.game.game_duration = duration;
        input
    };
    let games = [
        game(5, cutoffs[1] + 80_000, 600),
        game(3, cutoffs[1], 660),
        game(4, cutoffs[1] - 1, 600),
        game(1, cutoffs[0] - 1, 420),
        game(2, cutoffs[0], 600),
    ];
    let config = ScoringConfig {
        min_duration_secs: 900,
        ..ScoringConfig::v3()
    };
    let output = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    assert_eq!(
        output.games.iter().map(|g| g.game_id).collect::<Vec<_>>(),
        [2, 1, 3, 4, 5]
    );
    assert_eq!(output.seasons.keys().copied().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(output.seasons[&1]["s0"].games_count, 2);
    assert_eq!(output.seasons[&2]["s0"].games_count, 1);
    assert_eq!(output.ratings, output.seasons[&2]);
    assert_eq!(output.games[1].decision.status, RatingStatus::Archived);
    assert_eq!(output.games[1].decision.reason_codes[0], "PRESEASON");
    assert!(output.games[1].deltas[0].contribution.is_some());
    assert_eq!(output.games[4].decision.status, RatingStatus::Archived);
    assert_eq!(output.games[4].decision.reason_codes[0], "TOO_SHORT");
    near(prediction(&output.games[0]).blue_win_probability, 0.5);
    near(prediction(&output.games[2]).blue_win_probability, 0.5);
    assert_eq!(
        output.ratings["s0"].previous_final_score,
        Some(output.seasons[&1]["s0"].display_score)
    );
    assert_eq!(output.ratings["s0"].season_start_score, Some(1500));
    assert_eq!(output.ratings["s0"].inherited_from_season, None);
}

#[test]
fn opening_score_requires_ten_games_and_rounds_both_signs_symmetrically() {
    for (id, games, previous, expected) in [
        ("s0", 10, 1700, 1600),
        ("s0", 10, 1300, 1400),
        ("s0", 10, 1501, 1501),
        ("s0", 10, 1499, 1499),
        ("s0", 10, 1503, 1502),
        ("s0", 10, 1497, 1498),
        ("s0", 10, i32::MIN, -1_073_741_074),
        ("s0", 10, i32::MAX, 1_073_742_574),
        ("s0", 9, 1700, 1500),
        ("s0", 0, 1700, 1500),
        ("guest:p4", 10, 1700, 1600),
        ("guest:temporary:TEST:1:1", 10, 1700, 1500),
    ] {
        let previous = PlayerRating {
            display_score: previous,
            games_count: games,
            ..Default::default()
        };
        assert_eq!(opening_score(id, &previous), expected);
    }
}

#[test]
fn season_uses_inherited_ability_for_prediction_but_resets_statistics() {
    let (mut ids, mut accounts) = roster(10);
    ids.push("unplayed".into());
    accounts.remove("p4");
    let mut games: Vec<_> = (1..=10).map(fixture).collect();
    for game in &mut games {
        game.overrides.insert(10, "guest:temporary:fixture".into());
    }
    let mut next = fixture(11);
    next.game.participants[4].puuid = "new-guest".into();
    games.push(next);
    let schedule = [
        season(0, 0, Some(1), 420),
        season(1, 1, Some(6_500_000), 420),
        season(2, 6_500_000, None, 420),
    ];
    let config = ScoringConfig::v3();
    let out = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    let before = &out.seasons[&1];
    let after = &out.ratings;
    let s2_game = &out.games[10];
    assert!(prediction(s2_game).blue_win_probability > 0.5);
    near(prediction(s2_game).history_confidence, 0.0);
    for d in &s2_game.deltas {
        let p = &after[&d.subject_id];
        let start = before
            .get(&d.subject_id)
            .map_or(1500, |r| opening_score(&d.subject_id, r));
        let e = d.event.as_ref().unwrap();
        assert_eq!(d.score_before, Some(start));
        assert_eq!(p.season_start_score, d.score_before);
        assert_eq!(p.season_net_delta, d.delta);
        assert_eq!(p.games_count, 1);
        assert_eq!(p.distinct_opponents, 1);
        assert_eq!(p.confidence, ConfidenceLevel::Provisional);
        assert_eq!(p.rank, None);
        assert_eq!(p.streak_points, 0);
        assert!(p.best_streak <= 1 && p.current_streak <= 1);
        assert_eq!(
            p.average_contribution,
            d.contribution.as_ref().map(|c| c.score)
        );
        let badge = d.contribution.as_ref().and_then(|c| c.badge.as_deref());
        assert_eq!(p.mvp_count, usize::from(badge == Some("MVP")));
        assert_eq!(p.svp_count, usize::from(badge == Some("SVP")));
        near(e.mu_before, 25.0 + f64::from(start - 1500) / 40.0);
        near(e.sigma_before, 25.0 / 3.0);
    }
    assert_eq!(before["s0"].games_count, 10);
    assert_eq!(before["s0"].best_streak, 10);
    assert!(before["s0"].rank.is_some());
    let guest = &after["guest:p4"];
    assert!(guest.display_score > 1500);
    assert_eq!(
        guest.previous_final_score,
        Some(before["guest:p4"].display_score)
    );
    assert_eq!(guest.games_count, 0);
    assert_eq!(guest.inherited_from_season, Some(1));
    assert_eq!(guest.rank, None);
    assert_eq!(guest.season_net_delta, Some(0));
    assert_eq!(after["guest:temporary:fixture"].display_score, 1500);
    assert_eq!(after["guest:temporary:fixture"].inherited_from_season, None);
    assert_eq!(after["s9"].previous_final_score, None);
    assert_eq!(after["unplayed"].previous_final_score, None);
    assert_eq!(after["guest:new-guest"].season_start_score, Some(1500));
    assert_eq!(after["guest:new-guest"].previous_final_score, None);

    let mut schedule = schedule.to_vec();
    schedule[2].end_ms = Some(7_500_000);
    schedule.push(season(3, 7_500_000, None, 420));
    let next = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    let absent = &next.ratings["guest:p4"];
    assert_eq!(absent.display_score, 1500);
    assert_eq!(absent.previous_final_score, None);
    assert_eq!(
        next.ratings["s0"].previous_final_score,
        Some(after["s0"].display_score)
    );
    assert_eq!(next.ratings["s0"].display_score, 1500);
}

#[test]
fn old_season_game_replays_all_following_seasons_and_is_order_independent() {
    let (ids, accounts) = roster(10);
    let schedule = [
        season(0, 0, Some(1), 420),
        season(1, 1, Some(6_500_000), 420),
        season(2, 6_500_000, Some(12_500_000), 420),
        season(3, 12_500_000, None, 420),
    ];
    let mut games: Vec<_> = (1..=21).filter(|&id| id != 10).map(fixture).collect();
    let config = ScoringConfig::v3();
    let original = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    assert_eq!(original.seasons[&1]["s0"].games_count, 9);
    assert_eq!(original.seasons[&2]["s0"].season_start_score, Some(1500));

    games.push(fixture(10));
    let updated = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    assert_eq!(updated.seasons[&1]["s0"].games_count, 10);
    assert!(updated.seasons[&2]["s0"].season_start_score.unwrap() > 1500);
    for id in [2, 3] {
        let previous = &updated.seasons[&(id - 1)]["s0"];
        let current = &updated.seasons[&id]["s0"];
        assert_eq!(current.inherited_from_season, Some(id - 1));
        assert_eq!(
            current.season_start_score,
            Some(opening_score("s0", previous))
        );
        assert_ne!(
            current.display_score,
            original.seasons[&id]["s0"].display_score
        );
    }

    games.reverse();
    let reversed = replay_seasons(&games, &accounts, &ids, &config, &schedule);
    assert_eq!(updated.seasons, reversed.seasons);
    assert_eq!(updated.ratings, reversed.ratings);
    comparing_games(&updated.games, &reversed.games);
}
