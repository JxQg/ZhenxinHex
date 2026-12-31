//! Ephemeral, per-router custom lobbies. No credentials or room data enter SQLite.
mod state;
#[cfg(test)]
mod tests;

use crate::{
    db::{self, Database},
    error::{ApiError, Result},
    lobby,
};
use axum::{
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::{get, post, put},
    Extension, Json, Router,
};
use state::Room;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::Semaphore;
use uuid::Uuid;
use zhenxin_core::*;

const SESSION_MS: i64 = 120_000;
const MAX_SESSIONS: usize = 512;
const MAX_ROOMS: usize = 32;
const MAX_QUEUE: usize = 64;

#[derive(Clone)]
struct Rooms {
    db: Database,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    store: Arc<Mutex<Store>>,
    balances: Arc<Semaphore>,
}

#[derive(Default)]
struct Store {
    sessions: HashMap<Uuid, Session>,
    rooms: HashMap<String, Room>,
}

struct Session {
    identity: RoomIdentity,
    expires: i64,
    closed: VecDeque<ClosedRoom>,
    // A bounded retry window for bodyless mutations without a natural sequence number.
    recent: VecDeque<(String, String, Action)>,
}

struct ClosedRoom {
    id: String,
    lobby_id: String,
    seq: u64,
}

impl ClosedRoom {
    fn from(room: &Room) -> Self {
        Self {
            id: room.info.id.clone(),
            lobby_id: room.info.snapshot.lobby_id.clone(),
            seq: room.info.snapshot.seq,
        }
    }
}

#[derive(Clone)]
struct Actor {
    id: Uuid,
    key: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Queue,
    Leave,
    Call,
}

pub(super) fn routes(db: Database) -> Router<Database> {
    let epoch_ms = db::now();
    let started = Instant::now();
    routes_with_clock(db, move || epoch_ms + started.elapsed().as_millis() as i64)
}

fn routes_with_clock(
    db: Database,
    clock: impl Fn() -> i64 + Send + Sync + 'static,
) -> Router<Database> {
    let rooms = Rooms {
        db,
        clock: Arc::new(clock),
        store: Default::default(),
        balances: Arc::new(Semaphore::new(4)),
    };
    Router::new()
        .route("/rooms", get(directory).post(publish))
        .route("/rooms/{id}", get(detail).delete(close))
        .route("/rooms/{id}/heartbeat", put(heartbeat))
        .route("/rooms/{id}/balance", post(auto_balance))
        .route("/rooms/{id}/plan", put(select_plan))
        .route("/rooms/{id}/queue", post(queue))
        .route("/rooms/{id}/queue/me", axum::routing::delete(leave))
        .route("/rooms/{id}/call", post(call))
        .route("/rooms/{id}/rest", put(rest))
        .route("/rooms/{id}/offer", put(offer))
        .route("/rooms/sessions/me", axum::routing::delete(sign_out))
        .route_layer(middleware::from_fn_with_state(rooms.clone(), authenticate))
        .route("/rooms/sessions", post(issue))
        .layer(DefaultBodyLimit::max(32 * 1024))
        .with_state(rooms)
}

impl Rooms {
    // All transitions, including expiration and cross-room queue checks, share one lock.
    // Never hold it across a database read or an await.
    fn access<T>(&self, op: impl FnOnce(&mut Store, i64) -> Result<T>) -> Result<T> {
        let mut store = self.store.lock().map_err(|_| ApiError::Internal)?;
        let now = (self.clock)();
        store.expire(now);
        op(&mut store, now)
    }

    fn mutate(
        &self,
        actor: &Actor,
        id: &str,
        op: impl FnOnce(&mut Room, &RoomIdentity, i64) -> Result<()>,
    ) -> Result<Json<RoomInfo>> {
        self.access(|store, now| {
            let identity = store.identity(actor)?;
            let room = store.room_mut(id, &identity)?;
            op(room, &identity, now)?;
            Ok(Json(room.info.clone()))
        })
    }
}

