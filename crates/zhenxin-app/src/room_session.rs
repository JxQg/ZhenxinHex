//! Background client for same-platform shared rooms.
mod lobby;
mod network;
#[cfg(test)]
mod tests;

use std::time::Duration;

use reqwest::Method;
use tokio::{
    sync::{mpsc, watch},
    time::{self, Instant, MissedTickBehavior},
};
use zhenxin_core::{
    valid_capture_account, RoomBalance, RoomDirectory, RoomHeartbeat, RoomIdentity, RoomInfo,
    RoomPhase,
};

use crate::{
    api::{ApiError, ServerClient},
    community::{RoomAction, RoomInput, RoomUpdate},
};
use lobby::Lobby;
use network::{room_path, status_message, Network, ROOMS};

const ACTIVE_INTERVAL: Duration = Duration::from_secs(2);
const DIRECTORY_INTERVAL: Duration = Duration::from_secs(5);
const CLEANUP_BUDGET: Duration = Duration::from_secs(4);

#[derive(Default)]
struct State {
    identity: RoomIdentity,
    directory: RoomDirectory,
    owned: Option<RoomInfo>,
    seq: u64,
    pending_return: Option<(u64, RoomInfo)>,
    refresh_directory: bool,
    lobby: Lobby,
}

enum Work {
    Directory,
    Detail(String),
    Heartbeat {
        before: Option<Box<RoomInfo>>,
        heartbeat: RoomHeartbeat,
        epoch: u64,
    },
    Balance(String, RoomBalance),
    Action(RoomAction),
}

enum Response {
    Directory(RoomDirectory),
    Room(Box<RoomInfo>),
    Closed,
}

impl Work {
    async fn send(&self, net: &mut Network, identity: &RoomIdentity) -> Result<Response, ApiError> {
        let room = match self {
            Self::Directory => {
                return net
                    .request::<_, ()>(identity, Method::GET, ROOMS, None)
                    .await
                    .map(Response::Directory)
            }
            Self::Detail(id) => {
                net.request::<_, ()>(identity, Method::GET, &room_path(id, ""), None)
                    .await?
            }
            Self::Heartbeat {
                before, heartbeat, ..
            } => match before {
                Some(room) => {
                    net.request(
                        identity,
                        Method::PUT,
                        &room_path(&room.id, "/heartbeat"),
                        Some(heartbeat),
                    )
                    .await?
                }
                None => {
                    net.request(identity, Method::POST, ROOMS, Some(heartbeat))
                        .await?
                }
            },
            Self::Balance(id, body) => {
                net.request(
                    identity,
                    Method::POST,
                    &room_path(id, "/balance"),
                    Some(body),
                )
                .await?
            }
            Self::Action(action) => match action {
                RoomAction::Join(id) => {
                    net.request::<_, ()>(identity, Method::POST, &room_path(id, "/queue"), None)
                        .await?
                }
                RoomAction::Leave(id) => {
                    net.request::<_, ()>(
                        identity,
                        Method::DELETE,
                        &room_path(id, "/queue/me"),
                        None,
                    )
                    .await?
                }
                RoomAction::Rest(id, body) => {
                    net.request(identity, Method::PUT, &room_path(id, "/rest"), Some(body))
                        .await?
                }
                RoomAction::Call(id) => {
                    net.request::<_, ()>(identity, Method::POST, &room_path(id, "/call"), None)
                        .await?
                }
                RoomAction::Reply(id, body) => {
                    net.request(identity, Method::PUT, &room_path(id, "/offer"), Some(body))
                        .await?
                }
                RoomAction::Publish(id, body) => {
                    net.request(
                        identity,
                        Method::PUT,
                        &room_path(id, "/plan"),
                        Some(body.as_ref()),
                    )
                    .await?
                }
                RoomAction::Close(id) => {
                    net.request::<(), ()>(identity, Method::DELETE, &room_path(id, ""), None)
                        .await?;
                    return Ok(Response::Closed);
                }
                RoomAction::Refresh | RoomAction::Expand(_) => {
                    unreachable!("local actions are resolved before sending")
                }
            },
        };
        Ok(Response::Room(Box::new(room)))
    }

