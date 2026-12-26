use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use zhenxin_core::{MatchIngestPayload, ScoringConfig};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EligibilityResult {
    pub matched_roster_count: usize,
    pub is_eligible_mode: bool,
    pub is_valid_custom: bool,
    pub reason: String,
}

pub fn complete_teams(game: &MatchIngestPayload) -> bool {
    let mut outcomes = [None; 2];
    for p in &game.participants {
        let index = match p.team_id {
            100 => 0,
            200 => 1,
            _ => return false,
        };
        if outcomes[index]
            .replace(p.win)
            .is_some_and(|old| old != p.win)
        {
            return false;
        }
    }
    matches!(outcomes, [Some(a), Some(b)] if a != b)
}

pub fn evaluate_match(
    payload: &MatchIngestPayload,
    account_to_player: &HashMap<String, String>,
    manual_override: Option<bool>,
    config: &ScoringConfig,
) -> EligibilityResult {
    let matched_roster_count = payload
        .participants
        .iter()
        .filter(|p| !p.puuid.is_empty())
        .filter_map(|p| account_to_player.get(&p.puuid))
        .collect::<HashSet<_>>()
        .len();
    let mode = payload.game_mode.to_ascii_uppercase();
    let exclusion =
        if mode.starts_with("PRACTICE") || mode.starts_with("TUTORIAL") || payload.queue_id == 3140
        {
            Some("练习或教学模式")
        } else if payload.game_duration < config.min_duration_secs {
            Some("时长不足")
        } else if payload.participants.iter().any(|p| p.early_surrender) {
            Some("提前投降")
        } else if !complete_teams(payload) {
            Some("队伍或胜负异常")
        } else {
            None
        };
    let is_eligible_mode = exclusion.is_none();
    let enough = matched_roster_count >= config.min_roster_matches;
    let reason = match manual_override {
        Some(true) => "手动计入",
        Some(false) => "手动排除",
        None => exclusion.unwrap_or(if enough {
            "自动计入"
        } else {
            "名单人数不足"
        }),
    };
    EligibilityResult {
        matched_roster_count,
        is_eligible_mode,
        is_valid_custom: manual_override.unwrap_or(is_eligible_mode && enough),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::IngestParticipant;

    #[test]
    fn aliases_count_once_and_overrides_preserve_diagnostics() {
        let accounts = HashMap::from([
            ("one".to_string(), "a".to_string()),
            ("alt".to_string(), "a".to_string()),
            ("two".to_string(), "b".to_string()),
        ]);
        let config = ScoringConfig {
            min_roster_matches: 2,
            ..Default::default()
        };
        let mut game = MatchIngestPayload {
            game_duration: config.min_duration_secs,
            participants: vec![
                IngestParticipant {
                    puuid: "one".into(),
                    team_id: 100,
                    win: true,
                    ..Default::default()
                },
                IngestParticipant {
                    puuid: "alt".into(),
                    team_id: 200,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let check = |g: &MatchIngestPayload, flag| evaluate_match(g, &accounts, flag, &config);
        assert_eq!(check(&game, None).matched_roster_count, 1);
        assert!(!check(&game, None).is_valid_custom);
        game.participants[1].puuid = "two".into();
        assert!(check(&game, None).is_valid_custom);
        assert!(!check(&game, Some(false)).is_valid_custom);
        for mode in ["PrAcTiCeTool", "tutorial_1"] {
            game.game_mode = mode.into();
            assert!(!check(&game, None).is_eligible_mode);
            assert!(check(&game, Some(true)).is_valid_custom);
        }
        game.game_mode = "CLASSIC".into();
        game.participants[0].early_surrender = true;
        assert!(!check(&game, None).is_valid_custom);
        game.participants[0].early_surrender = false;
        game.participants[1].win = true;
        assert!(!complete_teams(&game));
        assert!(!check(&game, None).is_valid_custom);
    }
}