impl Store {
    fn expire(&mut self, now: i64) {
        self.sessions.retain(|_, s| s.expires > now);
        let Store { rooms, sessions } = self;
        let active_accounts: HashSet<_> = sessions
            .values()
            .map(|s| {
                (
                    s.identity.platform_id.as_str(),
                    s.identity.member.puuid.as_str(),
                )
            })
            .collect();
        let mut closed = Vec::new();
        rooms.retain(|_, room| {
            let keep = room.tick(now, sessions.contains_key(&room.owner), &active_accounts);
            if !keep {
                closed.push((room.owner, ClosedRoom::from(room)));
            }
            keep
        });
        for (owner, room) in closed {
            if let Some(session) = sessions.get_mut(&owner) {
                session.remember_closed(room);
            }
        }
    }

    fn identity(&self, actor: &Actor) -> Result<RoomIdentity> {
        self.sessions
            .get(&actor.id)
            .map(|s| s.identity.clone())
            .ok_or(ApiError::RoomSession)
    }

    fn room_mut(&mut self, id: &str, identity: &RoomIdentity) -> Result<&mut Room> {
        self.rooms
            .get_mut(id)
            .filter(|r| r.info.platform_id == identity.platform_id)
            .ok_or(ApiError::Missing)
    }

    fn check_lobby_id(&self, platform: &str, lobby_id: &str, owner: Uuid) -> Result<()> {
        if self.rooms.values().any(|r| {
            r.owner != owner
                && r.info.platform_id == platform
                && r.info.snapshot.lobby_id == lobby_id
        }) {
            return Err(ApiError::Conflict);
        }
        Ok(())
    }
}

impl Session {
    fn remember_closed(&mut self, room: ClosedRoom) {
        if self.closed.len() == 64 {
            self.closed.pop_front();
        }
        self.closed.push_back(room);
    }
}

async fn authenticate(
    State(rooms): State<Rooms>,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    let headers = req.headers_mut();
    let mut token = headers
        .remove(ROOM_SESSION_HEADER)
        .ok_or(ApiError::RoomSession)?;
    token.set_sensitive(true);
    let id = token
        .to_str()
        .ok()
        .filter(|s| s.len() == 36)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(ApiError::RoomSession)?;
    let key = headers
        .get("idempotency-key")
        .map(|h| {
            h.to_str()
                .ok()
                .filter(|s| {
                    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())
                })
                .map(str::to_owned)
                .ok_or_else(|| ApiError::Bad("无效的幂等键".into()))
        })
        .transpose()?;
    {
        let mut store = rooms.store.lock().map_err(|_| ApiError::Internal)?;
        let now = (rooms.clock)();
        let session = store
            .sessions
            .get_mut(&id)
            .filter(|s| s.expires > now)
            .ok_or(ApiError::RoomSession)?;
        session.expires = now + SESSION_MS;
    }
    req.extensions_mut().insert(Actor { id, key });
    Ok(next.run(req).await)
}

async fn issue(
    State(rooms): State<Rooms>,
    Json(mut identity): Json<RoomIdentity>,
) -> Result<(
    [(header::HeaderName, &'static str); 1],
    Json<RoomSessionToken>,
)> {
    identity.platform_id = lobby::platform(&identity.platform_id)?;
    state::validate_member(&identity.member)?;
    rooms.access(|store, now| {
        if store.sessions.values().any(|s| {
            s.identity.platform_id == identity.platform_id
                && s.identity.member.puuid == identity.member.puuid
        }) {
            return Err(ApiError::ConflictMsg("该账号已有活跃房间会话".into()));
        }
        if store.sessions.len() >= MAX_SESSIONS {
            return Err(ApiError::RoomCapacity);
        }
        let id = Uuid::new_v4();
        store.sessions.insert(
            id,
            Session {
                identity,
                expires: now + SESSION_MS,
                closed: VecDeque::new(),
                recent: VecDeque::new(),
            },
        );
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(RoomSessionToken {
                token: id.to_string(),
            }),
        ))
    })
}

async fn directory(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
) -> Result<Json<RoomDirectory>> {
    rooms.access(|store, now| {
        let identity = store.identity(&actor)?;
        let mut rooms: Vec<_> = store
            .rooms
            .values_mut()
            .filter(|r| r.info.platform_id == identity.platform_id)
            .map(|r| {
                r.auto_call(now);
                r.info.clone()
            })
            .collect();
        rooms.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Json(RoomDirectory {
            rooms,
            server_time_ms: now,
        }))
    })
}