    fn room_id(&self) -> Option<&str> {
        match self {
            Self::Detail(id) | Self::Balance(id, _) => Some(id),
            Self::Heartbeat { before, .. } => before.as_ref().map(|room| room.id.as_str()),
            Self::Action(action) => match action {
                RoomAction::Join(id)
                | RoomAction::Leave(id)
                | RoomAction::Rest(id, _)
                | RoomAction::Call(id)
                | RoomAction::Reply(id, _)
                | RoomAction::Publish(id, _)
                | RoomAction::Close(id) => Some(id),
                RoomAction::Refresh | RoomAction::Expand(_) => None,
            },
            Self::Directory => None,
        }
    }

    fn shares_plan(&self) -> bool {
        matches!(
            self,
            Self::Balance(..) | Self::Action(RoomAction::Publish(..))
        )
    }
}

impl State {
    fn my_id(&self) -> &str {
        &self.identity.member.puuid
    }

    fn has_identity(&self) -> bool {
        !self.my_id().is_empty()
    }

    fn same_identity(&self, identity: &RoomIdentity) -> bool {
        self.identity.platform_id == identity.platform_id && self.my_id() == identity.member.puuid
    }

    fn observe(&mut self, input: &RoomInput) {
        if let Some(identity) = normalize_identity(&input.identity) {
            if !self.same_identity(&identity) {
                return;
            }
            self.identity = identity;
        }
        self.lobby
            .observe(input, &self.identity.member.puuid, Instant::now());
    }

    fn active_work(&mut self) -> Option<Work> {
        self.lobby.expire_idle(Instant::now());
        let owned = self.owned.as_ref();
        if let Some(room) = owned.filter(|room| !self.lobby.keeps(room, self.my_id())) {
            return Some(Work::Action(RoomAction::Close(room.id.clone())));
        }
        if self.lobby.wants_host(self.my_id()) {
            let seq = self.seq.saturating_add(1);
            if let Some(heartbeat) = self.lobby.heartbeat(owned, seq) {
                self.seq = seq;
                if heartbeat.phase == RoomPhase::Lobby {
                    if let Some(room) = owned.filter(|room| {
                        matches!(
                            room.snapshot.phase,
                            RoomPhase::InGame | RoomPhase::Returning
                        )
                    }) {
                        self.pending_return = Some((self.lobby.epoch(), room.clone()));
                    }
                }
                return Some(Work::Heartbeat {
                    before: owned.cloned().map(Box::new),
                    heartbeat,
                    epoch: self.lobby.epoch(),
                });
            }
        }
        let room = self
            .directory
            .rooms
            .iter()
            .find(|room| self.lobby.matched(room, self.my_id()))
            .or_else(|| {
                self.directory
                    .rooms
                    .iter()
                    .find(|room| queued(room, self.my_id()))
            })?;
        Some(Work::Detail(room.id.clone()))
    }

    fn other_queue_work(&self) -> Option<Work> {
        let active = self.owned.as_ref().or_else(|| {
            self.directory
                .rooms
                .iter()
                .find(|room| self.lobby.matched(room, self.my_id()))
        })?;
        self.directory
            .rooms
            .iter()
            .find(|room| room.id != active.id && queued(room, self.my_id()))
            .map(|room| Work::Detail(room.id.clone()))
    }

    fn balance_work(&mut self) -> Option<Work> {
        let room = self.owned.as_ref()?;
        let balance = self
            .lobby
            .balance(room, &self.identity.member.puuid, Instant::now())?;
        Some(Work::Balance(room.id.clone(), balance))
    }

