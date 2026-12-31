use super::*;
use zhenxin_core::{LobbyMemberQuery, RoomPhase, RoomQueueEntry, SharedPlan};
use zhenxin_lcu::RoomSnapshot;

fn member(id: &str) -> LobbyMemberQuery {
    LobbyMemberQuery {
        puuid: id.into(),
        ..Default::default()
    }
}

fn input() -> RoomInput {
    RoomInput {
        identity: RoomIdentity {
            platform_id: "TEST".into(),
            member: member("host"),
        },
        phase: "Lobby".into(),
        observed: 1,
        snapshot: Some(RoomSnapshot {
            lobby_id: "first".into(),
            host_puuid: "host".into(),
            members: std::iter::once(member("host"))
                .chain((1..10).map(|i| member(&format!("seat-{i}"))))
                .collect(),
            ..Default::default()
        }),
        auto_publish: true,
        auto_balance: true,
        run_id: "test-run".into(),
        roster_revision: 4,
        season_id: None,
        settled: true,
    }
}

fn hosted(heartbeat: RoomHeartbeat) -> RoomInfo {
    RoomInfo {
        id: "shared".into(),
        platform_id: "TEST".into(),
        host: member("host"),
        snapshot: heartbeat,
        online: true,
        round: 1,
        revision: 1,
        ..Default::default()
    }
}

#[test]
fn stale_publication_retries_after_refresh_without_changing_a_successful_plan() {
    let now = Instant::now();
    let mut input = input();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let mut room = hosted(lobby.heartbeat(None, 1).unwrap());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    let old = lobby.balance(&room, "host", now).unwrap();
    lobby.retry_balance(&old, now);
    input.roster_revision += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&room, "host", now).is_none());
    let later = now + Duration::from_secs(4);
    let fresh = lobby.balance(&room, "host", later).unwrap();
    assert_eq!(fresh.request.roster_revision, input.roster_revision);
    assert!(lobby.balance(&room, "host", later).is_none());
    room.id = "new-server-room".into();
    assert!(lobby.balance(&room, "host", later).is_some());
}

#[test]
fn balances_once_for_two_distinct_observations_and_ignores_side_swaps() {
    let now = Instant::now();
    let mut input = input();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let room = hosted(lobby.heartbeat(None, 1).unwrap());
    input.roster_revision += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&room, "host", now).is_none());
    input.observed += 1;
    input.snapshot.as_mut().unwrap().members.reverse();
    lobby.observe(&input, "host", now);
    let action = lobby.balance(&room, "host", now).unwrap();
    assert_eq!(
        (action.round, action.revision, action.index, action.waiting),
        (1, 1, None, false)
    );
    assert_eq!(action.request.roster_revision, 5);
    assert_eq!(action.request.members.len(), 10);
    let snapshot = input.snapshot.as_mut().unwrap();
    snapshot.blue.push("host".into());
    snapshot.red.push("seat-1".into());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&room, "host", now).is_none());
    let original = input.snapshot.take().unwrap();
    let mut different = original.clone();
    different.members[0] = member("new-seat");
    input.snapshot = Some(different.clone());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&room, "host", now).is_none());
    let different_room = hosted(lobby.heartbeat(Some(&room), 2).unwrap());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&different_room, "host", now).is_some());
    input.snapshot = Some(original);
    for _ in 0..2 {
        input.observed += 1;
        lobby.observe(&input, "host", now);
    }
    assert!(lobby.balance(&room, "host", now).is_none());
}

#[test]
fn invalid_and_partial_lineups_break_the_streak() {
    let now = Instant::now();
    let mut input = input();
    let original = input.snapshot.clone();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let room = hosted(lobby.heartbeat(None, 1).unwrap());
    for change in [false, true] {
        let members = &mut input.snapshot.as_mut().unwrap().members;
        let same = members.pop().unwrap();
        if change {
            members.push(same);
            members[1] = members[0].clone();
        }
        input.observed += 1;
        lobby.observe(&input, "host", now);
        assert!(lobby.balance(&room, "host", now).is_none());
        input.snapshot.clone_from(&original);
        input.observed += 1;
        lobby.observe(&input, "host", now);
        assert!(lobby.balance(&room, "host", now).is_none());
    }
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.balance(&room, "host", now).is_some());
}

