//! 两个列表独立校验请求号。敌友统计在切号时立即撤销，总战绩不依赖 LCU。
use crate::{api::ApiError, state::RosterState, AppCommand, NavTab, ZhenxinApp};
use zhenxin_core::{
    BalanceMember, CustomMatchQuery, CustomMatchesResponse, MatchupsResponse, PlayerMatchup,
};

pub struct Load<T> {
    req_id: u64,
    pub loading: bool,
    pub data: Option<T>,
    pub error: Option<ApiError>,
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Self {
            req_id: 0,
            loading: false,
            data: None,
            error: None,
        }
    }
}

impl<T> Load<T> {
    pub fn clear(&mut self) {
        self.req_id = self.req_id.wrapping_add(1);
        self.loading = false;
        self.data = None;
        self.error = None;
    }

    pub fn start(&mut self) -> u64 {
        self.clear();
        self.loading = true;
        self.req_id
    }

    pub fn accepts(&self, id: u64) -> bool {
        self.loading && id == self.req_id
    }

    pub fn finish(&mut self, result: Result<T, ApiError>) {
        self.loading = false;
        match result {
            Ok(data) => self.data = Some(data),
            Err(error) => self.error = Some(error),
        }
    }
}

#[derive(Default)]
pub struct Insights {
    /// 默认查询始终独立供实时房间、侧栏和浮窗使用。
    pub matchups: Load<MatchupsResponse>,
    pub matchup_season_id: Option<i64>,
    pub historical_matchups: Load<MatchupsResponse>,
    pub matchup_page: usize,
    pub history: Load<CustomMatchesResponse>,
    pub query: CustomMatchQuery,
    pub days: Option<i64>,
}

impl Insights {
    pub fn visible_matchups(&self) -> &Load<MatchupsResponse> {
        if self.matchup_season_id.is_some() {
            &self.historical_matchups
        } else {
            &self.matchups
        }
    }

    // 新查询（包括切回标签或发布刷新）重新锚定相对时间，同轮翻页不移动时间窗。
    fn restart_history(&mut self, now_ms: i64) {
        self.query.since_ms = self.days.map(|n| now_ms - n * 86_400_000);
    }

    // 旧方案只提供账号和兜底名。行标题和胜率必须按同一个当前主体解析。
    pub fn board_identity<'a>(
        &'a self,
        roster: &'a RosterState,
        account: Option<&str>,
        member: &'a BalanceMember,
    ) -> (&'a str, Option<&'a PlayerMatchup>) {
        let Some(puuid) = account.filter(|id| zhenxin_core::valid_capture_account(id)) else {
            return (&member.name, None);
        };
        let current = self.matchups.data.as_ref().is_some_and(|data| {
            data.season_id == roster.season_id
                && roster.matches_publication(
                    &data.run_id,
                    &data.rule_version,
                    data.roster_revision,
                )
        });
        if let Some(player) = roster
            .players
            .iter()
            .find(|p| p.accounts.iter().any(|a| a.puuid == puuid))
        {
            let peer = if current {
                self.peer(&player.id, true)
            } else {
                None
            };
            return (&player.display_name, peer);
        }
        let peer = if current {
            self.peer(puuid, false)
        } else {
            None
        };
        let fallback =
            if member.is_roster_member && !roster.run_id.is_empty() && !roster.from_offline_cache {
                "访客（已解绑）"
            } else {
                &member.name
            };
        (peer.map_or(fallback, |p| p.display_name.as_str()), peer)
    }

    // 仅改浮窗副本中的行标题，不改原方案、成员键和服务端给出的分数。
    #[cfg(any(windows, test))]
    pub fn overlay_board(
        &self,
        roster: &RosterState,
        board: &crate::community::TeamBoard,
    ) -> crate::community::TeamBoard {
        let mut snapshot = board.clone();
        for team in [&mut snapshot.plan.blue, &mut snapshot.plan.red] {
            for member in &mut team.members {
                let account = board.accounts.get(&member.id).map(String::as_str);
                let (name, _) = self.board_identity(roster, account, member);
                if name != member.name {
                    member.name = name.to_owned();
                }
            }
        }
        snapshot
    }

    pub fn peer(&self, key: &str, member: bool) -> Option<&PlayerMatchup> {
        self.matchups.data.as_ref()?.players.iter().find(|peer| {
            let id = if member {
                &peer.player_id
            } else {
                &peer.guest_puuid
            };
            id.as_deref() == Some(key)
        })
    }
}

