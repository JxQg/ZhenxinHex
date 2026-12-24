//! 后台 Tokio 运行时桥接层。
//!
//! 在独立 OS 线程上驱动 LCU 轮询（5 秒周期）、自动增量同步、全名单同步、
//! 实时自定义房间识别、服务端 REST API 调用与混合图标（LCU + Data Dragon）异步加载，
//! 通过 `mpsc` 通道向 GPUI UI 线程单向推送 `AppEvent`。

use crate::api::ServerClient;
use crate::config::{load_roster_cache, save_roster_cache, AppConfig};
use crate::state::{AppCommand, AppEvent, LcuStatus, ServerStatus, SummonerSnapshot, SyncStatus};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::time::{interval, MissedTickBehavior};
use zhenxin_core::{
    BindAccountRequest, ConfidenceLevel, CreatePlayerRequest, IngestRequest, KnownIdsRequest,
    LobbyMemberQuery, LobbyResolveRequest, MatchIngestPayload, MatchOverrideRequest,
    ResolvedLobbyMember, RosterResponse, UpdatePlayerRequest, DEFAULT_MU, DEFAULT_SIGMA,
};
use zhenxin_lcu::{
    get_current_platform_id, get_current_summoner, get_custom_lobby_members,
    get_match_ingest_payload, get_phase, get_recent_game_ids, get_summoner_by_name, AssetManager,
    Summoner,
};

const POLL_INTERVAL_SECS: u64 = 5;
const INGEST_BATCH_SIZE: usize = 20;
const SELF_SYNC_PAGES: usize = 2;
const ROSTER_SYNC_PAGES: usize = 2;
const ICON_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

/// 后台运行时句柄，由主视图持有。
pub struct RuntimeHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<AppCommand>,
    event_rx: Receiver<AppEvent>,
}

impl RuntimeHandle {
    /// 启动后台 Tokio 线程并立即执行初始连接检测。
    pub fn start(initial_cfg: AppConfig) -> Self {
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let cached_roster = load_roster_cache();

        thread::Builder::new()
            .name("zhenxinhex-runtime".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = event_tx.send(AppEvent::ActionFeedback {
                            ok: false,
                            message: format!("初始化后台运行时失败: {err}"),
                        });
                        return;
                    }
                };
                rt.block_on(async move {
                    run_loop(initial_cfg, cached_roster, cmd_rx, event_tx).await;
                });
            })
            .expect("启动 ZhenxinHex 后台线程失败");

        Self { cmd_tx, event_rx }
    }

    /// 发送命令给后台运行时（非阻塞）。
    pub fn send(&self, cmd: AppCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// 尝试接收一条待处理的后台事件。
    pub fn try_recv(&self) -> Option<AppEvent> {
        self.event_rx.try_recv().ok()
    }
}

enum InternalMsg {
    RosterCached(RosterResponse),
    RefreshRosterOnly,
    SyncFinished { should_refresh_roster: bool },
    IconFinished { key: String, ok: bool },
}

struct WorkerState {
    server_url: String,
    token: String,
    auto_sync: bool,
    uploader_name: String,
    client: Option<ServerClient>,
    assets: AssetManager,
    event_tx: Sender<AppEvent>,
    internal_tx: tokio_mpsc::UnboundedSender<InternalMsg>,
    cached_roster: Option<RosterResponse>,
    lcu: LcuStatus,
    last_puuid: Option<String>,
    last_phase: String,
    sync_busy: bool,
    icon_in_flight: HashSet<String>,
    icon_done: HashSet<String>,
    icon_failed_at: HashMap<String, Instant>,
}