#[test]
fn ignores_unconfirmed_absence_and_pauses_heartbeats_during_disconnect() {
    let now = Instant::now();
    let mut input = input();
    let saved = input.snapshot.take();
    input.observed = 0;
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    assert!(lobby.heartbeat(None, 1).is_none());
    input.observed += 1;
    input.snapshot.clone_from(&saved);
    lobby.observe(&input, "host", now);
    let room = hosted(lobby.heartbeat(None, 1).unwrap());
    input.snapshot = None;
    for seconds in 1..6 {
        lobby.observe(&input, "host", now + Duration::from_secs(seconds));
        assert!(lobby.keeps(&room, "host"));
        assert_eq!(
            lobby.heartbeat(Some(&room), 2).unwrap().members,
            room.snapshot.members
        );
    }
    input.phase.clear();
    lobby.observe(&input, "host", now);
    assert!(lobby.keeps(&room, "host"));
    assert!(lobby.heartbeat(Some(&room), 2).is_none());
    input.phase = "Lobby".into();
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.keeps(&room, "host"));
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(!lobby.keeps(&room, "host"));
}

fn returned(now: Instant) -> (Lobby, RoomInput, RoomInfo) {
    let mut input = input();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let mut room = hosted(lobby.heartbeat(None, 1).unwrap());
    let snapshot = input.snapshot.take();
    input.phase = "ChampSelect".into();
    lobby.observe(&input, "host", now);
    let selecting = lobby.heartbeat(Some(&room), 2).unwrap();
    assert_eq!(selecting.phase, RoomPhase::Selecting);
    assert_eq!(selecting.members, room.snapshot.members);
    input.phase = "InProgress".into();
    input.settled = false;
    lobby.observe(&input, "host", now);
    let playing = lobby.heartbeat(Some(&room), 3).unwrap();
    assert_eq!(playing.phase, RoomPhase::InGame);
    assert_eq!(playing.members, room.snapshot.members);
    input.phase = "Lobby".into();
    lobby.observe(&input, "host", now);
    assert!(lobby.keeps(&room, "host"));
    input.snapshot = snapshot;
    input.snapshot.as_mut().unwrap().lobby_id = "returned".into();
    input.observed += 1;
    lobby.observe(&input, "host", now);
    assert!(lobby.keeps(&room, "host"));
    // The game heartbeat was skipped on the wire, so send a Returning transition first.
    room.snapshot = lobby.heartbeat(Some(&room), 4).unwrap();
    assert_eq!(room.snapshot.phase, RoomPhase::Returning);
    assert_eq!(room.snapshot.lobby_id, "first");
    let before = room.clone();
    room.snapshot = lobby.heartbeat(Some(&room), 5).unwrap();
    room.round += 1;
    room.revision += 1;
    lobby.heartbeat_applied(lobby.epoch(), Some(&before), &room);
    assert_eq!(room.snapshot.lobby_id, "returned");
    assert_eq!(room.snapshot.phase, RoomPhase::Lobby);
    assert!(lobby.balance(&room, "host", now).is_none());
    input.observed += 1;
    lobby.observe(&input, "host", now + Duration::from_secs(2));
    (lobby, input, room)
}