    fn command(&mut self, action: RoomAction) -> Result<Option<Work>, &'static str> {
        let work =
            match action {
                RoomAction::Refresh => Work::Directory,
                RoomAction::Expand(_) => return Ok(None),
                RoomAction::Close(ref id) => {
                    let Some(room) = self.owned.as_ref().filter(|room| &room.id == id) else {
                        return Err("仅房主可以关闭当前共享房间");
                    };
                    if self.lobby.keeps(room, self.my_id()) {
                        self.lobby.close();
                    }
                    Work::Action(action)
                }
                RoomAction::Publish(ref id, ref body) => {
                    if self.owned.as_ref().is_none_or(|room| {
                        &room.id != id || !self.lobby.can_share(room, self.my_id())
                    }) || body.index.is_none()
                    {
                        return Err("当前房间无法手动发布分队方案");
                    }
                    if !self.lobby.accepts_plan_input(&body.request) {
                        return Err("分队试算所属评分批次已过期，请重新试算");
                    }
                    Work::Action(action)
                }
                _ => Work::Action(action),
            };
        Ok(Some(work))
    }

    fn apply(&mut self, work: &Work, response: Response) {
        let old_plan_room = self
            .owned
            .as_ref()
            .filter(|r| r.plan.is_some())
            .map(|r| r.id.clone());
        match response {
            Response::Directory(mut directory) => {
                directory.rooms.retain(|room| {
                    room.platform_id
                        .eq_ignore_ascii_case(&self.identity.platform_id)
                });
                self.owned = directory
                    .rooms
                    .iter()
                    .find(|room| room.host.puuid == self.my_id())
                    .cloned();
                if let Some(room) = &self.owned {
                    self.seq = self.seq.max(room.snapshot.seq);
                    if let Some((epoch, old)) = self.pending_return.as_ref() {
                        if room.id == old.id && room.round > old.round {
                            self.lobby.heartbeat_applied(*epoch, Some(old), room);
                            self.pending_return = None;
                        }
                    }
                }
                self.directory = directory;
            }
            Response::Room(room) => {
                let room = *room;
                if !room
                    .platform_id
                    .eq_ignore_ascii_case(&self.identity.platform_id)
                {
                    return;
                }
                if let Work::Heartbeat { before, epoch, .. } = work {
                    self.lobby
                        .heartbeat_applied(*epoch, before.as_deref(), &room);
                    if self
                        .pending_return
                        .as_ref()
                        .is_some_and(|(_, old)| old.id == room.id && room.round > old.round)
                    {
                        self.pending_return = None;
                    }
                    self.owned = Some(room.clone());
                } else if self.owned.as_ref().is_some_and(|owned| owned.id == room.id) {
                    self.owned = Some(room.clone());
                }
                if let Some(old) = self
                    .directory
                    .rooms
                    .iter_mut()
                    .find(|old| old.id == room.id)
                {
                    *old = room;
                } else {
                    self.directory.rooms.push(room);
                }
            }
            Response::Closed => {
                if let Some(id) = work.room_id() {
                    self.remove(id);
                }
            }
        }
        if self
            .owned
            .as_ref()
            .is_some_and(|r| old_plan_room.as_ref() == Some(&r.id) && r.plan.is_none())
        {
            self.lobby.plan_removed();
        }
    }

    fn remove(&mut self, id: &str) {
        if self
            .pending_return
            .as_ref()
            .is_some_and(|(_, room)| room.id == id)
        {
            self.pending_return = None;
        }
        self.directory.rooms.retain(|room| room.id != id);
        if self.owned.as_ref().is_some_and(|room| room.id == id) {
            self.owned = None;
        }
    }

    fn update(
        &self,
        output: &mpsc::UnboundedSender<RoomUpdate>,
        unsupported: bool,
        error: Option<String>,
        refresh_roster: bool,
    ) {
        let _ = output.send(RoomUpdate {
            directory: self.directory.clone(),
            unsupported,
            error,
            refresh_roster,
        });
    }

    async fn cleanup(&self, net: &mut Network) {
        if !self.has_identity() || net.unsupported {
            return;
        }
        let _ = time::timeout(CLEANUP_BUDGET, net.sign_out()).await;
    }
}

fn normalize_identity(identity: &RoomIdentity) -> Option<RoomIdentity> {
    let platform = identity.platform_id.trim();
    if !valid_capture_account(&identity.member.puuid)
        || platform.is_empty()
        || platform.len() > 32
        || !platform
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(RoomIdentity {
        platform_id: platform.to_ascii_uppercase(),
        member: identity.member.clone(),
    })
}

fn queued(room: &RoomInfo, my_id: &str) -> bool {
    room.queue.iter().any(|entry| entry.member.puuid == my_id)
}