impl WorkerState {
    fn new(
        cfg: AppConfig,
        cached_roster: Option<RosterResponse>,
        event_tx: Sender<AppEvent>,
        internal_tx: tokio_mpsc::UnboundedSender<InternalMsg>,
    ) -> Self {
        let client = build_client(&cfg.server_url, &cfg.api_token);
        Self {
            server_url: cfg.normalized_server_url(),
            token: cfg.api_token.trim().to_string(),
            auto_sync: cfg.auto_sync,
            uploader_name: cfg.uploader_name.trim().to_string(),
            client,
            assets: AssetManager::new(),
            event_tx,
            internal_tx,
            cached_roster,
            lcu: LcuStatus::default(),
            last_puuid: None,
            last_phase: String::new(),
            sync_busy: false,
            icon_in_flight: HashSet::new(),
            icon_done: HashSet::new(),
            icon_failed_at: HashMap::new(),
        }
    }

    fn emit(&self, ev: AppEvent) {
        let _ = self.event_tx.send(ev);
    }

    fn emit_feedback(&self, ok: bool, message: impl Into<String>) {
        self.emit(AppEvent::ActionFeedback {
            ok,
            message: message.into(),
        });
    }

    fn is_configured(&self) -> bool {
        !self.server_url.is_empty() && !self.token.is_empty()
    }

    fn current_uploader(&self) -> Option<String> {
        if !self.uploader_name.is_empty() {
            Some(self.uploader_name.clone())
        } else {
            self.lcu.summoner.as_ref().map(|s| s.full_name())
        }
    }