#[test]
fn return_waits_at_most_fifteen_seconds_from_first_full_observation() {
    let now = Instant::now();
    let (mut lobby, mut input, room) = returned(now);
    let deadline = now + Duration::from_secs(15);
    assert_eq!(lobby.balance_deadline(now), Some(deadline));
    assert!(lobby
        .balance(&room, "host", deadline - Duration::from_millis(1))
        .is_none());
    let action = lobby.balance(&room, "host", deadline).unwrap();
    assert!(action.waiting);
    input.settled = true;
    input.roster_revision += 1;
    lobby.observe(&input, "host", deadline + Duration::from_secs(1));
    assert!(lobby
        .balance(&room, "host", deadline + Duration::from_secs(1))
        .is_none());
    input.snapshot.as_mut().unwrap().lobby_id = "unrelated".into();
    input.observed += 1;
    lobby.observe(&input, "host", deadline + Duration::from_secs(2));
    assert!(!lobby.keeps(&room, "host"));
}

#[test]
fn return_uses_updated_roster_when_settlement_arrives_before_deadline() {
    let now = Instant::now();
    let (mut lobby, mut input, room) = returned(now);
    let settled = now + Duration::from_secs(3);
    input.settled = true;
    input.roster_revision += 1;
    lobby.observe(&input, "host", settled);
    let action = lobby.balance(&room, "host", settled).unwrap();
    assert!(!action.waiting);
    assert_eq!(action.request.roster_revision, 5);
    assert_eq!(action.round, 2);
}

#[test]
fn observes_existing_plan_and_keeps_manual_override_from_triggering_auto_balance() {
    let now = Instant::now();
    let mut input = input();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let mut room = hosted(lobby.heartbeat(None, 1).unwrap());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    room.plan = Some(SharedPlan {
        round: room.round,
        run_id: input.run_id.clone(),
        roster_revision: input.roster_revision,
        accounts: room
            .snapshot
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| (format!("member-{i}"), m.puuid.clone()))
            .collect(),
        ..Default::default()
    });
    assert!(lobby.balance(&room, "host", now).is_none());
    room.plan = None;
    assert!(lobby.balance(&room, "host", now).is_none());
}

#[test]
fn auto_balance_retries_when_a_shared_plan_is_from_the_previous_season() {
    let now = Instant::now();
    let mut input = input();
    input.season_id = Some(1);
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let mut room = hosted(lobby.heartbeat(None, 1).unwrap());
    input.observed += 1;
    lobby.observe(&input, "host", now);
    room.plan = Some(SharedPlan {
        round: room.round,
        run_id: input.run_id.clone(),
        roster_revision: input.roster_revision,
        accounts: room
            .snapshot
            .members
            .iter()
            .map(|m| (m.puuid.clone(), m.puuid.clone()))
            .collect(),
        ..Default::default()
    });
    assert!(lobby.balance(&room, "host", now).is_none());

    input.season_id = Some(2);
    input.run_id = "new-season".into();
    lobby.observe(&input, "host", now);
    let work = lobby.balance(&room, "host", now).unwrap();
    assert_eq!(work.request.run_id, "new-season");
    assert!(lobby.balance(&room, "host", now).is_none());
}

#[test]
fn closes_owned_room_and_suppresses_republish_until_toggle_or_lobby_change() {
    let mut input = input();
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };
    state.observe(&input);
    let publish = state.active_work().unwrap();
    let Work::Heartbeat { heartbeat, .. } = &publish else {
        panic!("expected publish")
    };
    let room = hosted(heartbeat.clone());
    state.apply(&publish, Response::Room(Box::new(room.clone())));
    let close = state
        .command(RoomAction::Close(room.id.clone()))
        .unwrap()
        .unwrap();
    state.apply(&close, Response::Closed);
    assert!(state.active_work().is_none());
    input.observed += 1;
    state.observe(&input);
    assert!(state.active_work().is_none());
    input.auto_publish = false;
    state.observe(&input);
    input.auto_publish = true;
    state.observe(&input);
    assert!(matches!(
        state.active_work(),
        Some(Work::Heartbeat { before: None, .. })
    ));
}