/// 主动注销只影响签发给自己的临时状态，异常掉线仍走原有超时机制。
async fn sign_out(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
) -> Result<StatusCode> {
    rooms.access(|store, now| {
        let session = store
            .sessions
            .remove(&actor.id)
            .ok_or(ApiError::RoomSession)?;
        store.rooms.retain(|_, room| {
            if room.owner == actor.id {
                return false;
            }
            if room.info.platform_id == session.identity.platform_id {
                room.leave(&session.identity.member.puuid, now);
            }
            true
        });
        Ok(StatusCode::NO_CONTENT)
    })
}

async fn detail(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<Json<RoomInfo>> {
    rooms.mutate(&actor, &id, |room, _, now| {
        room.auto_call(now);
        Ok(())
    })
}

async fn publish(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Json(snapshot): Json<RoomHeartbeat>,
) -> Result<Json<RoomInfo>> {
    state::validate_snapshot(&snapshot)?;
    rooms.access(|store, now| {
        let identity = store.identity(&actor)?;
        store.check_lobby_id(&identity.platform_id, &snapshot.lobby_id, actor.id)?;
        if let Some(room) = store.rooms.values_mut().find(|r| r.owner == actor.id) {
            room.sync(snapshot, now)?;
            return Ok(Json(room.info.clone()));
        }
        if store.sessions[&actor.id]
            .closed
            .iter()
            .any(|r| r.lobby_id == snapshot.lobby_id && snapshot.seq <= r.seq)
        {
            return Err(ApiError::Conflict);
        }
        if store.rooms.len() >= MAX_ROOMS {
            return Err(ApiError::RoomCapacity);
        }
        let room = Room::new(actor.id, identity, snapshot, now)?;
        let info = room.info.clone();
        store.rooms.insert(info.id.clone(), room);
        Ok(Json(info))
    })
}

async fn heartbeat(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Json(snapshot): Json<RoomHeartbeat>,
) -> Result<Json<RoomInfo>> {
    rooms.access(|store, now| {
        let identity = store.identity(&actor)?;
        store.room_mut(&id, &identity)?.host(actor.id)?;
        state::validate_snapshot(&snapshot)?;
        store.check_lobby_id(&identity.platform_id, &snapshot.lobby_id, actor.id)?;
        let room = store.room_mut(&id, &identity)?;
        room.sync(snapshot, now)?;
        Ok(Json(room.info.clone()))
    })
}

async fn close(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    rooms.access(|store, _| {
        let identity = store.identity(&actor)?;
        if store.sessions[&actor.id].closed.iter().any(|r| r.id == id) {
            return Ok(StatusCode::NO_CONTENT);
        }
        store.room_mut(&id, &identity)?.host(actor.id)?;
        let room = store.rooms.remove(&id).ok_or(ApiError::Missing)?;
        store
            .sessions
            .get_mut(&actor.id)
            .ok_or(ApiError::RoomSession)?
            .remember_closed(ClosedRoom::from(&room));
        Ok(StatusCode::NO_CONTENT)
    })
}

async fn auto_balance(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Json(req): Json<RoomBalance>,
) -> Result<Json<RoomInfo>> {
    share(rooms, actor, id, req, false).await
}

async fn select_plan(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Json(req): Json<RoomBalance>,
) -> Result<Json<RoomInfo>> {
    share(rooms, actor, id, req, true).await
}

async fn share(
    rooms: Rooms,
    actor: Actor,
    id: String,
    req: RoomBalance,
    manual: bool,
) -> Result<Json<RoomInfo>> {
    if manual != req.index.is_some() {
        return Err(ApiError::Bad("分队方案序号不符合操作类型".into()));
    }
    let cached = rooms.access(|store, _| {
        let identity = store.identity(&actor)?;
        let room = store.room_mut(&id, &identity)?;
        room.host(actor.id)?;
        if room.last_balance.as_ref() == Some(&req) {
            return Ok(Some(Json(room.info.clone())));
        }
        room.check_balance(&req)?;
        Ok(None)
    })?;
    if let Some(info) = cached {
        // 换季或联动重算后，幂等重试也不能继续发布先前批次的分队方案。
        let current = rooms.db.read(db::active).await?;
        if req.request.run_id != current.id
            || req.request.roster_revision != current.roster_revision
        {
            return Err(ApiError::Conflict);
        }
        return Ok(info);
    }
    let permit = rooms
        .balances
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::RoomCapacity)?;
    let request = req.request.clone();
    let (response, accounts) = rooms
        .db
        .read(move |db| {
            let _permit = permit;
            lobby::balance_with_accounts(db, request)
        })
        .await?;
    let selected = match req.index {
        Some(index) => response
            .plans
            .into_iter()
            .nth(index)
            .ok_or_else(|| ApiError::Bad("分队方案序号超出范围".into()))?,
        None => response
            .plans
            .into_iter()
            .find(|p| p.recommended)
            .ok_or(ApiError::Internal)?,
    };
    rooms.mutate(&actor, &id, |r, _, _| {
        r.host(actor.id)?;
        if r.last_balance.as_ref() == Some(&req) {
            return Ok(());
        }
        r.check_balance(&req)?;
        r.info.revision += 1;
        r.info.plan = Some(SharedPlan {
            round: req.round,
            revision: r.info.revision,
            run_id: response.run_id,
            rule_version: response.rule_version,
            roster_revision: response.roster_revision,
            waiting: req.waiting,
            accounts,
            plan: selected,
        });
        r.last_balance = Some(req);
        Ok(())
    })
}