    fn spawn_test_server(&self) {
        let Some(client) = self.client.clone() else {
            self.emit(AppEvent::ServerStatusUpdated(ServerStatus {
                connected: false,
                error: Some("未配置服务端地址或访问令牌".to_string()),
                last_checked_at: Some(now_secs()),
                ..ServerStatus::default()
            }));
            return;
        };
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let status = match client.whoami().await {
                Ok(resp) => ServerStatus {
                    connected: true,
                    role: Some(resp.role),
                    version: Some(resp.version),
                    error: None,
                    last_checked_at: Some(now_secs()),
                },
                Err(err) => ServerStatus {
                    connected: false,
                    role: None,
                    version: None,
                    error: Some(err),
                    last_checked_at: Some(now_secs()),
                },
            };
            let _ = tx.send(AppEvent::ServerStatusUpdated(status));
        });
    }

    fn spawn_refresh_roster(&self) {
        let Some(client) = self.client.clone() else {
            if let Some(cache) = self.cached_roster.clone() {
                self.emit(AppEvent::RosterUpdated {
                    roster: cache,
                    from_offline_cache: true,
                });
            } else {
                self.emit(AppEvent::RosterError(
                    "未配置服务端地址或访问令牌".to_string(),
                ));
            }
            return;
        };
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            match client.get_roster().await {
                Ok(roster) => {
                    let _ = save_roster_cache(&roster);
                    let _ = itx.send(InternalMsg::RosterCached(roster.clone()));
                    let _ = tx.send(AppEvent::RosterUpdated {
                        roster,
                        from_offline_cache: false,
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::RosterError(err));
                }
            }
        });
    }

    async fn poll_lcu(&mut self) {
        let prev_puuid = self.last_puuid.clone();
        let prev_phase = self.last_phase.clone();

        let summoner_res = get_current_summoner().await;
        let Ok(me) = summoner_res else {
            self.lcu = LcuStatus {
                connected: false,
                last_error: summoner_res.err().map(|e| e.to_string()),
                ..LcuStatus::default()
            };
            self.last_puuid = None;
            self.last_phase = String::new();
            self.emit(AppEvent::LcuUpdated(self.lcu.clone()));
            return;
        };

        let phase = get_phase().await.unwrap_or_default();
        let platform_id = if self.lcu.platform_id.is_empty()
            || prev_puuid.as_deref() != Some(me.puuid.as_str())
        {
            get_current_platform_id().await.unwrap_or_default()
        } else {
            self.lcu.platform_id.clone()
        };
        let snapshot = to_snapshot(&me);
        let puuid = snapshot.puuid.clone();
        let connected_changed = prev_puuid.is_none();
        let switched_account = prev_puuid.as_deref() != Some(puuid.as_str());
        let ended_game = is_end_of_game_phase(&phase) && !is_end_of_game_phase(&prev_phase);

        self.lcu = LcuStatus {
            connected: true,
            phase: phase.clone(),
            platform_id,
            summoner: Some(snapshot),
            last_error: None,
        };
        self.last_puuid = Some(puuid.clone());
        self.last_phase = phase.clone();
        self.emit(AppEvent::LcuUpdated(self.lcu.clone()));

        if phase == "Lobby" {
            self.spawn_resolve_lobby();
        } else if prev_phase == "Lobby" {
            let display_base = self
                .cached_roster
                .as_ref()
                .map(|r| r.config.display_base)
                .unwrap_or(1500);
            self.emit(AppEvent::LobbyResolved {
                in_custom_lobby: false,
                members: Vec::new(),
                display_base,
                error: None,
            });
        }

        if self.auto_sync
            && self.is_configured()
            && !self.sync_busy
            && (connected_changed || switched_account || ended_game)
        {
            self.spawn_sync_self();
        }
    }

    fn spawn_resolve_lobby(&self) {
        let client = self.client.clone();
        let cached = self.cached_roster.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            match get_custom_lobby_members().await {
                Ok(Some(members)) => {
                    let (resolved, display_base, error) = if let Some(client) = client {
                        match client
                            .resolve_lobby(&LobbyResolveRequest {
                                members: members.clone(),
                            })
                            .await
                        {
                            Ok(resp) => (resp.members, resp.display_base, None),
                            Err(err) => {
                                let (list, base) = resolve_with_cache(members, cached.as_ref());
                                (
                                    list,
                                    base,
                                    Some(format!("服务端不可达，已用本地缓存解析房间: {err}")),
                                )
                            }
                        }
                    } else {
                        let (list, base) = resolve_with_cache(members, cached.as_ref());
                        (
                            list,
                            base,
                            Some("未配置服务端，已用本地缓存解析房间".to_string()),
                        )
                    };
                    let _ = tx.send(AppEvent::LobbyResolved {
                        in_custom_lobby: true,
                        members: resolved,
                        display_base,
                        error,
                    });
                }
                Ok(None) => {
                    let display_base = cached
                        .as_ref()
                        .map(|r| r.config.display_base)
                        .unwrap_or(1500);
                    let _ = tx.send(AppEvent::LobbyResolved {
                        in_custom_lobby: false,
                        members: Vec::new(),
                        display_base,
                        error: None,
                    });
                }
                Err(err) => {
                    let display_base = cached
                        .as_ref()
                        .map(|r| r.config.display_base)
                        .unwrap_or(1500);
                    let _ = tx.send(AppEvent::LobbyResolved {
                        in_custom_lobby: false,
                        members: Vec::new(),
                        display_base,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    fn spawn_sync_self(&mut self) {
        if self.sync_busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit_feedback(false, "请先在设置中配置服务端地址与访问令牌");
            return;
        };
        let Some(me) = self.lcu.summoner.clone() else {
            self.emit_feedback(false, "未检测到正在运行的 LOL 客户端");
            return;
        };
        let accounts = vec![(
            me.puuid.clone(),
            self.lcu.platform_id.clone(),
            me.full_name(),
        )];
        self.start_sync(client, accounts, "本人战绩", SELF_SYNC_PAGES);
    }

    fn spawn_sync_roster(&mut self) {
        if self.sync_busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit_feedback(false, "请先在设置中配置服务端地址与访问令牌");
            return;
        };
        let Some(roster) = self.cached_roster.clone() else {
            self.emit_feedback(false, "请先刷新名单后再同步全名单");
            return;
        };
        let mut accounts = Vec::new();
        let mut seen = HashSet::new();
        for p in roster.players {
            for a in p.accounts {
                if !a.puuid.is_empty() && seen.insert(a.puuid.clone()) {
                    accounts.push((
                        a.puuid,
                        a.platform_id,
                        format!("{}#{}", a.game_name, a.tag_line),
                    ));
                }
            }
        }
        if accounts.is_empty() {
            self.emit_feedback(false, "名单中暂无可同步账号");
            return;
        }
        self.start_sync(client, accounts, "全名单", ROSTER_SYNC_PAGES);
    }

    fn start_sync(
        &mut self,
        client: ServerClient,
        accounts: Vec<(String, String, String)>,
        label: &'static str,
        max_pages: usize,
    ) {
        self.sync_busy = true;
        let uploader = self.current_uploader();
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        let total = accounts.len();
        self.emit(AppEvent::SyncUpdated(SyncStatus {
            running: true,
            label: label.to_string(),
            done: 0,
            total,
            ..SyncStatus::default()
        }));
        tokio::spawn(async move {
            let result = sync_accounts(&client, accounts, label, max_pages, uploader, &tx).await;
            let mut status = SyncStatus {
                running: false,
                label: label.to_string(),
                done: total,
                total,
                last_sync_at: Some(now_secs()),
                ..SyncStatus::default()
            };
            let should_refresh_roster = match result {
                Ok((summary, inserted)) => {
                    status.last_summary = Some(summary.clone());
                    let _ = tx.send(AppEvent::SyncUpdated(status));
                    let _ = tx.send(AppEvent::ActionFeedback {
                        ok: true,
                        message: summary,
                    });
                    inserted > 0
                }
                Err(err) => {
                    status.last_error = Some(err.clone());
                    let _ = tx.send(AppEvent::SyncUpdated(status));
                    let _ = tx.send(AppEvent::ActionFeedback {
                        ok: false,
                        message: err,
                    });
                    false
                }
            };
            let _ = itx.send(InternalMsg::SyncFinished {
                should_refresh_roster,
            });
        });
    }

    fn spawn_icon(&mut self, key: String) {
        if self.icon_done.contains(&key) || self.icon_in_flight.contains(&key) {
            return;
        }
        if let Some(failed_at) = self.icon_failed_at.get(&key) {
            if failed_at.elapsed() < ICON_RETRY_COOLDOWN {
                return;
            }
        }
        let Some((kind, raw_id)) = key.split_once(':') else {
            return;
        };
        let Ok(id) = raw_id.parse::<i32>() else {
            return;
        };
        if id <= 0 {
            return;
        }
        self.icon_in_flight.insert(key.clone());
        let assets = self.assets.clone();
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        let kind = kind.to_string();
        tokio::spawn(async move {
            let result = match kind.as_str() {
                "champ" => assets.get_champion_icon(id).await,
                "item" => assets.get_item_icon(id).await,
                "spell" => assets.get_spell_icon(id).await,
                _ => return,
            };
            match result {
                Ok(bytes) => {
                    let _ = tx.send(AppEvent::IconLoaded {
                        key: key.clone(),
                        bytes,
                    });
                    let _ = itx.send(InternalMsg::IconFinished { key, ok: true });
                }
                Err(_) => {
                    let _ = itx.send(InternalMsg::IconFinished { key, ok: false });
                }
            }
        });
    }

    fn handle_command(&mut self, cmd: AppCommand) {
        match cmd {
            AppCommand::ReloadConfig {
                server_url,
                token,
                auto_sync,
                uploader_name,
            } => {
                self.server_url = server_url.trim().trim_end_matches('/').to_string();
                self.token = token.trim().to_string();
                self.auto_sync = auto_sync;
                self.uploader_name = uploader_name.trim().to_string();
                self.client = build_client(&self.server_url, &self.token);
                self.spawn_test_server();
                self.spawn_refresh_roster();
            }
            AppCommand::TestServerConnection => self.spawn_test_server(),
            AppCommand::RefreshRoster => self.spawn_refresh_roster(),
            AppCommand::SyncSelfMatches => self.spawn_sync_self(),
            AppCommand::SyncRosterMatches => self.spawn_sync_roster(),
            AppCommand::LoadPlayerRecord {
                id,
                champion_id,
                page,
                page_size,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit(AppEvent::RecordLoaded(Box::new(Err(
                        "请先配置服务端地址与访问令牌".to_string(),
                    ))));
                    return;
                };
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = client
                        .get_player_record(&id, champion_id, page, page_size)
                        .await;
                    let _ = tx.send(AppEvent::RecordLoaded(Box::new(res)));
                });
            }
            AppCommand::LoadMatchDetail {
                platform_id,
                game_id,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit(AppEvent::MatchDetailLoaded(Err(
                        "请先配置服务端地址与访问令牌".to_string(),
                    )));
                    return;
                };
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = client.get_match_detail(&platform_id, game_id).await;
                    let _ = tx.send(AppEvent::MatchDetailLoaded(res));
                });
            }
            AppCommand::ResolveLiveLobby => self.spawn_resolve_lobby(),
            AppCommand::CreatePlayer {
                display_name,
                note,
                puuid,
                platform_id,
                game_name,
                tag_line,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                let req = CreatePlayerRequest {
                    display_name: display_name.clone(),
                    note,
                    puuid,
                    platform_id,
                    game_name,
                    tag_line,
                };
                tokio::spawn(async move {
                    match client.create_player(&req).await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: format!("已新增玩家「{display_name}」并完成评分重算"),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::UpdatePlayer {
                player_id,
                display_name,
                note,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                let req = UpdatePlayerRequest { display_name, note };
                tokio::spawn(async move {
                    match client.update_player(&player_id, &req).await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: "已更新玩家信息".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::DeletePlayer {
                player_id,
                display_name,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.delete_player(&player_id).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: format!("已删除玩家「{display_name}」并重算榜单"),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::BindAccount {
                player_id,
                puuid,
                platform_id,
                game_name,
                tag_line,
                is_primary,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                let req = BindAccountRequest {
                    puuid,
                    platform_id,
                    game_name,
                    tag_line,
                    is_primary: Some(is_primary),
                };
                tokio::spawn(async move {
                    match client.bind_account(&player_id, &req).await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: "已绑定账号并重算历史评分".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::UnbindAccount { puuid, .. } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.unbind_account(&puuid).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: "已解绑账号并重算历史评分".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::LookupSummonerByName { query } => {
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = get_summoner_by_name(&query)
                        .await
                        .map(|s| to_snapshot(&s))
                        .map_err(|e| format!("LCU 查找召唤师失败: {e}"));
                    let _ = tx.send(AppEvent::SummonerLookedUp(res));
                });
            }
            AppCommand::UpdateScoringConfig { config } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.update_config(&config).await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: "评分规则已保存并完成全量重算".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::RecomputeRatings => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.recompute().await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: "已完成全量历史对局重算".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::OverrideMatch {
                platform_id,
                game_id,
                manual_override,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit_feedback(false, "请先配置服务端地址与访问令牌");
                    return;
                };
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                let req = MatchOverrideRequest { manual_override };
                tokio::spawn(async move {
                    match client.override_match(&platform_id, game_id, &req).await {
                        Ok(detail) => {
                            let _ = tx.send(AppEvent::MatchDetailLoaded(Ok(detail)));
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: true,
                                message: format!("已更新对局 #{game_id} 计入状态并重算评分"),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly);
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::ActionFeedback {
                                ok: false,
                                message: err,
                            });
                        }
                    }
                });
            }
            AppCommand::RequestIcon { key } => self.spawn_icon(key),
        }
    }
}

async fn run_loop(
    initial_cfg: AppConfig,
    cached_roster: Option<RosterResponse>,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<AppCommand>,
    event_tx: Sender<AppEvent>,
) {
    let (internal_tx, mut internal_rx) = tokio_mpsc::unbounded_channel();
    let mut state = WorkerState::new(initial_cfg, cached_roster, event_tx, internal_tx);

    state.spawn_test_server();
    state.spawn_refresh_roster();
    state.poll_lcu().await;

    let mut tick = interval(Duration::from_secs(POLL_INTERVAL_SECS));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // 消费立即触发的首个 tick，避免启动瞬间重复轮询 LCU。
    tick.tick().await;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                state.poll_lcu().await;
            }
            Some(cmd) = cmd_rx.recv() => {
                state.handle_command(cmd);
            }
            Some(msg) = internal_rx.recv() => {
                match msg {
                    InternalMsg::RosterCached(roster) => {
                        state.cached_roster = Some(roster);
                    }
                    InternalMsg::RefreshRosterOnly => {
                        state.spawn_refresh_roster();
                    }
                    InternalMsg::SyncFinished { should_refresh_roster } => {
                        state.sync_busy = false;
                        if should_refresh_roster {
                            state.spawn_refresh_roster();
                        }
                    }
                    InternalMsg::IconFinished { key, ok } => {
                        state.icon_in_flight.remove(&key);
                        if ok {
                            state.icon_done.insert(key.clone());
                            state.icon_failed_at.remove(&key);
                        } else {
                            state.icon_failed_at.insert(key, Instant::now());
                        }
                    }
                }
            }
            else => break,
        }
    }
}