#[test]
fn matches_active_room_by_lobby_host_and_local_account_and_polls_queue() {
    let mut input = input();
    input.identity.member = member("seat-1");
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };
    state.observe(&input);
    let mut host = Lobby::default();
    host.observe(&input, "host", Instant::now());
    let current = hosted(host.heartbeat(None, 1).unwrap());
    let mut same_id_wrong_host = current.clone();
    same_id_wrong_host.id = "wrong".into();
    same_id_wrong_host.host = member("another-host");
    let mut queued = same_id_wrong_host.clone();
    queued.id = "queued".into();
    queued.snapshot.lobby_id = "other-lobby".into();
    queued.queue.push(RoomQueueEntry {
        member: member("seat-1"),
        ..Default::default()
    });
    state.apply(
        &Work::Directory,
        Response::Directory(RoomDirectory {
            rooms: vec![same_id_wrong_host, queued, current],
            server_time_ms: 1,
        }),
    );
    assert!(matches!(state.active_work(), Some(Work::Detail(id)) if id == "shared"));
    assert!(matches!(state.other_queue_work(), Some(Work::Detail(id)) if id == "queued"));
}

#[test]
fn stale_close_does_not_suppress_publishing_the_next_lobby() {
    let mut input = input();
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };
    state.observe(&input);
    let publish = state.active_work().unwrap();
    let Work::Heartbeat { heartbeat, .. } = &publish else {
        panic!("expected first publish");
    };
    let room = hosted(heartbeat.clone());
    state.apply(&publish, Response::Room(Box::new(room.clone())));
    input.snapshot.as_mut().unwrap().lobby_id = "unrelated".into();
    input.observed += 1;
    state.observe(&input);
    let close = state.command(RoomAction::Close(room.id)).unwrap().unwrap();
    state.apply(&close, Response::Closed);
    assert!(
        matches!(state.active_work(), Some(Work::Heartbeat { before: None, heartbeat, .. }) if heartbeat.lobby_id == "unrelated")
    );
}

#[test]
fn rejects_a_heartbeat_response_from_before_the_latest_game_transition() {
    let now = Instant::now();
    let mut input = input();
    let mut lobby = Lobby::default();
    lobby.observe(&input, "host", now);
    let mut room = hosted(lobby.heartbeat(None, 1).unwrap());
    let old_epoch = lobby.epoch();
    let saved = input.snapshot.take();
    input.phase = "InProgress".into();
    input.settled = false;
    lobby.observe(&input, "host", now);
    input.phase = "Lobby".into();
    input.observed += 1;
    input.snapshot = saved;
    lobby.observe(&input, "host", now);
    lobby.heartbeat_applied(old_epoch, None, &room);
    room.snapshot = lobby.heartbeat(Some(&room), 2).unwrap();
    assert_eq!(room.snapshot.phase, RoomPhase::Returning);
}

#[test]
fn directory_recovers_return_round_after_lost_heartbeat_response() {
    let mut input = input();
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };
    state.observe(&input);
    let publish = state.active_work().unwrap();
    let Work::Heartbeat { heartbeat, .. } = &publish else {
        panic!("expected publish")
    };
    let mut room = hosted(heartbeat.clone());
    state.apply(&publish, Response::Room(Box::new(room.clone())));
    let saved = input.snapshot.take();
    input.phase = "InProgress".into();
    input.settled = false;
    state.observe(&input);
    let play = state.active_work().unwrap();
    let Work::Heartbeat { heartbeat, .. } = &play else {
        panic!("expected game heartbeat")
    };
    room.snapshot = heartbeat.clone();
    state.apply(&play, Response::Room(Box::new(room.clone())));
    input.phase = "Lobby".into();
    input.snapshot = saved;
    input.snapshot.as_mut().unwrap().lobby_id = "returned".into();
    input.observed += 1;
    state.observe(&input);
    let resume = state.active_work().unwrap();
    let Work::Heartbeat { heartbeat, .. } = &resume else {
        panic!("expected return heartbeat")
    };
    room.snapshot = heartbeat.clone();
    room.round += 1;
    // The heartbeat committed on the server, but its response was lost.
    state.apply(
        &Work::Directory,
        Response::Directory(RoomDirectory {
            rooms: vec![room],
            server_time_ms: 1,
        }),
    );
    input.observed += 1;
    input.settled = true;
    state.observe(&input);
    assert!(
        matches!(state.balance_work(), Some(Work::Balance(_, body)) if body.round == 2 && !body.waiting)
    );
}

