//! 房间大厅和分队板的只读投影。只根据账号核对实际席位，不在本机生成分队。
use crate::state::{RoomMode, RoomViewState, RosterState};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use zhenxin_core::{
    can_balance_size, RoomBalance, RoomDirectory, RoomIdentity, RoomInfo, RoomOfferReply, RoomRest,
    SharedPlan, TeamPlan,
};
use zhenxin_lcu::RoomSnapshot;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoomInput {
    pub identity: RoomIdentity,
    pub phase: String,
    pub observed: u64,
    pub snapshot: Option<RoomSnapshot>,
    pub auto_publish: bool,
    pub auto_balance: bool,
    pub settled: bool,
    pub run_id: String,
    pub roster_revision: i64,
    pub season_id: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum RoomAction {
    Join(String),
    Leave(String),
    Rest(String, RoomRest),
    Call(String),
    Reply(String, RoomOfferReply),
    Publish(String, Box<RoomBalance>),
    Close(String),
    Refresh,
    Expand(String),
}

#[derive(Debug, Clone, Default)]
pub struct RoomUpdate {
    pub directory: RoomDirectory,
    pub unsupported: bool,
    pub error: Option<String>,
    pub refresh_roster: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamBoard {
    pub key: String,
    pub round: u64,
    pub waiting: bool,
    pub plan: TeamPlan,
    pub positions: HashMap<String, String>,
    pub accounts: HashMap<String, String>,
    pub my_key: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfferBoard {
    pub room_id: String,
    pub room_name: String,
    pub offer_id: String,
    pub seconds_left: u64,
}

#[derive(Default)]
pub struct Community {
    pub directory: RoomDirectory,
    pub unsupported: bool,
    pub error: Option<String>,
    pub me: String,
    pub current_id: Option<String>,
    pub is_host: bool,
    pub expanded: Option<String>,
    pub board: Option<TeamBoard>,
    pub can_publish: bool,
    pub snapshot: Option<RoomSnapshot>,
    pub local: Option<SharedPlan>,
    received: Option<Instant>,
    stable: u32,
    ever_full: bool,
    full_since: Option<Instant>,
    waiting: bool,
    played: bool,
    round: u64,
    last_lobby: Option<(String, u64)>,
    previous_room: Option<(String, u64)>,
    attempted: Option<Vec<String>>,
}

fn participants(snapshot: &RoomSnapshot) -> Vec<String> {
    let mut ids: Vec<_> = snapshot.members.iter().map(|m| m.puuid.clone()).collect();
    ids.sort_unstable();
    ids
}

fn position(snapshot: &RoomSnapshot, id: &str) -> &'static str {
    if snapshot.blue.iter().any(|p| p == id) {
        "blue"
    } else if snapshot.red.iter().any(|p| p == id) {
        "red"
    } else if snapshot.spectators.iter().any(|p| p.puuid == id) {
        "spectator"
    } else if snapshot.members.iter().any(|p| p.puuid == id) {
        "unknown"
    } else {
        "away"
    }
}

impl Community {
    pub fn plan_is_current(roster: &RosterState, plan: &SharedPlan) -> bool {
        roster.matches_publication(&plan.run_id, &plan.rule_version, plan.roster_revision)
    }

    pub fn server_now_ms(&self) -> i64 {
        self.directory
            .server_time_ms
            .saturating_add(self.received.map_or(0, |t| t.elapsed().as_millis() as i64))
    }

    pub fn update(&mut self, update: RoomUpdate) {
        self.unsupported = update.unsupported;
        self.error = update.error;
        if update.directory.server_time_ms > 0 || self.unsupported {
            if self.directory.server_time_ms != update.directory.server_time_ms {
                self.received = Some(Instant::now());
            }
            self.directory = update.directory;
        }
    }

    pub fn phase(&mut self, phase: &str) {
        if matches!(phase, "GameStart" | "InProgress" | "Reconnect") && !self.played {
            // 进入选人时大厅快照已被清空，仍需要拒绝上一局迟到的目录。
            self.previous_room = self.last_lobby.take();
            self.played = true;
            self.waiting = true;
            self.round = self.round.max(1) + 1;
            self.clear_lobby();
        }
    }

    pub fn settled(&mut self) {
        self.waiting = false;
    }

    pub fn clear_lobby(&mut self) {
        self.forget_plan();
        self.board = None;
        self.snapshot = None;
        self.stable = 0;
        self.ever_full = false;
        self.full_since = None;
        self.can_publish = false;
    }

    pub fn forget_plan(&mut self) {
        self.local = None;
        self.attempted = None;
    }

    /// 返回 true 表示新的实际房间，不能沿用原房本地约束。
    pub fn observe(&mut self, snapshot: RoomSnapshot, now: Instant) -> bool {
        let changed = self.snapshot.as_ref().is_some_and(|old| {
            !old.lobby_id.is_empty()
                && !snapshot.lobby_id.is_empty()
                && (old.lobby_id != snapshot.lobby_id
                    || (!old.host_puuid.is_empty()
                        && !snapshot.host_puuid.is_empty()
                        && old.host_puuid != snapshot.host_puuid))
        });
        if changed {
            self.clear_lobby();
            self.round = 1;
            self.waiting = false;
            self.last_lobby = None;
        }
        self.played = false;
        let ids = participants(&snapshot);
        self.ever_full |= ids.len() == 10;
        if self.local.as_ref().is_some_and(|plan| {
            ids.iter()
                .any(|id| !plan.accounts.values().any(|p| p == id))
        }) {
            self.forget_plan();
        }
        if can_balance_size(ids.len()) && (ids.len() == 10 || (!self.ever_full && self.round < 2)) {
            if self
                .snapshot
                .as_ref()
                .is_some_and(|s| participants(s) == ids)
            {
                self.stable = self.stable.saturating_add(1);
            } else {
                self.stable = 1;
                self.full_since = Some(now);
            }
            if self.attempted.as_ref().is_some_and(|prev| *prev != ids) {
                self.attempted = None;
            }
        } else {
            self.stable = 0;
            self.full_since = None;
        }
        self.snapshot = Some(snapshot);
        changed
    }

    pub fn current(&self) -> Option<&RoomInfo> {
        let id = self.current_id.as_ref()?;
        self.directory.rooms.iter().find(|room| room.id == *id)
    }

    pub fn sync_board(&mut self, state: &RoomViewState, roster: &RosterState) {
        if self
            .local
            .as_ref()
            .is_some_and(|plan| !Self::plan_is_current(roster, plan))
        {
            self.forget_plan();
        }
        let Some(snapshot) = self.snapshot.as_ref() else {
            self.board = None;
            self.can_publish = false;
            if !self.played {
                self.current_id = None;
                self.is_host = false;
            }
            return;
        };
        let room = self.directory.rooms.iter().find(|r| {
            !snapshot.lobby_id.is_empty()
                && r.snapshot.lobby_id == snapshot.lobby_id
                && (snapshot.host_puuid.is_empty() || r.host.puuid == snapshot.host_puuid)
                && (r.host.puuid == self.me
                    || r.snapshot
                        .members
                        .iter()
                        .chain(&r.snapshot.spectators)
                        .any(|m| m.puuid == self.me))
                && !self
                    .previous_room
                    .as_ref()
                    .is_some_and(|(id, round)| *id == r.id && r.round <= *round)
        });
        self.current_id = room.map(|r| r.id.clone());
        if let Some(r) = room.filter(|r| r.snapshot.phase == zhenxin_core::RoomPhase::Lobby) {
            self.last_lobby = Some((r.id.clone(), r.round));
        }
        self.is_host =
            room.is_some_and(|r| r.host.puuid == self.me && snapshot.host_puuid == self.me);
        self.can_publish = self.is_host
            && room.is_some_and(|r| r.online)
            && state.mode == RoomMode::Live
            && can_balance_size(state.live_puuids.len())
            && room.is_some_and(|r| {
                r.snapshot.phase == zhenxin_core::RoomPhase::Lobby
                    && r.snapshot.members.len() == state.live_puuids.len()
                    && r.snapshot
                        .members
                        .iter()
                        .all(|m| state.live_puuids.contains(&m.puuid))
            })
            && state.draft_matches(roster);
        let chosen = match room {
            Some(r) => r.plan.as_ref().filter(|p| {
                p.round == r.round
                    && r.snapshot.phase == zhenxin_core::RoomPhase::Lobby
                    && Self::plan_is_current(roster, p)
            }),
            None => self.local.as_ref(),
        };
        let Some(chosen) = chosen else {
            self.board = None;
            return;
        };
        let ids = participants(snapshot);
        // 保留转观战的老成员；有新人入座时不再展示旧方案。
        if ids
            .iter()
            .any(|p| !chosen.accounts.values().any(|a| a == p))
        {
            self.board = None;
            return;
        }
        let mut board = TeamBoard {
            key: format!(
                "{}:{}:{}",
                self.current_id.as_deref().unwrap_or(&snapshot.lobby_id),
                chosen.round,
                chosen.revision
            ),
            round: chosen.round,
            waiting: chosen.waiting,
            plan: chosen.plan.clone(),
            accounts: chosen.accounts.clone(),
            ..Default::default()
        };
        for (key, account) in &chosen.accounts {
            board
                .positions
                .insert(key.clone(), position(snapshot, account).into());
            if account == &self.me {
                board.my_key = key.clone();
            }
        }
        self.board = Some(board);
    }

    pub fn remember_plan(&mut self, state: &RoomViewState, roster: &RosterState) {
        if state.mode != RoomMode::Live || !state.draft_matches(roster) {
            return;
        }
        let Some(plan) = state.plans.get(state.current_plan_idx) else {
            return;
        };
        self.local = Some(SharedPlan {
            round: self.round.max(1),
            revision: state.balance_req_id,
            run_id: roster.run_id.clone(),
            rule_version: roster.rule_version.clone(),
            roster_revision: roster.roster_revision,
            waiting: self.waiting,
            accounts: state
                .live_members
                .iter()
                .map(|m| (RoomViewState::member_key(m), m.puuid.clone()))
                .collect(),
            plan: plan.clone(),
        });
        self.attempted = Some(state.live_puuids.clone());
    }

    /// 无发布房主的私人房间、旧服务器也沿用原有服务端求解接口。
    pub fn should_compute(
        &mut self,
        state: &RoomViewState,
        roster: &RosterState,
        now: Instant,
    ) -> bool {
        if self.stable < 2
            || self.current_id.is_some()
            || state.mode != RoomMode::Live
            || !state.plans.is_empty()
            || state.balancing
            || !can_balance_size(state.live_puuids.len())
            || (state.live_puuids.len() < 10 && state.held_keys().next().is_some())
            || state.live_publication.is_none()
            || state.live_publication != roster.publication()
            || state.live_error.is_some()
            || self.attempted.as_ref() == Some(&state.live_puuids)
            || (self.waiting
                && self
                    .full_since
                    .is_none_or(|t| now.duration_since(t) < Duration::from_secs(15)))
        {
            return false;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.lobby_id.is_empty() && !s.host_puuid.is_empty())
            && !self.unsupported
            && (self.received.is_none() || self.error.is_some())
        {
            return false;
        }
        self.attempted = Some(state.live_puuids.clone());
        true
    }

    pub fn offer(&self) -> Option<OfferBoard> {
        let now = self.server_now_ms();
        self.directory
            .rooms
            .iter()
            .filter(|r| r.online && r.snapshot.phase == zhenxin_core::RoomPhase::Lobby)
            .find_map(|r| {
                let entry = r
                    .queue
                    .iter()
                    .find(|e| e.member.puuid == self.me && !e.accepted && e.expires_at > now)?;
                Some(OfferBoard {
                    room_id: r.id.clone(),
                    room_name: if r.snapshot.name.is_empty() {
                        format!("{} 的房间", r.host.game_name)
                    } else {
                        r.snapshot.name.clone()
                    },
                    offer_id: entry.offer_id.clone()?,
                    seconds_left: ((entry.expires_at - now) as u64).div_ceil(1000),
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::{BalanceRequest, LobbyMemberQuery, ResolvedLobbyMember, RoomHeartbeat};

    fn snapshot() -> RoomSnapshot {
        RoomSnapshot {
            lobby_id: "lobby".into(),
            host_puuid: "p0".into(),
            members: (0..10)
                .map(|n| LobbyMemberQuery {
                    puuid: format!("p{n}"),
                    ..Default::default()
                })
                .collect(),
            blue: vec!["p0".into()],
            ..Default::default()
        }
    }

    fn setup() -> (RoomViewState, RosterState) {
        let roster = RosterState {
            run_id: "run".into(),
            rule_version: "v2".into(),
            ..Default::default()
        };
        let live = snapshot().members;
        let room = RoomViewState {
            in_custom_lobby: true,
            live_puuids: live.iter().map(|p| p.puuid.clone()).collect(),
            live_members: live
                .iter()
                .map(|p| ResolvedLobbyMember {
                    puuid: p.puuid.clone(),
                    ..Default::default()
                })
                .collect(),
            live_publication: roster.publication(),
            ..Default::default()
        };
        (room, roster)
    }

    #[test]
    fn live_constraints_survive_spectating_and_manual_edits_but_not_a_substitution() {
        let now = Instant::now();
        let (mut room, roster) = setup();
        room.constraints.locked_blue.push("p0".into());
        room.nudge("p0".into(), 25);
        room.draft_request = Some(room.balance_request(&roster).unwrap());
        room.plans.push(TeamPlan::default());
        let mut live = snapshot();
        let player = live.members.remove(0);
        live.blue.clear();
        live.spectators.push(player);
        assert!(!room.observe_seats(&live, now));
        room.live_puuids.remove(0);
        room.refresh_seats();
        assert!(!room.observe_seats(&live, now + Duration::from_secs(65)));
        assert_eq!(room.plans.len(), 1);
        assert_eq!(room.held_keys().collect::<Vec<_>>(), ["p0"]);
        assert!(room.registration_request("CN").is_err());
        room.switch_mode(RoomMode::Manual);
        assert!(room.constraints.locked_blue.is_empty());
        room.constraints.locked_red.push("manual".into());
        room.switch_mode(RoomMode::Live);
        assert_eq!(room.constraints.locked_blue, ["p0"]);
        assert!(room.constraints.locked_red.is_empty());
        assert_eq!(room.score_adjustment("p0"), 25);
        live.members.push(LobbyMemberQuery {
            puuid: "replacement".into(),
            ..Default::default()
        });
        assert!(room.observe_seats(&live, now + Duration::from_secs(70)));
        assert!(room.held_keys().next().is_none());
    }

    #[test]
    fn shared_plan_wins_over_private_draft_and_tracks_local_spectator() {
        let (mut room, roster) = setup();
        let mut c = Community {
            me: "p0".into(),
            ..Default::default()
        };
        let mut live = snapshot();
        room.draft_request = Some(BalanceRequest {
            members: live.members.clone(),
            run_id: "run".into(),
            ..Default::default()
        });
        room.plans.push(TeamPlan::default());
        c.remember_plan(&room, &roster);
        let mut shared = c.local.clone().unwrap();
        shared.plan.blue.total_score = 1234;
        shared.accounts.remove("p0");
        shared.accounts.insert("person".into(), "p0".into());
        c.directory.rooms.push(RoomInfo {
            id: "one".into(),
            host: live.members[0].clone(),
            round: 1,
            online: true,
            snapshot: RoomHeartbeat {
                lobby_id: "lobby".into(),
                members: live.members.clone(),
                ..Default::default()
            },
            plan: Some(shared),
            ..Default::default()
        });
        c.observe(live.clone(), Instant::now());
        c.sync_board(&room, &roster);
        assert!(c.can_publish);
        assert_eq!(c.board.as_ref().unwrap().plan.blue.total_score, 1234);
        live.spectators.push(live.members.remove(0));
        live.blue.clear();
        c.observe(live, Instant::now());
        c.sync_board(&room, &roster);
        let board = c.board.as_ref().unwrap();
        assert_eq!(board.my_key, "person");
        assert_eq!(board.positions["person"], "spectator");
        assert_eq!(board.accounts["person"], "p0");
        c.directory.rooms[0].plan = None;
        c.sync_board(&room, &roster);
        assert!(c.board.is_none());
    }

    #[test]
    fn rollover_rejects_late_shared_and_private_plans() {
        let (mut room, mut roster) = setup();
        roster.season_id = Some(1);
        room.live_publication = roster.publication();
        room.draft_request = Some(room.balance_request(&roster).unwrap());
        room.plans.push(TeamPlan::default());
        let mut c = Community {
            me: "p0".into(),
            ..Default::default()
        };
        let live = snapshot();
        c.observe(live.clone(), Instant::now());
        c.remember_plan(&room, &roster);
        let old = c.local.clone().unwrap();
        c.directory.rooms.push(RoomInfo {
            id: "shared".into(),
            host: live.members[0].clone(),
            round: old.round,
            online: true,
            plan: Some(old.clone()),
            snapshot: RoomHeartbeat {
                lobby_id: live.lobby_id,
                members: live.members,
                ..Default::default()
            },
            ..Default::default()
        });
        c.sync_board(&room, &roster);
        assert!(c.board.is_some());

        roster.season_id = Some(2);
        roster.run_id = "s2".into();
        c.sync_board(&room, &roster);
        assert!(c.board.is_none() && c.local.is_none() && !c.can_publish);
        c.directory.rooms[0].plan = Some(old);
        c.sync_board(&room, &roster);
        assert!(c.board.is_none());
    }

    #[test]
    fn standalone_waits_for_two_observations_and_only_fifteen_seconds_after_a_game() {
        let (room, roster) = setup();
        let mut c = Community {
            unsupported: true,
            ..Default::default()
        };
        let now = Instant::now();
        c.observe(snapshot(), now);
        assert!(!c.should_compute(&room, &roster, now));
        c.observe(snapshot(), now);
        assert!(c.should_compute(&room, &roster, now));
        assert!(!c.should_compute(&room, &roster, now));
        c.phase("InProgress");
        c.observe(snapshot(), now);
        c.observe(snapshot(), now);
        assert!(!c.should_compute(&room, &roster, now + Duration::from_secs(14)));
        assert!(c.should_compute(&room, &roster, now + Duration::from_secs(15)));
        c.settled();
        assert!(!c.should_compute(&room, &roster, now + Duration::from_secs(16)));
    }

    #[test]
    fn returning_after_selection_never_reuses_the_previous_shared_plan() {
        let (room, roster) = setup();
        let mut c = Community {
            me: "p0".into(),
            ..Default::default()
        };
        let live = snapshot();
        c.directory.rooms.push(RoomInfo {
            id: "room".into(),
            round: 1,
            host: live.members[0].clone(),
            snapshot: RoomHeartbeat {
                lobby_id: live.lobby_id.clone(),
                members: live.members.clone(),
                ..Default::default()
            },
            plan: Some(SharedPlan {
                round: 1,
                run_id: roster.run_id.clone(),
                rule_version: roster.rule_version.clone(),
                roster_revision: roster.roster_revision,
                accounts: live
                    .members
                    .iter()
                    .map(|m| (m.puuid.clone(), m.puuid.clone()))
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        });
        c.observe(live.clone(), Instant::now());
        c.sync_board(&room, &roster);
        assert!(c.board.is_some());
        c.clear_lobby();
        c.phase("ChampSelect");
        c.sync_board(&room, &roster);
        c.phase("InProgress");
        c.phase("Lobby");
        c.observe(live, Instant::now());
        c.sync_board(&room, &roster);
        assert!(c.board.is_none());
        c.directory.rooms[0].round = 2;
        c.directory.rooms[0].plan.as_mut().unwrap().round = 2;
        c.sync_board(&room, &roster);
        assert_eq!(c.board.as_ref().unwrap().round, 2);
    }

    #[test]
    fn standalone_keeps_the_last_ten_while_two_players_swap_via_spectators() {
        let (mut room, roster) = setup();
        let mut c = Community {
            unsupported: true,
            ..Default::default()
        };
        let now = Instant::now();
        let mut live = snapshot();
        c.observe(live.clone(), now);
        room.draft_request = Some(room.balance_request(&roster).unwrap());
        room.plans.push(TeamPlan::default());
        c.remember_plan(&room, &roster);
        live.spectators = live.members.split_off(8);
        room.live_puuids.truncate(8);
        for _ in 0..2 {
            c.observe(live.clone(), now);
            room.observe_seats(&live, now);
        }
        c.sync_board(&room, &roster);
        assert_eq!(c.board.as_ref().unwrap().positions["p9"], "spectator");
        assert!(!c.should_compute(&room, &roster, now));
        live.members.push(LobbyMemberQuery {
            puuid: "new".into(),
            ..Default::default()
        });
        c.observe(live, now);
        c.sync_board(&room, &roster);
        assert!(c.board.is_none());
    }
}