async fn sync_accounts(
    client: &ServerClient,
    accounts: Vec<(String, String, String)>,
    label: &'static str,
    max_pages: usize,
    uploader: Option<String>,
    tx: &Sender<AppEvent>,
) -> Result<(String, usize), String> {
    let total = accounts.len();
    let mut total_inserted = 0_usize;
    let mut total_valid = 0_usize;
    let mut total_skipped = 0_usize;
    let mut failed_accounts = 0_usize;
    let mut last_err = String::new();

    for (idx, (puuid, fallback_platform, account_label)) in accounts.into_iter().enumerate() {
        let _ = tx.send(AppEvent::SyncUpdated(SyncStatus {
            running: true,
            label: format!("{label} · {account_label}"),
            done: idx,
            total,
            ..SyncStatus::default()
        }));

        let (detected_platform, game_ids) = match get_recent_game_ids(&puuid, max_pages).await {
            Ok(res) => res,
            Err(err) => {
                failed_accounts += 1;
                last_err = format!("{account_label}: {err}");
                continue;
            }
        };
        let platform_id = if !detected_platform.is_empty() {
            detected_platform
        } else {
            fallback_platform
        };
        if platform_id.is_empty() || game_ids.is_empty() {
            continue;
        }

        let known_set: HashSet<i64> = match client
            .known_ids(&KnownIdsRequest {
                platform_id: platform_id.clone(),
                game_ids: game_ids.clone(),
            })
            .await
        {
            Ok(resp) => resp.known_game_ids.into_iter().collect(),
            Err(err) => {
                failed_accounts += 1;
                last_err = format!("{account_label}: {err}");
                continue;
            }
        };

        let new_ids: Vec<i64> = game_ids
            .into_iter()
            .filter(|id| !known_set.contains(id))
            .collect();
        let mut batch: Vec<MatchIngestPayload> = Vec::with_capacity(INGEST_BATCH_SIZE);
        for game_id in new_ids {
            if let Ok(payload) = get_match_ingest_payload(game_id, &platform_id).await {
                batch.push(payload);
                if batch.len() >= INGEST_BATCH_SIZE {
                    match flush_ingest(client, &mut batch, uploader.clone()).await {
                        Ok((ins, val, skp)) => {
                            total_inserted += ins;
                            total_valid += val;
                            total_skipped += skp;
                        }
                        Err(err) => {
                            failed_accounts += 1;
                            last_err = err;
                        }
                    }
                }
            }
        }
        if !batch.is_empty() {
            match flush_ingest(client, &mut batch, uploader.clone()).await {
                Ok((ins, val, skp)) => {
                    total_inserted += ins;
                    total_valid += val;
                    total_skipped += skp;
                }
                Err(err) => {
                    failed_accounts += 1;
                    last_err = err;
                }
            }
        }
    }

    if failed_accounts == total && total > 0 {
        return Err(if last_err.is_empty() {
            "同步失败，请确认 LOL 客户端已运行".to_string()
        } else {
            last_err
        });
    }
    let summary = if failed_accounts > 0 {
        format!(
            "同步完成：新增 {total_inserted} 局（有效内战 {total_valid}），跳过 {total_skipped}，失败 {failed_accounts} 项"
        )
    } else {
        format!(
            "同步完成：新增 {total_inserted} 局（有效内战 {total_valid}），跳过 {total_skipped}"
        )
    };
    Ok((summary, total_inserted))
}