#[test]
fn previews_growing_even_lineups_but_never_replaces_a_full_team_during_swaps() {
    let now = Instant::now();
    let mut input = input();
    let full = input.snapshot.as_ref().unwrap().members.clone();
    let mut lobby = Lobby::default();
    for n in 1..=10 {
        input.snapshot.as_mut().unwrap().members = full[..n].to_vec();
        input.observed += 1;
        lobby.observe(&input, "host", now);
        let mut room = hosted(lobby.heartbeat(None, input.observed).unwrap());
        room.ever_full = n == 10;
        assert!(lobby.balance(&room, "host", now).is_none());
        input.observed += 1;
        lobby.observe(&input, "host", now);
        let request = lobby.balance(&room, "host", now);
        assert_eq!(request.is_some(), n % 2 == 0);
        assert!(lobby.balance(&room, "host", now).is_none());
    }
    let snap = input.snapshot.as_mut().unwrap();
    snap.spectators = snap.members.split_off(8);
    lobby.plan_removed();
    for _ in 0..2 {
        input.observed += 1;
        lobby.observe(&input, "host", now);
    }
    let mut room = hosted(lobby.heartbeat(None, input.observed).unwrap());
    room.ever_full = true;
    assert!(lobby.balance(&room, "host", now).is_none());
}

#[test]
fn confirmed_expiry_allows_the_same_ten_to_balance_again() {
    let mut input = input();
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };
    state.observe(&input);
    input.observed += 1;
    state.observe(&input);
    let mut room = hosted(state.lobby.heartbeat(None, 1).unwrap());
    room.ever_full = true;
    state.owned = Some(room.clone());
    assert!(state.balance_work().is_some());
    let detail = Work::Detail(room.id.clone());
    room.plan = Some(SharedPlan::default());
    state.apply(&detail, Response::Room(Box::new(room.clone())));
    assert!(state.balance_work().is_none());
    room.plan = None;
    room.revision += 1;
    state.apply(&detail, Response::Room(Box::new(room)));
    assert!(state.balance_work().is_some());
    assert!(state.balance_work().is_none());
}

