use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;
use zhenxin_core::{
    can_balance_size, valid_capture_account, BalanceRequest, RoomBalance, RoomHeartbeat, RoomInfo,
    RoomPhase,
};
use zhenxin_lcu::RoomSnapshot;

use crate::community::RoomInput;

const EXIT_GRACE: Duration = Duration::from_secs(4);
const RETURN_GRACE: Duration = Duration::from_secs(60);
const SETTLE_WAIT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Lobby {
    snapshot: Option<RoomSnapshot>,
    phase: RoomPhase,
    observed: u64,
    epoch: u64,
    absent: u8,
    idle_since: Option<Instant>,
    confirmed: bool,
    connected: bool,
    played: bool,
    returned_round: bool,
    return_snapshot_seen: bool,
    return_from: Option<String>,
    settled_at: Option<Instant>,
    lineup: Option<Lineup>,
    attempted: HashSet<Vec<String>>,
    attempted_room: String,
    retry_after: Option<Instant>,
    // Explicit Close suppresses automatic republishing until we leave this room
    // or the user turns automatic publishing back on.
    closed: bool,
    auto_publish: bool,
    auto_balance: bool,
    run_id: String,
    roster_revision: i64,
    season_id: Option<i64>,
}

struct Lineup {
    ids: Vec<String>,
    count: u8,
    full_since: Instant,
}

impl Lobby {
    pub fn observe(&mut self, input: &RoomInput, my_id: &str, now: Instant) {
        if !input.auto_publish || !self.auto_publish {
            self.closed = false;
        }
        self.auto_publish = input.auto_publish;
        self.auto_balance = input.auto_balance;
        // 普通赛后更新不替换已经发过的方案；实际换季允许同一阵容重新试算。
        if !input.run_id.is_empty() && self.season_id != input.season_id {
            self.attempted.clear();
            self.retry_after = None;
        }
        self.run_id.clone_from(&input.run_id);
        self.roster_revision = input.roster_revision;
        if !input.run_id.is_empty() {
            self.season_id = input.season_id;
        }
        self.connected = !input.phase.is_empty();
        if !self.connected {
            self.confirmed = false;
            self.idle_since = None;
            return;
        }
        let fresh = input.observed > self.observed;
        self.observed = self.observed.max(input.observed);
        if !matches!(input.phase.as_str(), "None" | "TerminatedInError")
            && !(input.phase == "Lobby" && self.played && input.snapshot.is_none())
        {
            self.idle_since = None;
        }
        match input.phase.as_str() {
            "Lobby" => {
                if fresh {
                    self.observe_lobby(input.snapshot.as_ref(), my_id, now);
                } else if input.snapshot.is_none() {
                    self.confirmed = false;
                }
            }
            "ChampSelect" | "Matchmaking" | "ReadyCheck" | "CheckedIntoTournament" => {
                self.leave_lobby(if self.played {
                    RoomPhase::Returning
                } else {
                    RoomPhase::Selecting
                });
            }
            "GameStart" | "InProgress" | "Reconnect" | "WatchInProgress" => {
                self.enter_game(RoomPhase::InGame);
            }
            "WaitingForStats" | "PreEndOfGame" | "EndOfGame" => {
                self.enter_game(RoomPhase::Returning);
            }
            "None" | "TerminatedInError" => {
                self.confirmed = false;
                self.lineup = None;
                self.idle_since.get_or_insert(now);
                if self.played {
                    self.phase = RoomPhase::Returning;
                }
            }
            _ => self.confirmed = false,
        }
        if (self.played || self.returned_round) && input.settled && self.phase != RoomPhase::InGame
        {
            self.settled_at.get_or_insert(now);
        }
    }