async fn flush_ingest(
    client: &ServerClient,
    batch: &mut Vec<MatchIngestPayload>,
    uploaded_by: Option<String>,
) -> Result<(usize, usize, usize), String> {
    let resp = client
        .ingest_matches(&IngestRequest {
            matches: std::mem::take(batch),
            uploaded_by,
        })
        .await?;
    Ok((resp.inserted, resp.valid_custom, resp.skipped_existing))
}

fn resolve_with_cache(
    members: Vec<LobbyMemberQuery>,
    cached: Option<&RosterResponse>,
) -> (Vec<ResolvedLobbyMember>, i32) {
    let display_base = cached.map(|r| r.config.display_base).unwrap_or(1500);
    let mut by_puuid = HashMap::new();
    if let Some(roster) = cached {
        for player in &roster.players {
            for acc in &player.accounts {
                by_puuid.insert(acc.puuid.as_str(), player);
            }
        }
    }
    let list = members
        .into_iter()
        .map(|m| {
            let account_label = if m.tag_line.is_empty() {
                m.game_name.clone()
            } else {
                format!("{}#{}", m.game_name, m.tag_line)
            };
            if let Some(p) = by_puuid.get(m.puuid.as_str()) {
                ResolvedLobbyMember {
                    puuid: m.puuid,
                    player_id: Some(p.id.clone()),
                    display_name: p.display_name.clone(),
                    account_label,
                    is_roster_member: true,
                    score: p.rating.display_score,
                    mu: p.rating.mu,
                    sigma: p.rating.sigma,
                    confidence: p.rating.confidence,
                    games_count: p.rating.games_count,
                }
            } else {
                ResolvedLobbyMember {
                    puuid: m.puuid,
                    player_id: None,
                    display_name: account_label.clone(),
                    account_label,
                    is_roster_member: false,
                    score: display_base,
                    mu: DEFAULT_MU,
                    sigma: DEFAULT_SIGMA,
                    confidence: ConfidenceLevel::Provisional,
                    games_count: 0,
                }
            }
        })
        .collect();
    (list, display_base)
}

fn to_snapshot(s: &Summoner) -> SummonerSnapshot {
    SummonerSnapshot {
        puuid: s.puuid.clone(),
        game_name: s.game_name.clone(),
        tag_line: s.tag_line.clone(),
        display_name: s.display_name.clone(),
        summoner_level: s.summoner_level,
        profile_icon_id: s.profile_icon_id,
    }
}

fn is_end_of_game_phase(phase: &str) -> bool {
    matches!(phase, "WaitingForStats" | "PreEndOfGame" | "EndOfGame")
}

fn build_client(server_url: &str, token: &str) -> Option<ServerClient> {
    let trimmed_url = server_url.trim();
    let trimmed_token = token.trim();
    if trimmed_url.is_empty() || trimmed_token.is_empty() {
        return None;
    }
    ServerClient::new(trimmed_url, trimmed_token).ok()
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}