async fn queue(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<Json<RoomInfo>> {
    act(&rooms, &actor, &id, Action::Queue)
}
async fn leave(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<Json<RoomInfo>> {
    act(&rooms, &actor, &id, Action::Leave)
}
async fn call(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> Result<Json<RoomInfo>> {
    act(&rooms, &actor, &id, Action::Call)
}

fn act(rooms: &Rooms, actor: &Actor, id: &str, action: Action) -> Result<Json<RoomInfo>> {
    rooms.access(|store, now| {
        let identity = store.identity(actor)?;
        let session = store
            .sessions
            .get_mut(&actor.id)
            .ok_or(ApiError::RoomSession)?;
        if let Some(key) = &actor.key {
            if let Some((_, target, previous)) = session.recent.iter().find(|(k, _, _)| k == key) {
                if target != id || *previous != action {
                    return Err(ApiError::Conflict);
                }
                return Ok(Json(store.room_mut(id, &identity)?.info.clone()));
            }
        }
        if action == Action::Queue
            && store.rooms.values().any(|r| {
                r.info.id != id
                    && r.info.platform_id == identity.platform_id
                    && r.queued(&identity.member.puuid)
            })
        {
            return Err(ApiError::ConflictMsg("已在其他房间候补".into()));
        }
        let room = store.room_mut(id, &identity)?;
        match action {
            Action::Queue => room.enqueue(identity.member, now)?,
            Action::Leave => room.leave(&identity.member.puuid, now),
            Action::Call => {
                room.host(actor.id)?;
                room.call(now)?;
            }
        }
        let info = room.info.clone();
        if let Some(key) = &actor.key {
            let recent = &mut store
                .sessions
                .get_mut(&actor.id)
                .ok_or(ApiError::RoomSession)?
                .recent;
            if recent.len() == 64 {
                recent.pop_front();
            }
            recent.push_back((key.clone(), id.to_owned(), action));
        }
        Ok(Json(info))
    })
}

async fn rest(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Json(req): Json<RoomRest>,
) -> Result<Json<RoomInfo>> {
    rooms.mutate(&actor, &id, |r, identity, now| {
        if r.owner != actor.id && req.puuid != identity.member.puuid {
            return Err(ApiError::RoomPermission);
        }
        r.rest(req, now)
    })
}

async fn offer(
    State(rooms): State<Rooms>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Json(req): Json<RoomOfferReply>,
) -> Result<Json<RoomInfo>> {
    rooms.mutate(&actor, &id, |r, identity, now| {
        r.offer(&identity.member.puuid, req, now)
    })
}