#[tokio::test]
async fn loopback_host_and_reserve_share_plan_swap_release_and_sign_out() {
    use zhenxin_core::{RoomOfferReply, RoomRest};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = zhenxin_server::router(zhenxin_server::Config {
        database_path: ":memory:".into(),
        member_token: "synthetic-test-token".into(),
        admin_token: "synthetic-admin-test".into(),
        bind_addr: addr,
    })
    .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = ServerClient::loopback(addr);
    let roster = client.get_roster().await.unwrap();
    let mut input = input();
    input.run_id = roster.run_id;
    input.roster_revision = roster.roster_revision;
    let guest = RoomIdentity {
        platform_id: "TEST".into(),
        member: member("reserve"),
    };
    let mut candidate = Network::new(client.clone());
    let mut host = Network::new(client.clone());
    let mut state = State {
        identity: input.identity.clone(),
        ..Default::default()
    };

    async fn perform(state: &mut State, net: &mut Network, work: Work) -> RoomInfo {
        let reply = work.send(net, &state.identity).await.unwrap();
        state.apply(&work, reply);
        state.owned.clone().unwrap()
    }

    let full = input.snapshot.as_ref().unwrap().members.clone();
    for n in [2, 4, 6, 8, 10] {
        input.snapshot.as_mut().unwrap().members = full[..n].to_vec();
        for _ in 0..2 {
            input.observed += 1;
            state.observe(&input);
        }
        let beat = state.active_work().unwrap();
        perform(&mut state, &mut host, beat).await;
        let balance = state.balance_work().unwrap();
        let info = perform(&mut state, &mut host, balance).await;
        assert_eq!(info.plan.unwrap().accounts.len(), n);
    }
    let room = state.owned.clone().unwrap();
    let id = room.id.clone();
    let denied = Work::Action(RoomAction::Call(id.clone()))
        .send(&mut candidate, &guest)
        .await;
    assert!(matches!(denied, Err(e) if e.code.as_deref()==Some("ROOM_PERMISSION_DENIED")));
    let join = Work::Action(RoomAction::Join(id.clone()));
    let Response::Room(queued) = join.send(&mut candidate, &guest).await.unwrap() else {
        panic!()
    };
    assert_eq!(queued.plan, room.plan);
    assert!(queued.queue[0].offer_id.is_none());

    let snapshot = input.snapshot.as_mut().unwrap();
    let out = snapshot.members.pop().unwrap();
    snapshot.spectators.push(out.clone());
    input.observed += 1;
    state.observe(&input);
    let beat = state.active_work().unwrap();
    let swapping = perform(&mut state, &mut host, beat).await;
    assert_eq!(swapping.plan, room.plan);
    assert_eq!(swapping.held.as_slice(), std::slice::from_ref(&out.puuid));
    assert!(swapping.queue[0].offer_id.is_none());
    let rest = RoomRest {
        puuid: out.puuid,
        resting: true,
        round: room.round,
    };
    let called = perform(
        &mut state,
        &mut host,
        Work::Action(RoomAction::Rest(id.clone(), rest)),
    )
    .await;
    assert!(called.plan.is_none() && called.held.is_empty());
    let offer = RoomOfferReply {
        offer_id: called.queue[0].offer_id.clone().unwrap(),
        accept: true,
    };
    let reply = Work::Action(RoomAction::Reply(id.clone(), offer));
    let Response::Room(accepted) = reply.send(&mut candidate, &guest).await.unwrap() else {
        panic!()
    };
    assert!(accepted.queue[0].accepted);
    input
        .snapshot
        .as_mut()
        .unwrap()
        .members
        .push(guest.member.clone());
    for _ in 0..2 {
        input.observed += 1;
        state.observe(&input);
    }
    let beat = state.active_work().unwrap();
    let seated = perform(&mut state, &mut host, beat).await;
    assert!(seated.queue.is_empty());
    let balance = state.balance_work().unwrap();
    let replaced = perform(&mut state, &mut host, balance).await;
    assert!(replaced
        .plan
        .unwrap()
        .accounts
        .values()
        .any(|p| p == "reserve"));
    state.cleanup(&mut host).await;
    let Response::Directory(empty) = Work::Directory.send(&mut candidate, &guest).await.unwrap()
    else {
        panic!()
    };
    assert!(empty.rooms.is_empty());

    // Exercise the real task's shutdown path and reacquire immediately, without the 120s TTL.
    input.phase = "None".into();
    input.snapshot = None;
    let (tx, rx) = watch::channel(input.clone());
    let (_commands, commands_rx) = mpsc::unbounded_channel();
    let (updates, mut events) = mpsc::unbounded_channel();
    let task = tokio::spawn(run(client, rx, commands_rx, updates));
    time::timeout(Duration::from_secs(4), async {
        while let Some(update) = events.recv().await {
            assert!(update.error.is_none(), "{:?}", update.error);
            if update.directory.server_time_ms > 0 {
                break;
            }
        }
        drop(tx);
        task.await.unwrap();
    })
    .await
    .unwrap();
    Work::Directory
        .send(&mut host, &input.identity)
        .await
        .unwrap();
    host.sign_out().await;
    candidate.sign_out().await;
    server.abort();
}
