//! 玩家端查询范围。浏览历史不修改用于同步和分队的当前发布。
use crate::{
    insights::Load,
    state::{DetailSource, RosterState},
    AppCommand, ZhenxinApp,
};
use zhenxin_core::SeasonSummary;

pub const PRESEASON: i64 = 0;
pub const ALL_SEASONS: i64 = -1;

#[derive(Default)]
pub struct StandingsView {
    pub season_id: Option<i64>,
    pub historical: Load<RosterState>,
}

pub fn season_label(id: i64) -> String {
    match id {
        PRESEASON => "预赛季".into(),
        ALL_SEASONS => "全部赛季".into(),
        _ => format!("S{id}"),
    }
}

/// `None` 始终跟随当前赛季；显式历史选择在换季后仍然指向原来的赛季。
pub fn retain_season(list: &[SeasonSummary], selected: Option<i64>, all: bool) -> Option<i64> {
    selected.filter(|&id| {
        list.iter().any(|s| s.season.id == id) || (all && id == ALL_SEASONS && !list.is_empty())
    })
}

pub fn matches_season(query: Option<i64>, current: Option<i64>, actual: Option<i64>) -> bool {
    actual == query.or(current)
}

pub fn matches_history_season(
    query: Option<i64>,
    current: Option<i64>,
    actual: Option<i64>,
) -> bool {
    if query == Some(ALL_SEASONS) {
        // 全量列表不是某一个赛季。逐场仍返回各自的归属。
        matches!(actual, None | Some(ALL_SEASONS))
    } else {
        matches_season(query, current, actual)
    }
}

impl ZhenxinApp {
    pub fn set_standings_season(&mut self, id: Option<i64>) {
        self.standings.season_id = id;
        self.expanded_player_id = None;
        self.load_standings();
    }

    pub fn load_standings(&mut self) {
        if let Some(id) = self.standings.season_id.filter(|&id| id > PRESEASON) {
            if self.server.connected && self.roster.publication().is_some() {
                self.runtime.send(AppCommand::LoadStandings {
                    config_gen: self.config_gen,
                    req_id: self.standings.historical.start(),
                    season_id: id,
                });
                return;
            }
        }
        self.standings.historical.clear();
    }

    pub fn set_record_season(&mut self, id: Option<i64>) {
        if self.record.season_id == id {
            return;
        }
        self.record.season_id = id;
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1);
        self.record.record = None;
        self.record.loaded_record_query = None;
        self.record.pending_record_query = None;
        self.record.loading_record = false;
        self.record.error = None;
        self.record.error_expires_at = None;
        self.record.page = 1;
        self.record.close_personal_detail();
        if self.server.connected && self.roster.publication().is_some() {
            if let Some(player) = self.record.selected_player_id.clone() {
                self.request_player_record(player, self.record.champion_filter, 1, false);
            }
        }
    }

    pub fn set_custom_season(&mut self, id: Option<i64>) {
        self.insights.query.season_id = id;
        if id.or(self.roster.season_id) == Some(PRESEASON) {
            self.insights.query.status = None;
        }
        if self.record.detail_source == Some(DetailSource::CustomMatches) {
            self.close_match_detail();
        }
        self.refresh_custom_matches(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::Season;

    #[test]
    fn preseason_only_and_disabled_have_distinct_query_scopes() {
        let preseason = SeasonSummary::default();
        assert_eq!(retain_season(&[preseason], Some(0), false), Some(0));
        assert_eq!(retain_season(&[], Some(0), false), None);
        assert_eq!(retain_season(&[], Some(-1), true), None);
        assert!(matches_season(None, None, None));
        assert!(matches_season(None, Some(0), Some(0)));
        assert!(!matches_season(None, Some(0), None));
    }

    #[test]
    fn late_season_results_never_replace_the_current_scope() {
        let list = [0, 1, 2].map(|id| SeasonSummary {
            season: Season {
                id,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(retain_season(&list, None, false), None);
        assert_eq!(retain_season(&list, Some(1), false), Some(1));
        assert_eq!(retain_season(&list, Some(3), false), None);
        assert_eq!(retain_season(&list, Some(-1), true), Some(-1));
        assert!(!matches_season(None, Some(2), Some(1)));
        assert!(matches_season(Some(1), Some(2), Some(1)));
        assert!(!matches_season(Some(1), Some(2), Some(2)));
        assert!(matches_history_season(Some(-1), Some(2), None));
        assert!(!matches_history_season(Some(-1), Some(2), Some(2)));
    }
}