    fn observe_lobby(&mut self, snapshot: Option<&RoomSnapshot>, my_id: &str, now: Instant) {
        let Some(snapshot) = snapshot else {
            self.confirmed = false;
            self.lineup = None;
            self.absent = self.absent.saturating_add(1);
            if self.played {
                self.idle_since.get_or_insert(now);
            } else if self.absent >= 2 {
                self.clear();
            }
            return;
        };
        self.absent = 0;
        if !valid_capture_account(&snapshot.lobby_id)
            || !valid_capture_account(&snapshot.host_puuid)
            || !contains_local(snapshot, my_id)
        {
            // An unidentified custom lobby is not evidence that the old one has left.
            self.confirmed = false;
            self.lineup = None;
            return;
        }
        let changed = self.snapshot.as_ref().is_some_and(|old| {
            old.lobby_id != snapshot.lobby_id || old.host_puuid != snapshot.host_puuid
        });
        // A completed game permits one lobby-ID change. Host changes and ordinary
        // Lobby -> Lobby switches always start an independent room.
        if changed
            && (!self.played
                || self.return_snapshot_seen
                || self
                    .snapshot
                    .as_ref()
                    .is_some_and(|old| old.host_puuid != snapshot.host_puuid))
        {
            self.clear();
        }
        self.return_snapshot_seen |= self.played;
        self.phase = RoomPhase::Lobby;
        self.confirmed = true;
        self.snapshot = Some(snapshot.clone());
        let Some(ids) = balance_lineup(snapshot) else {
            self.lineup = None;
            return;
        };
        match &mut self.lineup {
            Some(lineup) if lineup.ids == ids => lineup.count = lineup.count.saturating_add(1),
            _ => {
                self.lineup = Some(Lineup {
                    ids,
                    count: 1,
                    full_since: now,
                })
            }
        }
    }

    fn leave_lobby(&mut self, phase: RoomPhase) {
        self.phase = phase;
        self.confirmed = false;
        self.absent = 0;
        self.lineup = None;
    }

    fn enter_game(&mut self, phase: RoomPhase) {
        if !self.played || self.phase == RoomPhase::Lobby {
            self.epoch += 1;
            self.played = true;
            self.return_snapshot_seen = false;
            self.return_from = self.snapshot.as_ref().map(|room| room.lobby_id.clone());
            self.settled_at = None;
            self.attempted.clear();
        }
        self.leave_lobby(phase);
    }

    fn clear(&mut self) {
        self.epoch += 1;
        self.snapshot = None;
        self.phase = RoomPhase::Lobby;
        self.confirmed = false;
        self.played = false;
        self.returned_round = false;
        self.return_snapshot_seen = false;
        self.return_from = None;
        self.settled_at = None;
        self.lineup = None;
        self.attempted.clear();
        self.closed = false;
        self.idle_since = None;
    }

    pub fn expire_idle(&mut self, now: Instant) {
        let grace = if self.played {
            RETURN_GRACE
        } else {
            EXIT_GRACE
        };
        if self.idle_since.is_some_and(|since| now >= since + grace) {
            self.clear();
        }
    }

    pub fn matched(&self, room: &RoomInfo, my_id: &str) -> bool {
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        snapshot.lobby_id == room.snapshot.lobby_id
            && snapshot.host_puuid == room.host.puuid
            && (room.host.puuid == my_id
                || room
                    .snapshot
                    .members
                    .iter()
                    .chain(&room.snapshot.spectators)
                    .any(|member| member.puuid == my_id))
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn wants_host(&self, my_id: &str) -> bool {
        self.auto_publish
            && !self.closed
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.host_puuid == my_id)
    }