/// Run independently of the application's LCU and scoring worker.
/// Closing any channel requests a bounded, best-effort close/leave before exit.
pub async fn run(
    client: ServerClient,
    mut input: watch::Receiver<RoomInput>,
    mut commands: mpsc::UnboundedReceiver<RoomAction>,
    output: mpsc::UnboundedSender<RoomUpdate>,
) {
    let mut net = Network::new(client);
    let mut state = State::default();
    let mut active = time::interval(ACTIVE_INTERVAL);
    let mut directory = time::interval(DIRECTORY_INTERVAL);
    let mut other_queue = time::interval(ACTIVE_INTERVAL);
    active.set_missed_tick_behavior(MissedTickBehavior::Skip);
    directory.set_missed_tick_behavior(MissedTickBehavior::Skip);
    other_queue.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut latest = input.borrow_and_update().clone();

    loop {
        if output.is_closed() || commands.is_closed() || input.has_changed().is_err() {
            break;
        }
        if matches!(input.has_changed(), Ok(true)) {
            latest = input.borrow_and_update().clone();
        }
        if let Some(identity) =
            normalize_identity(&latest.identity).filter(|id| !state.same_identity(id))
        {
            state.cleanup(&mut net).await;
            net.forget_identity();
            let old_time = state.directory.server_time_ms;
            state = State {
                identity,
                ..State::default()
            };
            state.directory.server_time_ms = old_time;
            state.update(&output, net.unsupported, None, false);
            active.reset_immediately();
            directory.reset_immediately();
            other_queue.reset_immediately();
        }
        state.observe(&latest);

        let work = if !net.unsupported && state.has_identity() {
            if std::mem::take(&mut state.refresh_directory) {
                Some(Work::Directory)
            } else {
                state.balance_work()
            }
        } else {
            None
        };
        let work = match work {
            Some(work) => work,
            None => {
                let settle_deadline = state.lobby.balance_deadline(Instant::now());
                let selected = tokio::select! {
                    changed = input.changed() => {
                        if changed.is_err() { break; }
                        latest = input.borrow_and_update().clone();
                        continue;
                    }
                    _ = output.closed() => break,
                    _ = active.tick(), if !net.unsupported && state.has_identity() => state.active_work(),
                    _ = other_queue.tick(), if !net.unsupported && state.has_identity() => state.other_queue_work(),
                    _ = directory.tick(), if !net.unsupported && state.has_identity() => Some(Work::Directory),
                    _ = wait_for_deadline(settle_deadline) => continue,
                    cmd = commands.recv() => {
                        let Some(cmd) = cmd else { break };
                        if net.unsupported || matches!(cmd, RoomAction::Expand(_)) { continue; }
                        if !state.has_identity() {
                            state.update(&output, false, Some("请先登录游戏客户端".into()), false);
                            continue;
                        }
                        match state.command(cmd) {
                            Ok(work) => work,
                            Err(message) => {
                                state.update(&output, false, Some(message.into()), false);
                                None
                            }
                        }
                    }
                };
                let Some(work) = selected else { continue };
                work
            }
        };

        // Serialize writes and retain their responses even if new LCU observations
        // arrive. Processing those observations here keeps fast phase transitions
        // from being hidden by an in-flight HTTP request.
        let mut stopping = false;
        let result = {
            let identity = state.identity.clone();
            let request = work.send(&mut net, &identity);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    result = &mut request => break result,
                    changed = input.changed(), if !stopping => {
                        if changed.is_err() {
                            stopping = true;
                        } else {
                            latest = input.borrow_and_update().clone();
                            state.observe(&latest);
                        }
                    }
                    _ = output.closed(), if !stopping => stopping = true,
                }
            }
        };
        if result.is_err()
            && state.pending_return.is_some()
            && matches!(work, Work::Heartbeat { .. })
        {
            state.refresh_directory = true;
        }
        if let (Work::Balance(_, req), Err(err)) = (&work, &result) {
            if err.is_conflict() || err.is_retryable_server_error() {
                state.lobby.retry_balance(req, Instant::now());
                state.refresh_directory = true;
            }
        }
        let (error, refresh_roster) = match result {
            Ok(response) => {
                state.apply(&work, response);
                (None, false)
            }
            Err(_) if net.unsupported => {
                state.directory = RoomDirectory::default();
                state.owned = None;
                (None, false)
            }
            Err(error) if error.status == Some(404) => {
                if let Some(id) = work.room_id() {
                    state.remove(id);
                }
                let user_action = matches!(work, Work::Action(ref action) if !matches!(action, RoomAction::Close(_)));
                (user_action.then(|| status_message(&error)), false)
            }
            Err(error) => (
                Some(status_message(&error)),
                work.shares_plan() && error.is_conflict(),
            ),
        };
        if normalize_identity(&latest.identity).is_none_or(|id| state.same_identity(&id)) {
            state.update(&output, net.unsupported, error, refresh_roster);
        }
    }
    state.cleanup(&mut net).await;
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
