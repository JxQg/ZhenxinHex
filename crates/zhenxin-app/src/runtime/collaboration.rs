//! 让房间网络、赛后等待和已有的同步循环分别运行，避免慢请求阻塞心跳。
use super::{InternalMsg, WorkerState};
use crate::community::{RoomAction, RoomInput, RoomUpdate};
use crate::config::AppConfig;
use crate::postgame::{self, PostgameInput};
use crate::state::AppEvent;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use zhenxin_core::{AutoRecalculation, LobbyMemberQuery, MatchDetailResponse, RoomIdentity};

struct Tasks {
    room: watch::Sender<RoomInput>,
    postgame: watch::Sender<PostgameInput>,
    commands: mpsc::UnboundedSender<RoomAction>,
    room_task: JoinHandle<()>,
    postgame_task: JoinHandle<()>,
    relay: JoinHandle<()>,
}

impl Tasks {
    fn stop(self) -> JoinHandle<()> {
        // 关闭通道后让房间任务自行注销。战报采集必须立即停止，不能在切号后继续上传。
        self.postgame_task.abort();
        self.relay.abort();
        self.room_task
    }
}

pub(super) struct Collaboration {
    pub input: RoomInput,
    generation: u64,
    tasks: Option<Tasks>,
    settlement: Option<(String, i64)>,
}

impl Collaboration {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            input: RoomInput {
                auto_publish: cfg.auto_publish_room,
                auto_balance: cfg.auto_balance,
                settled: true,
                ..Default::default()
            },
            generation: 1,
            tasks: None,
            settlement: None,
        }
    }

    pub fn stop(&mut self) {
        if let Some(tasks) = self.tasks.take() {
            drop(tasks.stop());
        }
        self.generation = self.generation.wrapping_add(1);
        self.settlement = None;
        self.input = RoomInput {
            auto_publish: self.input.auto_publish,
            auto_balance: self.input.auto_balance,
            settled: true,
            ..Default::default()
        };
    }

    pub async fn shutdown(&mut self) {
        if let Some(tasks) = self.tasks.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), tasks.stop()).await;
        }
    }

    pub fn send(&self, action: RoomAction) {
        if let Some(tasks) = &self.tasks {
            let _ = tasks.commands.send(action);
        }
    }
}

impl WorkerState {
    pub(super) fn update_collaboration(&mut self) {
        let state = &mut self.collaboration;
        let Some(me) = &self.lcu.summoner else {
            // 短断线保留内存会话，让服务端计时，不伪造退房或下局。
            if let Some(tasks) = &state.tasks {
                state.input.phase.clear();
                state.input.snapshot = None;
                tasks.room.send_replace(state.input.clone());
                tasks.postgame.send_replace(PostgameInput::default());
            }
            return;
        };
        let platform_id = self.lcu.platform_id.trim().to_ascii_uppercase();
        if state.input.identity.member.puuid != me.puuid
            || state.input.identity.platform_id != platform_id
        {
            state.stop();
            state.input.identity = RoomIdentity {
                platform_id: platform_id.clone(),
                member: LobbyMemberQuery {
                    puuid: me.puuid.clone(),
                    game_name: if me.game_name.is_empty() {
                        me.display_name.clone()
                    } else {
                        me.game_name.clone()
                    },
                    tag_line: me.tag_line.clone(),
                },
            };
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        if me.puuid.is_empty() || platform_id.is_empty() {
            return;
        }
        let input = &mut state.input;
        let playing = |s: &str| matches!(s, "GameStart" | "InProgress" | "Reconnect");
        if playing(&self.lcu.phase) && !playing(&input.phase) {
            input.settled = false;
            state.settlement = None;
        }
        input.phase.clone_from(&self.lcu.phase);
        if input.phase != "Lobby" {
            input.snapshot = None;
        }
        if let Some(p) = self.online_publication.as_ref() {
            input.run_id.clone_from(&p.run_id);
            input.roster_revision = p.roster_revision;
            input.season_id = p.season_id;
            if state.settlement.as_ref().is_some_and(|(run, rev)| {
                (run == &p.run_id && *rev == p.roster_revision) || p.roster_revision > *rev
            }) {
                input.settled = true;
                state.settlement = None;
            }
        } else {
            input.run_id.clear();
            input.season_id = None;
        }
        let game = PostgameInput {
            puuid: me.puuid.clone(),
            platform_id,
            auto_sync: self.auto_sync && self.server_connected,
            phase: self.lcu.phase.clone(),
            uploader_name: if self.uploader_name.is_empty() {
                me.full_name()
            } else {
                self.uploader_name.clone()
            },
        };
        if let Some(tasks) = &state.tasks {
            tasks.room.send_if_modified(|old| {
                if old == input {
                    return false;
                }
                old.clone_from(input);
                true
            });
            tasks.postgame.send_replace(game);
            return;
        }
        let (room, room_rx) = watch::channel(input.clone());
        let (postgame, game_rx) = watch::channel(game);
        let (commands, rx) = mpsc::unbounded_channel();
        let (room_tx, mut updates) = mpsc::unbounded_channel();
        let (report_tx, mut reports) = mpsc::unbounded_channel();
        let (upload_tx, mut uploads) = mpsc::unbounded_channel();
        let generation = state.generation;
        let itx = self.internal_tx.clone();
        let room_task = tokio::spawn(crate::room_session::run(
            client.clone(),
            room_rx,
            rx,
            room_tx,
        ));
        let postgame_task = tokio::spawn(postgame::run(client, game_rx, report_tx, upload_tx));
        let relay = tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    Some(update) = updates.recv() => InternalMsg::RoomUpdate(generation,update),
                    Some(report) = reports.recv() => InternalMsg::Report(generation,Box::new(report)),
                    Some(status) = uploads.recv() => InternalMsg::PostgameUploaded(generation, status),
                    else => break,
                };
                if itx.send(msg).is_err() {
                    break;
                }
            }
        });
        state.tasks = Some(Tasks {
            room,
            postgame,
            commands,
            room_task,
            postgame_task,
            relay,
        });
    }

    pub(super) fn room_update(&mut self, generation: u64, update: RoomUpdate) {
        if generation != self.collaboration.generation || !self.lcu.connected {
            return;
        }
        if update.refresh_roster {
            self.spawn_refresh_roster();
        }
        self.emit(AppEvent::CommunityUpdated {
            config_gen: self.config_gen,
            puuid: self.collaboration.input.identity.member.puuid.clone(),
            update,
        });
    }

    pub(super) fn report_ready(&mut self, generation: u64, detail: Box<MatchDetailResponse>) {
        if generation != self.collaboration.generation || !self.lcu.connected {
            return;
        }
        self.collaboration.settlement = Some((detail.run_id.clone(), detail.roster_revision));
        self.update_collaboration();
        self.spawn_refresh_roster();
        self.emit(AppEvent::Postgame {
            config_gen: self.config_gen,
            puuid: self.collaboration.input.identity.member.puuid.clone(),
            detail,
        });
    }

    pub(super) fn postgame_uploaded(&mut self, generation: u64, status: Option<AutoRecalculation>) {
        if generation == self.collaboration.generation {
            self.rating_after_write(status.as_ref());
        }
    }
}