    pub fn keeps(&self, room: &RoomInfo, my_id: &str) -> bool {
        self.wants_host(my_id)
            && room.host.puuid == my_id
            && ((self.played && self.return_from.as_ref() == Some(&room.snapshot.lobby_id))
                || self
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.lobby_id == room.snapshot.lobby_id))
    }

    pub fn heartbeat(&self, owned: Option<&RoomInfo>, seq: u64) -> Option<RoomHeartbeat> {
        if !self.connected {
            return None;
        }
        if self.phase == RoomPhase::Lobby && self.confirmed {
            let snapshot = self.snapshot.as_ref()?;
            // The server advances the round only after observing a game phase. A
            // brief gameflow transition may fit between heartbeat ticks.
            if let Some(room) = owned.filter(|r| {
                self.played && !matches!(r.snapshot.phase, RoomPhase::InGame | RoomPhase::Returning)
            }) {
                return Some(RoomHeartbeat {
                    phase: RoomPhase::Returning,
                    seq,
                    ..room.snapshot.clone()
                });
            }
            return Some(RoomHeartbeat {
                lobby_id: snapshot.lobby_id.clone(),
                name: snapshot.name.clone(),
                members: snapshot.members.clone(),
                spectators: snapshot.spectators.clone(),
                blue: snapshot.blue.clone(),
                red: snapshot.red.clone(),
                phase: self.phase,
                seq,
            });
        }
        let room = owned?;
        let phase = if self.phase == RoomPhase::Lobby {
            room.snapshot.phase
        } else {
            self.phase
        };
        Some(RoomHeartbeat {
            phase,
            seq,
            ..room.snapshot.clone()
        })
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn heartbeat_applied(&mut self, epoch: u64, before: Option<&RoomInfo>, after: &RoomInfo) {
        if epoch == self.epoch
            && after.snapshot.phase == RoomPhase::Lobby
            && self.played
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.lobby_id == after.snapshot.lobby_id)
            && before.is_none_or(|old| old.id != after.id || after.round > old.round)
        {
            // Keep the settlement gate for this round, but stop allowing further
            // lobby-ID changes to reuse this server room.
            self.played = false;
            self.returned_round = true;
            self.return_from = None;
        }
    }

    pub fn can_share(&self, room: &RoomInfo, my_id: &str) -> bool {
        self.connected
            && self.confirmed
            && !self.played
            && self.phase == RoomPhase::Lobby
            && self.wants_host(my_id)
            && self.matched(room, my_id)
            && room.online
            && room.snapshot.phase == RoomPhase::Lobby
    }

    pub fn balance_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.auto_balance
            || !self.auto_publish
            || self.closed
            || !self.connected
            || !self.confirmed
            || !self.returned_round
            || self.settled_at.is_some()
        {
            return None;
        }
        self.lineup
            .as_ref()
            .map(|lineup| lineup.full_since + SETTLE_WAIT)
            .filter(|deadline| *deadline > now)
    }

    pub fn retry_balance(&mut self, req: &RoomBalance, now: Instant) {
        self.attempted.remove(&member_ids(&req.request.members));
        self.retry_after = Some(now + Duration::from_secs(3));
    }

    pub fn plan_removed(&mut self) {
        // 服务端已确认换人或保留位过期；原班人马重新坐满也需要新方案。
        self.attempted.clear();
    }

    pub fn accepts_plan_input(&self, request: &BalanceRequest) -> bool {
        valid_capture_account(&self.run_id)
            && request.run_id == self.run_id
            && request.roster_revision == self.roster_revision
    }

    pub fn balance(&mut self, room: &RoomInfo, my_id: &str, now: Instant) -> Option<RoomBalance> {
        if !self.auto_balance
            || !self.can_share(room, my_id)
            || !valid_capture_account(&self.run_id)
            || self.roster_revision < 0
        {
            return None;
        }
        if self.attempted_room != room.id {
            self.attempted_room.clone_from(&room.id);
            self.attempted.clear();
            self.retry_after = None;
        }
        if self.retry_after.is_some_and(|deadline| now < deadline) {
            return None;
        }
        let lineup = self.lineup.as_ref()?;
        if lineup.count < 2
            || (lineup.ids.len() < 10
                && (room.ever_full || self.returned_round || !room.held.is_empty()))
            || self.attempted.contains(&lineup.ids)
            || member_ids(&room.snapshot.members) != lineup.ids
        {
            return None;
        }
        if room.plan.as_ref().is_some_and(|plan| {
            if plan.round != room.round
                || plan.run_id != self.run_id
                || plan.roster_revision != self.roster_revision
            {
                return false;
            }
            let mut ids: Vec<_> = plan.accounts.values().cloned().collect();
            ids.sort_unstable();
            ids == lineup.ids
        }) {
            self.attempted.insert(lineup.ids.clone());
            return None;
        }
        let deadline = lineup.full_since + SETTLE_WAIT;
        let waiting =
            self.returned_round && self.settled_at.is_none_or(|settled| settled > deadline);
        if waiting && now < deadline {
            return None;
        }
        self.attempted.insert(lineup.ids.clone());
        Some(RoomBalance {
            round: room.round,
            revision: room.revision,
            waiting,
            index: None,
            request: BalanceRequest {
                members: self.snapshot.as_ref()?.members.clone(),
                run_id: self.run_id.clone(),
                roster_revision: self.roster_revision,
                ..Default::default()
            },
        })
    }
}

fn contains_local(snapshot: &RoomSnapshot, my_id: &str) -> bool {
    snapshot.host_puuid == my_id
        || snapshot
            .members
            .iter()
            .chain(&snapshot.spectators)
            .any(|m| m.puuid == my_id)
}

fn member_ids(members: &[zhenxin_core::LobbyMemberQuery]) -> Vec<String> {
    let mut ids: Vec<_> = members.iter().map(|m| m.puuid.clone()).collect();
    ids.sort_unstable();
    ids
}

fn balance_lineup(snapshot: &RoomSnapshot) -> Option<Vec<String>> {
    let ids = member_ids(&snapshot.members);
    (can_balance_size(ids.len())
        && ids.iter().all(|id| valid_capture_account(id))
        && ids.windows(2).all(|pair| pair[0] != pair[1]))
    .then_some(ids)
}