impl ZhenxinApp {
    pub fn load_matchups(&mut self) {
        self.request_matchups(None);
        if let Some(id) = self.insights.matchup_season_id {
            self.request_matchups(Some(id));
        } else {
            self.insights.historical_matchups.clear();
        }
        self.insights.matchup_page = 1;
    }

    pub fn set_matchup_season(&mut self, season_id: Option<i64>) {
        self.insights.matchup_season_id = season_id;
        self.insights.matchup_page = 1;
        self.insights.historical_matchups.clear();
        if season_id.is_some() || self.insights.matchups.data.is_none() {
            self.request_matchups(season_id);
        }
    }

    fn request_matchups(&mut self, season_id: Option<i64>) {
        let load = if season_id.is_some() {
            &mut self.insights.historical_matchups
        } else {
            &mut self.insights.matchups
        };
        let Some(me) = self.lcu.logged_in() else {
            load.clear();
            return;
        };
        if !self.server.connected
            || self.roster.publication().is_none()
            || season_id.or(self.roster.season_id) == Some(0)
        {
            load.clear();
            return;
        }
        self.runtime.send(AppCommand::LoadMatchups {
            config_gen: self.config_gen,
            req_id: load.start(),
            puuid: me.puuid.clone(),
            season_id,
        });
    }

    pub fn refresh_custom_matches(&mut self, page: usize) {
        self.insights
            .restart_history(chrono::Utc::now().timestamp_millis());
        self.load_custom_matches(page);
    }

    pub fn load_custom_matches(&mut self, page: usize) {
        self.insights.query.page = page.max(1);
        if self.insights.query.season_id.or(self.roster.season_id) == Some(0) {
            self.insights.query.status = None;
        }
        if !self.server.connected || self.roster.publication().is_none() {
            self.insights.history.clear();
            return;
        }
        self.runtime.send(AppCommand::LoadCustomMatches {
            config_gen: self.config_gen,
            req_id: self.insights.history.start(),
            query: self.insights.query.clone(),
        });
    }

