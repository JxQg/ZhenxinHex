use super::{
    game_result, initial, ordered_games, replay, replay_ordered, score_game, skill, GameInput,
    GameResult, ReplayOutput,
};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{season_for, PlayerRating, RatingStatus, ScoringConfig, Season};

const BASE_SCORE: i32 = 1500;

pub(crate) fn can_inherit(id: &str, previous: &PlayerRating) -> bool {
    previous.games_count >= skill::RANKED_GAMES && !id.starts_with("guest:temporary:")
}

/// 仅继承上一季已定级的稳定身份能力，半分向远离零的方向取整。
pub fn opening_score(id: &str, previous: &PlayerRating) -> i32 {
    if !can_inherit(id, previous) {
        return BASE_SCORE;
    }
    let difference = i64::from(previous.display_score) - i64::from(BASE_SCORE);
    // 结果位于基准分和上季最终分之间，必然仍能表示为 i32。
    (i64::from(BASE_SCORE) + (difference + difference.signum()) / 2) as i32
}

/// 单局归档复盘。调用方传入预赛季固化规则，不结算能力或更新阵容历史。
pub fn preseason_game(
    input: &GameInput,
    accounts: &HashMap<String, String>,
    player_ids: &[String],
    config: &ScoringConfig,
) -> GameResult {
    let roster = player_ids.iter().map(String::as_str).collect();
    preseason_game_for_roster(input, accounts, &roster, config)
}

fn preseason_game_for_roster(
    input: &GameInput,
    accounts: &HashMap<String, String>,
    roster: &HashSet<&str>,
    config: &ScoringConfig,
) -> GameResult {
    // V3 贡献只为符合资格的战报计算；必须先算贡献，再改为预赛季归档。
    let (seats, mut decision) = score_game(input, accounts, roster, config);
    decision.status = RatingStatus::Archived;
    decision.reason_codes.insert(0, "PRESEASON".into());
    game_result(&input.game, seats, decision)
}

/// 按推算结束时间归季，各季独立按开局顺序结算，最终按全局开局顺序返回战报。
/// 计划按开季时间排列，最后一项是当前赛季（等待 S1 时仅含编号 0）。
pub fn replay_seasons(
    games: &[GameInput],
    accounts: &HashMap<String, String>,
    player_ids: &[String],
    config: &ScoringConfig,
    seasons: &[Season],
) -> ReplayOutput {
    if seasons.is_empty() {
        return replay(games, accounts, player_ids, config);
    }

    let mut grouped = HashMap::<_, Vec<_>>::new();
    for (index, input) in ordered_games(games).into_iter().enumerate() {
        let id = season_for(seasons, input.game.estimated_end_ms());
        grouped.entry(id).or_default().push((index, input));
    }
    let mut results = vec![None; games.len()];
    let roster: HashSet<_> = player_ids.iter().map(String::as_str).collect();
    let mut output = ReplayOutput::default();
    let mut rule = config.clone();
    if let Some(preseason) = seasons.iter().find(|s| s.id == 0) {
        rule.min_duration_secs = preseason.min_duration_secs;
    }
    for (index, input) in grouped.remove(&0).unwrap_or_default() {
        results[index] = Some(preseason_game_for_roster(input, accounts, &roster, &rule));
    }

    for season in seasons.iter().filter(|s| s.id != 0) {
        rule.min_duration_secs = season.min_duration_secs;
        let priors = match output.seasons.last_key_value() {
            Some((&previous_season, previous)) => previous
                .iter()
                .map(|(id, previous)| {
                    // 上季访客即使本季还没参赛，也保有当前能力投影。
                    let mut prior = skill::initial_at_score(&rule, opening_score(id, previous));
                    prior.previous_final_score =
                        (previous.games_count > 0).then_some(previous.display_score);
                    prior.inherited_from_season =
                        can_inherit(id, previous).then_some(previous_season);
                    (id.clone(), prior)
                })
                .collect(),
            None => player_ids
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        skill::initial_at_score(&rule, rule.display_base),
                    )
                })
                .collect(),
        };
        let games = grouped.remove(&season.id).unwrap_or_default();
        let mut settled = replay_ordered(
            games.iter().map(|(_, input)| *input),
            accounts,
            &roster,
            &rule,
            priors,
        );
        for ((index, _), result) in games.into_iter().zip(settled.games) {
            results[index] = Some(result);
        }
        for rating in settled.ratings.values_mut() {
            // 新访客首局直接使用统一先验，结算后补齐赛季起始分。
            let start = *rating.season_start_score.get_or_insert(rule.display_base);
            rating.season_net_delta = Some(rating.display_score.saturating_sub(start));
        }
        output.seasons.insert(season.id, settled.ratings);
    }

    output.ratings = output.seasons.last_key_value().map_or_else(
        || {
            player_ids
                .iter()
                .map(|id| (id.clone(), initial(config)))
                .collect()
        },
        |(_, current)| current.clone(),
    );
    output.games = results
        .into_iter()
        .map(|result| result.expect("已处理的对局"))
        .collect();
    output
}