    pub fn reload_insights(&mut self) {
        self.load_matchups();
        if self.active_tab == NavTab::CustomMatches {
            self.refresh_custom_matches(self.insights.query.page);
        } else {
            self.insights.history.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rooms_distinguish_account_keys_from_member_keys() {
        let mut insights = Insights::default();
        insights.matchups.finish(Ok(MatchupsResponse {
            season_id: None,
            run_id: "run".into(),
            rule_version: "rule".into(),
            roster_revision: 1,
            players: vec![PlayerMatchup {
                player_id: None,
                guest_puuid: Some("key".into()),
                display_name: "访客".into(),
                ally: Default::default(),
                enemy: Default::default(),
            }],
        }));
        assert!(insights.peer("key", true).is_none());
        assert_eq!(insights.peer("key", false).unwrap().display_name, "访客");
        insights.matchups.clear();
        assert!(insights.peer("key", false).is_none());
    }

    #[test]
    fn old_plan_guest_is_resolved_against_the_current_publication() {
        let mut insights = Insights::default();
        let mut roster = RosterState {
            run_id: "new".into(),
            rule_version: "v2".into(),
            roster_revision: 2,
            players: vec![zhenxin_core::PlayerProfile {
                id: "member".into(),
                display_name: "已入册".into(),
                accounts: vec![zhenxin_core::PlayerAccount {
                    puuid: "old-guest".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        insights.matchups.finish(Ok(MatchupsResponse {
            season_id: None,
            run_id: "new".into(),
            rule_version: "v2".into(),
            roster_revision: 2,
            players: vec![PlayerMatchup {
                player_id: Some("member".into()),
                guest_puuid: None,
                display_name: "已入册".into(),
                ally: Default::default(),
                enemy: Default::default(),
            }],
        }));
        let mut board = crate::community::TeamBoard::default();
        board.accounts.insert("old".into(), "old-guest".into());
        board.plan.blue.members.push(BalanceMember {
            id: "old".into(),
            name: "旧访客名".into(),
            ..Default::default()
        });
        for was_member in [false, true] {
            board.plan.blue.members[0].is_roster_member = was_member;
            let (name, peer) =
                insights.board_identity(&roster, Some("old-guest"), &board.plan.blue.members[0]);
            assert_eq!(name, "已入册");
            assert_eq!(peer.unwrap().player_id.as_deref(), Some("member"));
            assert_eq!(
                insights.overlay_board(&roster, &board).plan.blue.members[0].name,
                name
            );
        }
        roster.roster_revision += 1;
        roster.players[0].display_name = "新名称".into();
        let member = &board.plan.blue.members[0];
        assert_eq!(
            insights.board_identity(&roster, Some("old-guest"), member),
            ("新名称", None)
        );
        assert_eq!(
            insights.overlay_board(&roster, &board).plan.blue.members[0].name,
            "新名称"
        );
        roster.players.clear();
        assert_eq!(
            insights.board_identity(&roster, Some("old-guest"), member),
            ("访客（已解绑）", None)
        );
        assert_eq!(
            insights.overlay_board(&roster, &board).plan.blue.members[0].name,
            "访客（已解绑）"
        );
        assert_eq!(
            insights.board_identity(&roster, None, member),
            ("旧访客名", None)
        );
    }

    #[test]
    fn rolling_history_window_refreshes_between_queries_only() {
        let mut insights = Insights {
            days: Some(7),
            ..Default::default()
        };
        insights.restart_history(8 * 86_400_000);
        insights.query.page = 2;
        assert_eq!(insights.query.since_ms, Some(86_400_000));
        insights.restart_history(9 * 86_400_000);
        assert_eq!(insights.query.since_ms, Some(2 * 86_400_000));
        insights.days = None;
        insights.restart_history(10 * 86_400_000);
        assert_eq!(insights.query.since_ms, None);
    }

    #[test]
    fn switching_accounts_or_pages_rejects_late_results() {
        let mut load = Load::default();
        let first = load.start();
        let second = load.start();
        assert!(!load.accepts(first));
        assert!(load.accepts(second));
        load.finish(Ok(1));
        assert!(!load.accepts(second));
        let third = load.start();
        assert!(load.data.is_none());
        load.clear();
        assert!(!load.accepts(third));
    }

    #[test]
    fn historical_matchups_are_never_used_for_room_peers() {
        let mut insights = Insights {
            matchup_season_id: Some(1),
            ..Default::default()
        };
        let current = MatchupsResponse {
            season_id: Some(2),
            run_id: "published".into(),
            rule_version: "v3".into(),
            roster_revision: 4,
            players: vec![PlayerMatchup {
                player_id: None,
                guest_puuid: Some("guest".into()),
                display_name: "本季".into(),
                ally: Default::default(),
                enemy: Default::default(),
            }],
        };
        let mut historical = current.clone();
        historical.season_id = Some(1);
        historical.players[0].display_name = "旧季".into();
        insights.matchups.finish(Ok(current));
        insights.historical_matchups.finish(Ok(historical));
        let mut roster = RosterState {
            season_id: Some(2),
            run_id: "published".into(),
            rule_version: "v3".into(),
            roster_revision: 4,
            ..Default::default()
        };
        let member = BalanceMember {
            name: "访客".into(),
            ..Default::default()
        };
        assert_eq!(
            insights.visible_matchups().data.as_ref().unwrap().players[0].display_name,
            "旧季"
        );
        assert_eq!(
            insights.board_identity(&roster, Some("guest"), &member).0,
            "本季"
        );
        roster.season_id = Some(3);
        assert!(insights
            .board_identity(&roster, Some("guest"), &member)
            .1
            .is_none());
    }
}
