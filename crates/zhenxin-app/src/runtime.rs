//! 后台 Tokio 运行时桥接层。
//!
//! 在独立 OS 线程上驱动 LCU 轮询（5 秒周期）、自动增量同步、全名单同步、
//! 实时自定义房间识别、服务端 REST API 调用与混合图标（LCU + Data Dragon）异步加载，
//! 通过 `mpsc` 通道向 GPUI UI 线程单向推送 `AppEvent`。

use crate::api::{ApiError, ServerClient};
use crate::config::{load_roster_cache, save_roster_cache, AppConfig, GithubMirrorPreset};
use crate::state::{
    AdminAuthStatus, AppCommand, AppEvent, FeedbackScope, FriendSnapshot, LcuStatus,
    RecordQueryKey, RegistrationUpdate, ReleaseInfo, RosterPublication, ServerStatus,
    SummonerSnapshot, SyncStatus, UpdatePhase, UpdateState,
};
use crate::updater::{self, UpdateCheckOutcome};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::time::{interval, MissedTickBehavior};
use zhenxin_core::{
    AuthRole, BindAccountRequest, CreatePlayerRequest, IngestRequest, IngestResponse,
    KnownIdsRequest, LobbyMemberQuery, LobbyRegistration, LobbyResolveRequest,
    LobbyResolveResponse, MatchIngestPayload, RosterResponse, UpdatePlayerRequest,
};
use zhenxin_lcu::{
    get_current_platform_id, get_current_summoner, get_custom_lobby_members, get_friends,
    get_match_ingest_payload, get_phase, get_recent_game_ids, get_summoner_by_name, AssetManager,
    Friend, GameAssetCatalog, Summoner,
};

const PENDING_HISTORY_NOTICE: &str = "已提交历史变更，待管理员试算并发布";
const POLL_INTERVAL_SECS: u64 = 5;
const INGEST_BATCH_SIZE: usize = 20;
const SELF_SYNC_PAGES: usize = 2;
const ROSTER_SYNC_PAGES: usize = 2;
const ICON_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

/// 后台运行时句柄，由主视图持有。
pub struct RuntimeHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<AppCommand>,
    event_rx: Receiver<AppEvent>,
    admin_verify_seq: Cell<u64>,
}

impl RuntimeHandle {
    /// 启动后台 Tokio 线程并立即执行初始连接检测。
    pub fn start(initial_cfg: AppConfig) -> Self {
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let cached_roster = load_roster_cache(&initial_cfg.server_url);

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
                            config_gen: 1,
                            scope: FeedbackScope::Global,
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

        Self {
            cmd_tx,
            event_rx,
            // 后台启动时先执行一次管理员校验，再消费 UI 命令。
            admin_verify_seq: Cell::new(1),
        }
    }

    /// 发送命令给后台运行时（非阻塞）。
    pub fn send(&self, cmd: AppCommand) {
        let reverifies_admin = matches!(
            &cmd,
            AppCommand::ReloadConfig { .. }
                | AppCommand::TestServerConnection
                | AppCommand::VerifyAdminKey
        );
        if self.cmd_tx.send(cmd).is_ok() && reverifies_admin {
            self.admin_verify_seq
                .set(self.admin_verify_seq.get().wrapping_add(1).max(1));
        }
    }

    /// 尝试接收一条待处理的后台事件。
    pub fn try_recv(&self) -> Option<AppEvent> {
        while let Ok(event) = self.event_rx.try_recv() {
            match &event {
                AppEvent::AdminStatusUpdated { verify_seq, .. }
                | AppEvent::AdminActionFeedback { verify_seq, .. }
                    if *verify_seq != self.admin_verify_seq.get() => {}
                _ => return Some(event),
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateTaskKind {
    Checking,
    Downloading,
    Installing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncKind {
    SelfOnly,
    Roster,
}

enum InternalMsg {
    RosterFetched {
        config_gen: u64,
        req_id: u64,
        server_url: String,
        result: Result<RosterResponse, ApiError>,
    },
    RefreshRosterOnly {
        config_gen: u64,
    },
    InvalidatePublication {
        config_gen: u64,
        publication: RosterPublication,
        error: String,
    },
    LobbyChecked {
        config_gen: u64,
        req_id: u64,
        result: Result<Option<Vec<LobbyMemberQuery>>, String>,
    },
    LobbyScored {
        config_gen: u64,
        req_id: u64,
        publication: RosterPublication,
        result: Result<LobbyResolveResponse, String>,
    },
    RegistrationStatusFetched {
        config_gen: u64,
        generation: u64,
        id: String,
        result: Result<Option<LobbyRegistration>, String>,
    },
    ServerProbeFinished {
        config_gen: u64,
        probe_seq: u64,
        status: ServerStatus,
    },
    SyncFinished {
        config_gen: u64,
        kind: SyncKind,
        should_refresh_roster: bool,
        ok: bool,
        is_server_conn_err: bool,
    },
    UpdateCheckFinished {
        task_id: u64,
        mirror_gen: u64,
        result: Result<UpdateCheckOutcome, String>,
    },
    UpdateDownloadFinished {
        task_id: u64,
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
        result: Result<updater::VerifiedInstaller, String>,
    },
    AutoCheckUpdateTimer,
    IconFinished {
        icon_gen: u64,
        key: String,
        ok: bool,
    },
    AdminVerifyFinished {
        config_gen: u64,
        verify_seq: u64,
        status: AdminAuthStatus,
    },
    AdminAuthRevoked {
        config_gen: u64,
        verify_seq: u64,
        reason: String,
    },
    EnrollTaskFinished {
        config_gen: u64,
        puuid: String,
        scope: FeedbackScope,
        ok: bool,
        pending_review: bool,
        message: String,
    },
}

struct WorkerState {
    config_gen: u64,
    server_probe_seq: u64,
    server_probe_in_flight: bool,
    server_connected: bool,
    next_reconnect_probe_at: Option<Instant>,
    reconnect_probe_backoff_secs: u64,
    admin_verify_seq: u64,
    icon_gen: u64,
    server_url: String,
    token: String,
    admin_token: String,
    auto_sync: bool,
    uploader_name: String,
    client: Option<ServerClient>,
    admin_client: Option<ServerClient>,
    admin_verified: bool,
    assets: AssetManager,
    event_tx: Sender<AppEvent>,
    internal_tx: tokio_mpsc::UnboundedSender<InternalMsg>,
    cached_roster: Option<RosterResponse>,
    online_publication: Option<RosterPublication>,
    enroll_in_flight: HashSet<String>,
    lcu: LcuStatus,
    last_puuid: Option<String>,
    last_phase: String,
    roster_req_id: u64,
    lobby_req_id: u64,
    last_lobby_check_id: u64,
    custom_lobby_observed: bool,
    lobby_scoring: Option<(u64, RosterPublication, Vec<LobbyMemberQuery>)>,
    registration_watch: Option<(u64, String)>,
    registration_poll_in_flight: bool,
    sync_busy: bool,
    pending_self_sync: bool,
    sync_retry_budget: u8,
    auto_check_update: bool,
    github_mirror: GithubMirrorPreset,
    github_mirror_custom_url: String,
    mirror_config_gen: u64,
    update_busy: bool,
    update_kind: Option<UpdateTaskKind>,
    update_manual_promoted: bool,
    update_task_id: u64,
    update_task_mirror_gen: u64,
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
        let token = cfg.api_token.trim().to_string();
        let admin_token = cfg.admin_token.trim().to_string();
        let effective_token = if token.is_empty() {
            admin_token.as_str()
        } else {
            token.as_str()
        };
        let client = build_client(&cfg.server_url, effective_token);
        let admin_client = build_client(&cfg.server_url, &admin_token);
        Self {
            config_gen: 1,
            server_probe_seq: 0,
            server_probe_in_flight: false,
            server_connected: false,
            next_reconnect_probe_at: None,
            reconnect_probe_backoff_secs: 5,
            admin_verify_seq: 0,
            icon_gen: 0,
            server_url: cfg.normalized_server_url(),
            token,
            admin_token,
            auto_sync: cfg.auto_sync,
            uploader_name: cfg.uploader_name.trim().to_string(),
            client,
            admin_client,
            admin_verified: false,
            assets: AssetManager::new(),
            event_tx,
            internal_tx,
            cached_roster,
            online_publication: None,
            enroll_in_flight: HashSet::new(),
            lcu: LcuStatus::default(),
            last_puuid: None,
            last_phase: String::new(),
            roster_req_id: 0,
            lobby_req_id: 0,
            last_lobby_check_id: 0,
            custom_lobby_observed: false,
            lobby_scoring: None,
            registration_watch: None,
            registration_poll_in_flight: false,
            sync_busy: false,
            pending_self_sync: false,
            sync_retry_budget: 0,
            auto_check_update: cfg.auto_check_update,
            github_mirror: cfg.github_mirror,
            github_mirror_custom_url: cfg.github_mirror_custom_url.trim().to_string(),
            mirror_config_gen: 1,
            update_busy: false,
            update_kind: None,
            update_manual_promoted: false,
            update_task_id: 0,
            update_task_mirror_gen: 0,
            icon_in_flight: HashSet::new(),
            icon_done: HashSet::new(),
            icon_failed_at: HashMap::new(),
        }
    }

    fn emit(&self, ev: AppEvent) {
        let _ = self.event_tx.send(ev);
    }

    fn emit_feedback(&self, scope: FeedbackScope, ok: bool, message: impl Into<String>) {
        self.emit(AppEvent::ActionFeedback {
            config_gen: self.config_gen,
            scope,
            ok,
            message: message.into(),
        });
    }

    fn is_configured(&self) -> bool {
        !self.server_url.is_empty() && (!self.token.is_empty() || !self.admin_token.is_empty())
    }

    fn can_balance(
        &self,
        publication: &RosterPublication,
        run_id: &str,
        roster_revision: i64,
    ) -> bool {
        self.server_connected
            && self.online_publication.as_ref() == Some(publication)
            && publication.run_id == run_id
            && publication.roster_revision == roster_revision
    }

    fn require_verified_admin(&self, scope: FeedbackScope) -> Option<ServerClient> {
        if !self.admin_verified {
            self.emit_feedback(
                scope,
                false,
                "管理员密钥未通过服务端校验或已失效，请在设置中重新校验",
            );
            return None;
        }
        let Some(client) = self.admin_client.clone() else {
            self.emit_feedback(
                scope,
                false,
                "请先在设置中配置并通过服务端校验的管理员服务器密钥",
            );
            return None;
        };
        Some(client)
    }

    fn current_uploader(&self) -> Option<String> {
        if !self.uploader_name.is_empty() {
            Some(self.uploader_name.clone())
        } else {
            self.lcu.summoner.as_ref().map(|s| s.full_name())
        }
    }

    fn spawn_test_server(&mut self) {
        let config_gen = self.config_gen;
        self.server_probe_seq = self.server_probe_seq.wrapping_add(1).max(1);
        let probe_seq = self.server_probe_seq;
        let Some(client) = self.client.clone() else {
            self.server_connected = false;
            self.server_probe_in_flight = false;
            self.next_reconnect_probe_at = None;
            self.emit(AppEvent::ServerStatusUpdated {
                config_gen,
                probe_seq,
                status: ServerStatus {
                    connected: false,
                    checking: false,
                    error: Some("未配置服务端地址或访问令牌".to_string()),
                    last_checked_at: Some(now_secs()),
                    ..ServerStatus::default()
                },
            });
            return;
        };
        self.server_probe_in_flight = true;
        self.next_reconnect_probe_at = None;
        self.emit(AppEvent::ServerStatusUpdated {
            config_gen,
            probe_seq,
            status: ServerStatus {
                connected: self.server_connected,
                checking: true,
                ..ServerStatus::default()
            },
        });
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let status = match client.whoami().await {
                Ok(resp) => ServerStatus {
                    connected: true,
                    checking: false,
                    role: Some(resp.role),
                    version: Some(resp.version),
                    error: None,
                    last_checked_at: Some(now_secs()),
                },
                Err(err) => ServerStatus {
                    connected: false,
                    checking: false,
                    role: None,
                    version: None,
                    error: Some(err.message),
                    last_checked_at: Some(now_secs()),
                },
            };
            let _ = itx.send(InternalMsg::ServerProbeFinished {
                config_gen,
                probe_seq,
                status,
            });
        });
    }

    fn schedule_reconnect_probe(&mut self, now: Instant) {
        let wait = Duration::from_secs(self.reconnect_probe_backoff_secs.clamp(5, 60));
        self.next_reconnect_probe_at = Some(now + wait);
        self.reconnect_probe_backoff_secs =
            self.reconnect_probe_backoff_secs.saturating_mul(2).min(60);
    }

    fn should_trigger_reconnect_probe(&self, now: Instant) -> bool {
        self.pending_self_sync
            && !self.server_connected
            && !self.server_probe_in_flight
            && self.auto_sync
            && self.lcu.connected
            && self.is_configured()
            && self.next_reconnect_probe_at.is_some_and(|t| now >= t)
    }

    fn maybe_schedule_reconnect_probe(&mut self, now: Instant) {
        if self.should_trigger_reconnect_probe(now) {
            self.next_reconnect_probe_at = None;
            self.spawn_test_server();
        }
    }

    fn maybe_trigger_pending_self_sync(&mut self) {
        if self.server_connected
            && self.pending_self_sync
            && self.sync_retry_budget > 0
            && self.auto_sync
            && self.lcu.connected
            && self.is_configured()
            && !self.sync_busy
        {
            self.pending_self_sync = false;
            self.sync_retry_budget = self.sync_retry_budget.saturating_sub(1);
            self.spawn_sync_self();
        }
    }

    fn spawn_verify_admin(&mut self) {
        let config_gen = self.config_gen;
        self.admin_verify_seq = self.admin_verify_seq.wrapping_add(1).max(1);
        let verify_seq = self.admin_verify_seq;
        self.admin_verified = false;
        if self.admin_token.is_empty() {
            self.emit(AppEvent::AdminStatusUpdated {
                config_gen,
                verify_seq,
                status: AdminAuthStatus {
                    configured: false,
                    verified: false,
                    checking: false,
                    error: None,
                },
            });
            return;
        }
        let Some(client) = self.admin_client.clone() else {
            self.emit(AppEvent::AdminStatusUpdated {
                config_gen,
                verify_seq,
                status: AdminAuthStatus {
                    configured: true,
                    verified: false,
                    checking: false,
                    error: Some("请先填写有效的服务端地址".to_string()),
                },
            });
            return;
        };
        self.emit(AppEvent::AdminStatusUpdated {
            config_gen,
            verify_seq,
            status: AdminAuthStatus {
                configured: true,
                verified: false,
                checking: true,
                error: None,
            },
        });
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let status = match client.whoami().await {
                Ok(resp) if resp.role == AuthRole::Admin => AdminAuthStatus {
                    configured: true,
                    verified: true,
                    checking: false,
                    error: None,
                },
                Ok(_) => AdminAuthStatus {
                    configured: true,
                    verified: false,
                    checking: false,
                    error: Some("该密钥为普通成员令牌，非管理员服务器密钥".to_string()),
                },
                Err(err) => AdminAuthStatus {
                    configured: true,
                    verified: false,
                    checking: false,
                    error: Some(err.message),
                },
            };
            let _ = itx.send(InternalMsg::AdminVerifyFinished {
                config_gen,
                verify_seq,
                status,
            });
        });
    }

    fn spawn_refresh_roster(&mut self) {
        self.roster_req_id = self.roster_req_id.wrapping_add(1);
        let req_id = self.roster_req_id;
        let config_gen = self.config_gen;
        let server_url = self.server_url.clone();
        let Some(client) = self.client.clone() else {
            self.online_publication = None;
            if let Some(cache) = self.cached_roster.clone() {
                self.emit(AppEvent::RosterUpdated {
                    config_gen,
                    roster: cache,
                    from_offline_cache: true,
                });
            } else {
                self.emit(AppEvent::RosterError {
                    config_gen,
                    error: "未配置服务端地址或访问令牌".to_string(),
                });
            }
            return;
        };
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = client.get_roster().await;
            let _ = itx.send(InternalMsg::RosterFetched {
                config_gen,
                req_id,
                server_url,
                result,
            });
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
            if prev_puuid.is_some() {
                self.clear_live_lobby();
            }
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
        if switched_account || (prev_phase == "Lobby" && phase != "Lobby") {
            self.clear_live_lobby();
        }
        self.emit(AppEvent::LcuUpdated(self.lcu.clone()));
        if phase == "Lobby" {
            self.spawn_resolve_lobby();
        }

        if connected_changed || switched_account {
            self.spawn_load_friends();
        }
        if connected_changed {
            self.spawn_load_asset_catalog();
        }

        if self.auto_sync
            && self.is_configured()
            && !self.sync_busy
            && (connected_changed || switched_account || ended_game)
        {
            self.spawn_sync_self();
        }
    }

    fn spawn_load_friends(&self) {
        let puuid = self
            .lcu
            .summoner
            .as_ref()
            .map(|s| s.puuid.clone())
            .unwrap_or_default();
        let platform_id = self.lcu.platform_id.clone();
        if !self.lcu.connected || puuid.is_empty() {
            self.emit(AppEvent::FriendsLoaded {
                puuid,
                platform_id,
                result: Ok(Vec::new()),
            });
            return;
        }
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let plat_copy = platform_id.clone();
            let res = get_friends()
                .await
                .map(|list| {
                    list.into_iter()
                        .map(|f| to_friend_snapshot(f, &plat_copy))
                        .collect()
                })
                .map_err(|e| format!("读取 LOL 好友列表失败: {e}"));
            let _ = tx.send(AppEvent::FriendsLoaded {
                puuid,
                platform_id,
                result: res,
            });
        });
    }

    fn spawn_enroll_task(&mut self, scope: FeedbackScope, req: CreatePlayerRequest) {
        let puuid = req.puuid.trim().to_string();
        let config_gen = self.config_gen;
        let fail = |message: &str| {
            self.emit(AppEvent::EnrollFinished {
                config_gen,
                puuid: puuid.clone(),
                scope,
                ok: false,
                pending_review: false,
                message: message.to_owned(),
            })
        };
        if puuid.is_empty() || req.platform_id.trim().is_empty() {
            return fail("缺少有效 PUUID 或大区，无法加入名单");
        }
        let Some(client) = self.client.clone() else {
            return fail("请先配置服务端地址与访问令牌");
        };
        if !self.enroll_in_flight.insert(puuid.clone()) {
            return;
        }
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let name = &req.display_name;
            let (ok, pending_review, message) = match client.create_player(&req).await {
                Ok(profile) if profile.pending_review => {
                    (true, true, PENDING_HISTORY_NOTICE.into())
                }
                Ok(_) => (true, false, format!("已将「{name}」加入名单")),
                Err(err) if err.is_conflict() => {
                    // 409 也可能是其他冲突；仅在名单或待发布列表中确有相同账号时转为对应提示。
                    match client.get_roster().await {
                        Ok(roster)
                            if roster
                                .players
                                .iter()
                                .any(|p| p.accounts.iter().any(|a| a.puuid == puuid)) =>
                        {
                            (true, false, format!("「{name}」已在名单中"))
                        }
                        Ok(roster) if roster.pending_puuids.iter().any(|p| p == &puuid) => (
                            true,
                            true,
                            "该账号已提交加入名单，正在等待管理员试算并发布".into(),
                        ),
                        _ => (false, false, err.message),
                    }
                }
                Err(err) => (false, false, err.message),
            };
            let _ = itx.send(InternalMsg::EnrollTaskFinished {
                config_gen,
                puuid,
                scope,
                ok,
                pending_review,
                message,
            });
        });
    }

    fn on_enroll_finished(
        &mut self,
        puuid: String,
        scope: FeedbackScope,
        ok: bool,
        pending_review: bool,
        message: String,
    ) {
        self.enroll_in_flight.remove(&puuid);
        self.emit(AppEvent::EnrollFinished {
            config_gen: self.config_gen,
            puuid,
            scope,
            ok,
            pending_review,
            message,
        });
        if ok && !pending_review {
            self.spawn_refresh_roster();
        }
    }

    fn clear_live_lobby(&mut self) {
        self.lobby_req_id = self.lobby_req_id.wrapping_add(1).max(1);
        self.last_lobby_check_id = self.lobby_req_id;
        self.custom_lobby_observed = false;
        self.lobby_scoring = None;
        self.emit(AppEvent::LobbyResolved {
            config_gen: self.config_gen,
            req_id: self.lobby_req_id,
            publication: None,
            result: Ok(None),
        });
    }

    fn spawn_resolve_lobby(&mut self) {
        if !self.lcu.connected || self.lcu.phase != "Lobby" {
            self.clear_live_lobby();
            return;
        }
        self.lobby_req_id = self.lobby_req_id.wrapping_add(1).max(1);
        let config_gen = self.config_gen;
        let req_id = self.lobby_req_id;
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = get_custom_lobby_members().await;
            let _ = itx.send(InternalMsg::LobbyChecked {
                config_gen,
                req_id,
                result: result.map_err(|e| e.to_string()),
            });
        });
    }

    fn watch_registration(&mut self, generation: u64, id: Option<String>) {
        let next = id.map(|id| (generation, id));
        if next != self.registration_watch {
            self.registration_watch = next;
            self.registration_poll_in_flight = false;
            self.poll_registration_status();
        }
    }

    fn poll_registration_status(&mut self) {
        if self.registration_poll_in_flight
            || !self.custom_lobby_observed
            || !self.lcu.connected
            || self.lcu.phase != "Lobby"
        {
            return;
        }
        let (Some(client), Some((generation, id))) =
            (self.client.clone(), self.registration_watch.clone())
        else {
            return;
        };
        self.registration_poll_in_flight = true;
        let config_gen = self.config_gen;
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = client
                .registration_status(&id)
                .await
                .map_err(|err| err.message);
            let _ = itx.send(InternalMsg::RegistrationStatusFetched {
                config_gen,
                generation,
                id,
                result,
            });
        });
    }

    fn on_registration_status_fetched(
        &mut self,
        generation: u64,
        id: String,
        result: Result<Option<LobbyRegistration>, String>,
    ) {
        if !self
            .registration_watch
            .as_ref()
            .is_some_and(|(seq, target)| *seq == generation && *target == id)
        {
            return;
        }
        self.registration_poll_in_flight = false;
        // 已离开房间时不更新 UI，回到自定义房间后重新查询。
        if !self.custom_lobby_observed || !self.lcu.connected || self.lcu.phase != "Lobby" {
            return;
        }
        self.emit(AppEvent::RegistrationStatusLoaded {
            config_gen: self.config_gen,
            generation,
            id,
            result,
        });
    }

    fn on_lobby_checked(
        &mut self,
        req_id: u64,
        result: Result<Option<Vec<LobbyMemberQuery>>, String>,
    ) {
        if req_id <= self.last_lobby_check_id {
            return;
        }
        self.last_lobby_check_id = req_id;
        let config_gen = self.config_gen;
        let mut members = match result {
            Ok(Some(members)) => members,
            other => {
                self.custom_lobby_observed = false;
                self.lobby_scoring = None;
                self.emit(AppEvent::LobbyResolved {
                    config_gen,
                    req_id,
                    publication: None,
                    result: other.map(|_| None),
                });
                return;
            }
        };
        self.custom_lobby_observed = true;
        self.poll_registration_status();
        members.sort_by(|a, b| a.puuid.cmp(&b.puuid));
        let publication = self.online_publication.clone();
        // 同阵容、同批次只保留一条在飞请求；否则旧回包即使迟到也不能覆盖新观察。
        if self
            .lobby_scoring
            .as_ref()
            .is_some_and(|(_, stamp, pending)| {
                Some(stamp) == publication.as_ref() && *pending == members
            })
        {
            return;
        }
        let puuids = sorted_puuids(&members);
        self.emit(AppEvent::LobbyObserved {
            config_gen,
            req_id,
            puuids: puuids.clone(),
        });
        self.lobby_scoring = None;
        let (Some(client), Some(publication)) = (self.client.clone(), publication) else {
            return;
        };
        self.lobby_scoring = Some((req_id, publication.clone(), members.clone()));
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = client
                .resolve_lobby(&LobbyResolveRequest { members })
                .await
                .map_err(|err| err.message)
                .and_then(|resolved| {
                    let mut ids: Vec<_> =
                        resolved.members.iter().map(|m| m.puuid.clone()).collect();
                    ids.sort_unstable();
                    (ids == puuids)
                        .then_some(resolved)
                        .ok_or_else(|| "服务端返回的成员与当前房间不符，请重新识别".into())
                });
            let _ = itx.send(InternalMsg::LobbyScored {
                config_gen,
                req_id,
                publication,
                result,
            });
        });
    }

    fn on_lobby_scored(
        &mut self,
        req_id: u64,
        publication: RosterPublication,
        result: Result<LobbyResolveResponse, String>,
    ) {
        if !self
            .lobby_scoring
            .as_ref()
            .is_some_and(|(id, _, _)| *id == req_id)
        {
            return;
        }
        self.lobby_scoring = None;
        if self.online_publication.as_ref() == Some(&publication) {
            self.emit(AppEvent::LobbyResolved {
                config_gen: self.config_gen,
                req_id,
                publication: Some(publication),
                result: result.map(Some),
            });
        }
    }

    fn invalidate_publication(&mut self, expected: &RosterPublication, error: String) {
        if self.online_publication.as_ref() == Some(expected) {
            self.online_publication = None;
            self.lobby_scoring = None;
            self.emit(AppEvent::RosterError {
                config_gen: self.config_gen,
                error,
            });
            self.spawn_refresh_roster();
        }
    }

    fn spawn_sync_self(&mut self) {
        if self.sync_busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit_feedback(
                FeedbackScope::Global,
                false,
                "请先在设置中配置服务端地址与访问令牌",
            );
            return;
        };
        let Some(me) = self.lcu.summoner.clone() else {
            self.emit_feedback(
                FeedbackScope::Global,
                false,
                "未检测到正在运行的 LOL 客户端",
            );
            return;
        };
        let accounts = vec![(
            me.puuid.clone(),
            self.lcu.platform_id.clone(),
            me.full_name(),
        )];
        self.start_sync(
            client,
            SyncKind::SelfOnly,
            accounts,
            "本人战绩",
            SELF_SYNC_PAGES,
        );
    }

    fn spawn_sync_roster(&mut self) {
        if self.sync_busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit_feedback(
                FeedbackScope::Roster,
                false,
                "请先在设置中配置服务端地址与访问令牌",
            );
            return;
        };
        let Some(roster) = self.cached_roster.clone() else {
            self.emit_feedback(FeedbackScope::Roster, false, "请先刷新名单后再同步全名单");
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
            self.emit_feedback(FeedbackScope::Roster, false, "名单中暂无可同步账号");
            return;
        }
        self.start_sync(
            client,
            SyncKind::Roster,
            accounts,
            "全名单",
            ROSTER_SYNC_PAGES,
        );
    }

    fn start_sync(
        &mut self,
        client: ServerClient,
        kind: SyncKind,
        accounts: Vec<(String, String, String)>,
        label: &'static str,
        max_pages: usize,
    ) {
        self.sync_busy = true;
        let config_gen = self.config_gen;
        let uploader = self.current_uploader();
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        let total = accounts.len();
        self.emit(AppEvent::SyncUpdated {
            config_gen,
            status: SyncStatus {
                running: true,
                label: label.to_string(),
                done: 0,
                total,
                ..SyncStatus::default()
            },
            inserted_matches: 0,
        });
        tokio::spawn(async move {
            let report = sync_accounts(
                config_gen, &client, accounts, label, max_pages, uploader, &tx,
            )
            .await;
            let mut status = SyncStatus {
                running: false,
                label: label.to_string(),
                done: total,
                total,
                last_sync_at: Some(now_secs()),
                ..SyncStatus::default()
            };
            let (should_refresh_roster, ok, is_server_conn_err) = if report.failed_accounts == 0 {
                status.last_summary = Some(report.summary.clone());
                let _ = tx.send(AppEvent::SyncUpdated {
                    config_gen,
                    status,
                    inserted_matches: report.inserted_or_updated,
                });
                let _ = tx.send(AppEvent::ActionFeedback {
                    config_gen,
                    scope: FeedbackScope::Global,
                    ok: true,
                    message: report.summary,
                });
                (report.inserted_or_updated > 0, true, false)
            } else {
                let err_msg = report
                    .last_error
                    .clone()
                    .unwrap_or_else(|| report.summary.clone());
                if report.inserted_or_updated > 0 {
                    status.last_summary = Some(report.summary);
                }
                status.last_error = Some(err_msg.clone());
                status.last_error_is_server_conn = report.has_retryable_server_err;
                let _ = tx.send(AppEvent::SyncUpdated {
                    config_gen,
                    status,
                    inserted_matches: report.inserted_or_updated,
                });
                let _ = tx.send(AppEvent::ActionFeedback {
                    config_gen,
                    scope: FeedbackScope::Global,
                    ok: false,
                    message: err_msg,
                });
                (
                    report.inserted_or_updated > 0,
                    false,
                    report.has_retryable_server_err,
                )
            };
            let _ = itx.send(InternalMsg::SyncFinished {
                config_gen,
                kind,
                should_refresh_roster,
                ok,
                is_server_conn_err,
            });
        });
    }

    fn spawn_load_asset_catalog(&self) {
        let assets = self.assets.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Some(cached) = assets.load_cached_catalog().await {
                send_catalog(&tx, cached);
            }
            match assets.load_catalog().await {
                Ok(catalog) => send_catalog(&tx, catalog),
                Err(err) => tracing::warn!("加载游戏资源目录失败: {err}"),
            }
        });
    }

    fn spawn_check_update(&mut self, manual: bool) {
        if self.update_busy {
            if manual && self.update_kind == Some(UpdateTaskKind::Checking) {
                if self.update_task_mirror_gen == self.mirror_config_gen {
                    self.update_manual_promoted = true;
                    self.emit(AppEvent::UpdateStateChanged(UpdateState {
                        phase: UpdatePhase::Checking,
                        message: Some("正在检查 GitHub Release 最新版本...".to_string()),
                        ..UpdateState::default()
                    }));
                    return;
                }
                // 加速配置已变化：废弃旧检查任务，改用最新配置重新检查。
            } else {
                return;
            }
        }
        self.update_busy = true;
        self.update_kind = Some(UpdateTaskKind::Checking);
        self.update_manual_promoted = manual;
        self.update_task_id = self.update_task_id.wrapping_add(1).max(1);
        self.update_task_mirror_gen = self.mirror_config_gen;
        let task_id = self.update_task_id;
        let mirror_gen = self.mirror_config_gen;
        let preset = self.github_mirror;
        let custom_url = self.github_mirror_custom_url.clone();
        let itx = self.internal_tx.clone();
        if manual {
            self.emit(AppEvent::UpdateStateChanged(UpdateState {
                phase: UpdatePhase::Checking,
                message: Some("正在检查 GitHub Release 最新版本...".to_string()),
                ..UpdateState::default()
            }));
        }
        tokio::spawn(async move {
            let result = updater::check_latest_release(preset, &custom_url).await;
            let _ = itx.send(InternalMsg::UpdateCheckFinished {
                task_id,
                mirror_gen,
                result,
            });
        });
    }

    fn spawn_install_update(&mut self, release: ReleaseInfo) {
        if self.update_busy {
            return;
        }
        if !release.official_verified {
            self.emit(AppEvent::UpdateStateChanged(UpdateState {
                phase: UpdatePhase::Available,
                release: Some(release),
                error: Some(
                    "该版本尚未通过官方 GitHub API 与 .sha256 校验资产核验，请前往 GitHub Release 手动下载"
                        .to_string(),
                ),
                last_checked_at: Some(now_secs()),
                ..UpdateState::default()
            }));
            return;
        }
        self.update_busy = true;
        self.update_kind = Some(UpdateTaskKind::Downloading);
        self.update_manual_promoted = true;
        self.update_task_id = self.update_task_id.wrapping_add(1).max(1);
        let task_id = self.update_task_id;
        let preset = self.github_mirror;
        let custom_url = self.github_mirror_custom_url.clone();
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        let last_done = Arc::new(AtomicU64::new(0));
        let last_total = Arc::new(AtomicU64::new(release.installer_size.unwrap_or(0)));
        self.emit(AppEvent::UpdateStateChanged(UpdateState {
            phase: UpdatePhase::Downloading,
            release: Some(release.clone()),
            total_bytes: release.installer_size,
            message: Some("正在校验官方摘要并下载安装包...".to_string()),
            last_checked_at: Some(now_secs()),
            ..UpdateState::default()
        }));
        tokio::spawn(async move {
            let progress_tx = tx.clone();
            let progress_release = release.clone();
            let done_ref = Arc::clone(&last_done);
            let total_ref = Arc::clone(&last_total);
            let result = updater::download_and_verify_installer(
                &release,
                preset,
                &custom_url,
                move |downloaded, total| {
                    done_ref.store(downloaded, Ordering::Relaxed);
                    total_ref.store(total.unwrap_or(0), Ordering::Relaxed);
                    let _ = progress_tx.send(AppEvent::UpdateStateChanged(UpdateState {
                        phase: UpdatePhase::Downloading,
                        release: Some(progress_release.clone()),
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                        message: Some(
                            "正在下载安装包（镜像失败将自动回退官方直连）...".to_string(),
                        ),
                        last_checked_at: Some(now_secs()),
                        ..UpdateState::default()
                    }));
                },
            )
            .await;
            let total_raw = last_total.load(Ordering::Relaxed);
            let _ = itx.send(InternalMsg::UpdateDownloadFinished {
                task_id,
                release,
                downloaded: last_done.load(Ordering::Relaxed),
                total: (total_raw > 0).then_some(total_raw),
                result,
            });
        });
    }

    fn spawn_icon(&mut self, icon_gen: u64, key: String) {
        if icon_gen != self.icon_gen {
            return;
        }
        if self.icon_done.contains(&key) || self.icon_in_flight.contains(&key) {
            return;
        }
        if let Some(failed_at) = self.icon_failed_at.get(&key) {
            if failed_at.elapsed() < ICON_RETRY_COOLDOWN {
                return;
            }
        }
        let Some((kind, rest)) = key.split_once(':') else {
            return;
        };
        let (mode, id) = if kind == "aug" {
            if let Some((m, raw_id)) = rest.split_once(':') {
                let Ok(id) = raw_id.parse::<i32>() else {
                    return;
                };
                (m.to_string(), id)
            } else {
                let Ok(id) = rest.parse::<i32>() else {
                    return;
                };
                (String::new(), id)
            }
        } else {
            let Ok(id) = rest.parse::<i32>() else {
                return;
            };
            (String::new(), id)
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
                "aug" => assets.get_augment_icon_for_mode(&mode, id).await,
                _ => {
                    let _ = itx.send(InternalMsg::IconFinished {
                        icon_gen,
                        key,
                        ok: false,
                    });
                    return;
                }
            };
            match result {
                Ok(bytes) => {
                    let decodable =
                        image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                            .is_ok();
                    if decodable {
                        let _ = tx.send(AppEvent::IconLoaded {
                            icon_gen,
                            key: key.clone(),
                            bytes,
                        });
                        let _ = itx.send(InternalMsg::IconFinished {
                            icon_gen,
                            key,
                            ok: true,
                        });
                    } else {
                        let _ = itx.send(InternalMsg::IconFinished {
                            icon_gen,
                            key,
                            ok: false,
                        });
                    }
                }
                Err(_) => {
                    let _ = itx.send(InternalMsg::IconFinished {
                        icon_gen,
                        key,
                        ok: false,
                    });
                }
            }
        });
    }

    fn handle_command(&mut self, cmd: AppCommand) {
        match cmd {
            AppCommand::ReloadConfig {
                config_gen,
                server_url,
                token,
                admin_token,
                auto_sync,
                uploader_name,
            } => {
                let next_url = server_url.trim().trim_end_matches('/').to_string();
                let next_token = token.trim().to_string();
                let next_admin = admin_token.trim().to_string();
                let endpoint_changed = self.server_url != next_url
                    || self.token != next_token
                    || self.admin_token != next_admin;
                self.config_gen = config_gen;
                self.admin_verified = false;
                self.server_url = next_url;
                self.token = next_token;
                self.admin_token = next_admin;
                self.auto_sync = auto_sync;
                self.uploader_name = uploader_name.trim().to_string();
                if endpoint_changed {
                    self.cached_roster = load_roster_cache(&self.server_url);
                    self.online_publication = None;
                    self.lobby_scoring = None;
                    self.registration_watch = None;
                    self.registration_poll_in_flight = false;
                    self.server_connected = false;
                    self.server_probe_in_flight = false;
                    self.next_reconnect_probe_at = None;
                    self.reconnect_probe_backoff_secs = 5;
                    self.pending_self_sync =
                        self.auto_sync && self.lcu.connected && self.is_configured();
                    self.sync_retry_budget = 1;
                    self.enroll_in_flight.clear();
                }
                let effective_token = if self.token.is_empty() {
                    self.admin_token.as_str()
                } else {
                    self.token.as_str()
                };
                self.client = build_client(&self.server_url, effective_token);
                self.admin_client = build_client(&self.server_url, &self.admin_token);
                self.spawn_test_server();
                self.spawn_verify_admin();
                self.spawn_refresh_roster();
            }
            AppCommand::UpdateSyncPreferences {
                auto_sync,
                uploader_name,
            } => {
                let turned_on = !self.auto_sync && auto_sync;
                self.auto_sync = auto_sync;
                self.uploader_name = uploader_name.trim().to_string();
                if turned_on {
                    self.maybe_trigger_pending_self_sync();
                }
            }
            AppCommand::TestServerConnection => {
                self.spawn_test_server();
                self.spawn_verify_admin();
            }
            AppCommand::VerifyAdminKey => self.spawn_verify_admin(),
            AppCommand::RefreshRoster => self.spawn_refresh_roster(),
            AppCommand::SyncSelfMatches => self.spawn_sync_self(),
            AppCommand::SyncRosterMatches => self.spawn_sync_roster(),
            AppCommand::LoadFriends => self.spawn_load_friends(),
            AppCommand::LoadPlayerRecord {
                config_gen,
                req_id,
                id,
                champion_id,
                page,
                page_size,
                rated_only,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                let query = RecordQueryKey {
                    player_id: id.clone(),
                    champion_id,
                    page,
                    page_size,
                    rated_only,
                };
                let Some(client) = self.client.clone() else {
                    self.emit(AppEvent::RecordLoaded {
                        config_gen,
                        req_id,
                        query,
                        result: Box::new(Err("请先配置服务端地址与访问令牌".to_string())),
                    });
                    return;
                };
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = client
                        .get_player_record(&id, champion_id, page, page_size, rated_only)
                        .await
                        .map_err(|e| e.message);
                    let _ = tx.send(AppEvent::RecordLoaded {
                        config_gen,
                        req_id,
                        query,
                        result: Box::new(res),
                    });
                });
            }
            AppCommand::LoadMatchDetail {
                config_gen,
                req_id,
                platform_id,
                game_id,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                let Some(client) = self.client.clone() else {
                    self.emit(AppEvent::MatchDetailLoaded {
                        config_gen,
                        req_id,
                        platform_id,
                        game_id,
                        result: Box::new(Err("请先配置服务端地址与访问令牌".to_string())),
                    });
                    return;
                };
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = client
                        .get_match_detail(&platform_id, game_id)
                        .await
                        .map_err(|e| e.message);
                    let _ = tx.send(AppEvent::MatchDetailLoaded {
                        config_gen,
                        req_id,
                        platform_id,
                        game_id,
                        result: Box::new(res),
                    });
                });
            }
            AppCommand::ResolveLiveLobby => self.spawn_resolve_lobby(),
            AppCommand::WatchRegistration {
                config_gen,
                generation,
                id,
            } => {
                if config_gen == self.config_gen {
                    self.watch_registration(generation, id);
                }
            }
            AppCommand::BalanceLobby {
                req_id,
                live,
                publication,
                request,
            } => {
                let config_gen = self.config_gen;
                if !self.can_balance(&publication, &request.run_id, request.roster_revision) {
                    self.emit(AppEvent::BalanceFinished {
                        config_gen,
                        req_id,
                        publication,
                        result: Err("名单批次未核实，请联网刷新名单后重新分组".into()),
                    });
                    return;
                }
                let client = self.client.clone();
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let client = client.ok_or("离线时无法计算分队")?;
                        let expected = live.then(|| sorted_puuids(&request.members));
                        if let Some(ids) = &expected {
                            check_live_members(ids).await?;
                        }
                        let invalidate = |err: &ApiError| {
                            let _ = itx.send(InternalMsg::InvalidatePublication {
                                config_gen,
                                publication: publication.clone(),
                                error: err.message.clone(),
                            });
                        };
                        let response = request_balance(&client, &request, &publication)
                            .await
                            .map_err(|err| {
                                if err.is_conflict() {
                                    invalidate(&err);
                                }
                                err.message
                            })?;
                        if let Some(ids) = &expected {
                            check_live_members(ids).await?;
                        }
                        Ok(response)
                    }
                    .await;
                    let _ = tx.send(AppEvent::BalanceFinished {
                        config_gen,
                        req_id,
                        publication,
                        result,
                    });
                });
            }
            AppCommand::RegisterLobby { req_id, request } => {
                let config_gen = self.config_gen;
                let client = self.client.clone();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let client = client.ok_or("请先连接服务端")?;
                        if !get_current_platform_id()
                            .await
                            .map_err(|e| e.to_string())?
                            .eq_ignore_ascii_case(&request.platform_id)
                        {
                            return Err("大区已变更，请刷新房间后重新登记".into());
                        }
                        check_live_members(&request.puuids).await?;
                        let registration = client
                            .register_lobby(&request)
                            .await
                            .map_err(|e| e.message)?;
                        // 保留已提交的登记 ID；若期间换人或退出，不把它显示为当前阵容的登记。
                        let lineup_verified = check_live_members(&request.puuids).await.is_ok();
                        Ok(RegistrationUpdate::Registered {
                            registration,
                            lineup_verified,
                        })
                    }
                    .await;
                    let _ = tx.send(AppEvent::RegistrationFinished {
                        config_gen,
                        req_id,
                        result,
                    });
                });
            }
            AppCommand::CancelRegistration { req_id, id } => {
                let config_gen = self.config_gen;
                let client = self.client.clone();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = match client {
                        Some(client) => match client.cancel_registration(&id).await {
                            Ok(()) => Ok(RegistrationUpdate::Cancelled),
                            Err(err) if err.status == Some(404) => Ok(RegistrationUpdate::Status {
                                id,
                                registration: None,
                            }),
                            Err(err) if err.is_conflict() => {
                                match client.registration_status(&id).await {
                                    Ok(registration) => {
                                        Ok(RegistrationUpdate::Status { id, registration })
                                    }
                                    Err(err) => Ok(RegistrationUpdate::NoLongerOpen(err.message)),
                                }
                            }
                            Err(err) => Err(err.message),
                        },
                        None => Err("请先连接服务端".into()),
                    };
                    let _ = tx.send(AppEvent::RegistrationFinished {
                        config_gen,
                        req_id,
                        result,
                    });
                });
            }
            AppCommand::CreatePlayer {
                scope,
                display_name,
                note,
                puuid,
                platform_id,
                game_name,
                tag_line,
            } => {
                self.spawn_enroll_task(
                    scope,
                    CreatePlayerRequest {
                        display_name,
                        note,
                        puuid,
                        platform_id,
                        game_name,
                        tag_line,
                    },
                );
            }
            AppCommand::UpdatePlayer {
                player_id,
                display_name,
                note,
            } => {
                let scope = FeedbackScope::Admin;
                let Some(client) = self.require_verified_admin(scope) else {
                    return;
                };
                let config_gen = self.config_gen;
                let verify_seq = self.admin_verify_seq;
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                let req = UpdatePlayerRequest { display_name, note };
                tokio::spawn(async move {
                    match client.update_player(&player_id, &req).await {
                        Ok(_) => {
                            let _ = tx.send(AppEvent::AdminActionFeedback {
                                config_gen,
                                verify_seq,
                                ok: true,
                                message: "已更新玩家信息".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly { config_gen });
                        }
                        Err(err) => {
                            notify_admin_err(&tx, &itx, config_gen, verify_seq, err);
                        }
                    }
                });
            }
            AppCommand::DeletePlayer {
                player_id,
                display_name,
            } => {
                let scope = FeedbackScope::Admin;
                let Some(client) = self.require_verified_admin(scope) else {
                    return;
                };
                let config_gen = self.config_gen;
                let verify_seq = self.admin_verify_seq;
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.delete_player(&player_id).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::AdminActionFeedback {
                                config_gen,
                                verify_seq,
                                ok: true,
                                message: format!(
                                    "已提交删除「{display_name}」的请求，历史变动需审核发布"
                                ),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly { config_gen });
                        }
                        Err(err) => {
                            notify_admin_err(&tx, &itx, config_gen, verify_seq, err);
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
                let scope = FeedbackScope::Admin;
                let Some(client) = self.require_verified_admin(scope) else {
                    return;
                };
                let config_gen = self.config_gen;
                let verify_seq = self.admin_verify_seq;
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
                        Ok(profile) => {
                            let _ = tx.send(AppEvent::AdminActionFeedback {
                                config_gen,
                                verify_seq,
                                ok: true,
                                message: if profile.pending_review {
                                    PENDING_HISTORY_NOTICE
                                } else {
                                    "账号已绑定"
                                }
                                .into(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly { config_gen });
                        }
                        Err(err) => {
                            notify_admin_err(&tx, &itx, config_gen, verify_seq, err);
                        }
                    }
                });
            }
            AppCommand::UnbindAccount { puuid, player_id } => {
                let scope = FeedbackScope::Admin;
                let Some(client) = self.require_verified_admin(scope) else {
                    return;
                };
                let config_gen = self.config_gen;
                let verify_seq = self.admin_verify_seq;
                let tx = self.event_tx.clone();
                let itx = self.internal_tx.clone();
                tokio::spawn(async move {
                    match client.unbind_account(&puuid, &player_id).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::AdminActionFeedback {
                                config_gen,
                                verify_seq,
                                ok: true,
                                message: "已提交解绑，历史变动需审核发布".to_string(),
                            });
                            let _ = itx.send(InternalMsg::RefreshRosterOnly { config_gen });
                        }
                        Err(err) => {
                            notify_admin_err(&tx, &itx, config_gen, verify_seq, err);
                        }
                    }
                });
            }
            AppCommand::LookupSummonerByName { target, seq, query } => {
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let q_copy = query.clone();
                    let res = get_summoner_by_name(&query)
                        .await
                        .map(|s| to_snapshot(&s))
                        .map_err(|e| format!("LCU 查找召唤师失败: {e}"));
                    let _ = tx.send(AppEvent::SummonerLookedUp {
                        target,
                        seq,
                        query: q_copy,
                        result: res,
                    });
                });
            }
            AppCommand::AdminV2(req) => {
                let client = self.require_verified_admin(FeedbackScope::Admin);
                let tx = self.event_tx.clone();
                let config_gen = self.config_gen;
                tokio::spawn(async move {
                    let resp = crate::admin_v2::execute(client, config_gen, req).await;
                    let _ = tx.send(AppEvent::AdminV2(resp));
                });
            }
            AppCommand::RequestIcon { icon_gen, key } => self.spawn_icon(icon_gen, key),
            AppCommand::RetryIcons { icon_gen, keys } => {
                if icon_gen != self.icon_gen {
                    return;
                }
                for key in keys {
                    self.icon_failed_at.remove(&key);
                    self.spawn_icon(icon_gen, key);
                }
            }
            AppCommand::ClearIconCache { icon_gen } => {
                if icon_gen <= self.icon_gen {
                    return;
                }
                self.icon_gen = icon_gen;
                self.icon_in_flight.clear();
                self.icon_done.clear();
                self.icon_failed_at.clear();
                let assets = self.assets.clone();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    assets.clear_memory_cache().await;
                    match assets.load_catalog().await {
                        Ok(catalog) => send_catalog(&tx, catalog),
                        Err(err) => tracing::warn!("清理后重建游戏资源目录失败: {err}"),
                    }
                });
            }
            AppCommand::UpdateMirrorConfig {
                auto_check_update,
                github_mirror,
                github_mirror_custom_url,
            } => {
                let next_custom = github_mirror_custom_url.trim().to_string();
                if self.github_mirror != github_mirror
                    || self.github_mirror_custom_url != next_custom
                {
                    self.mirror_config_gen = self.mirror_config_gen.wrapping_add(1).max(1);
                }
                self.auto_check_update = auto_check_update;
                self.github_mirror = github_mirror;
                self.github_mirror_custom_url = next_custom;
            }
            AppCommand::CheckForUpdate { manual } => {
                self.spawn_check_update(manual);
            }
            AppCommand::StartUpdateInstall { release } => {
                self.spawn_install_update(release);
            }
            AppCommand::ReleaseUpdateLock { task_id } => {
                if self.update_task_id == task_id {
                    self.update_busy = false;
                    self.update_kind = None;
                    self.update_manual_promoted = false;
                }
            }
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

    state.spawn_load_asset_catalog();
    state.spawn_test_server();
    state.spawn_verify_admin();
    state.spawn_refresh_roster();
    if state.auto_check_update {
        let itx = state.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = itx.send(InternalMsg::AutoCheckUpdateTimer);
        });
    }
    state.poll_lcu().await;

    let mut tick = interval(Duration::from_secs(POLL_INTERVAL_SECS));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // 消费立即触发的首个 tick，避免启动瞬间重复轮询 LCU。
    tick.tick().await;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                state.poll_lcu().await;
                state.maybe_schedule_reconnect_probe(Instant::now());
            }
            Some(cmd) = cmd_rx.recv() => {
                state.handle_command(cmd);
            }
            Some(msg) = internal_rx.recv() => {
                match msg {
                    InternalMsg::RosterFetched {
                        config_gen,
                        req_id,
                        server_url,
                        result,
                    } => {
                        if config_gen != state.config_gen || req_id != state.roster_req_id {
                            continue;
                        }
                        match result {
                            Ok(roster) => {
                                if state.online_publication.as_ref().is_some_and(|p| p.roster_revision > roster.roster_revision) {
                                    state.emit(AppEvent::RosterError {config_gen, error: "服务端名单版本落后于当前发布，请刷新后重试".into()});
                                    state.online_publication = None;
                                    continue;
                                }
                                if let Err(err) = save_roster_cache(&server_url, &roster) {
                                    tracing::warn!("写入离线名单快照失败: {err}");
                                }
                                state.cached_roster = Some(roster.clone());
                                state.online_publication = Some(RosterPublication::from(&roster));
                                state.emit(AppEvent::RosterUpdated {
                                    config_gen,
                                    roster,
                                    from_offline_cache: false,
                                });
                            }
                            Err(err) => {
                                state.online_publication = None;
                                state.lobby_scoring = None;
                                if let Some(cache) = state.cached_roster.clone() {
                                    state.emit(AppEvent::RosterUpdated {
                                        config_gen,
                                        roster: cache,
                                        from_offline_cache: true,
                                    });
                                }
                                state.emit(AppEvent::RosterError {
                                    config_gen,
                                    error: err.message,
                                });
                            }
                        }
                    }
                    InternalMsg::RefreshRosterOnly { config_gen } => {
                        if config_gen == state.config_gen {
                            state.spawn_refresh_roster();
                        }
                    }
                    InternalMsg::InvalidatePublication { config_gen, publication, error } => {
                        if config_gen == state.config_gen {
                            state.invalidate_publication(&publication, error);
                        }
                    }
                    InternalMsg::LobbyChecked { config_gen, req_id, result } => {
                        if config_gen == state.config_gen {
                            state.on_lobby_checked(req_id, result);
                        }
                    }
                    InternalMsg::LobbyScored { config_gen, req_id, publication, result } => {
                        if config_gen == state.config_gen {
                            state.on_lobby_scored(req_id, publication, result);
                        }
                    }
                    InternalMsg::RegistrationStatusFetched { config_gen, generation, id, result } => {
                        if config_gen == state.config_gen {
                            state.on_registration_status_fetched(generation, id, result);
                        }
                    }
                    InternalMsg::ServerProbeFinished {
                        config_gen,
                        probe_seq,
                        status,
                    } => {
                        if config_gen != state.config_gen || probe_seq != state.server_probe_seq {
                            continue;
                        }
                        state.server_probe_in_flight = false;
                        let connected = status.connected;
                        state.server_connected = connected;
                        if !connected {
                            state.online_publication = None;
                            state.lobby_scoring = None;
                        }
                        state.emit(AppEvent::ServerStatusUpdated {
                            config_gen,
                            probe_seq,
                            status,
                        });
                        if connected {
                            state.next_reconnect_probe_at = None;
                            state.reconnect_probe_backoff_secs = 5;
                            state.sync_retry_budget = 1;
                            state.maybe_trigger_pending_self_sync();
                        } else if state.pending_self_sync && state.auto_sync && state.lcu.connected {
                            state.schedule_reconnect_probe(Instant::now());
                        }
                    }
                    InternalMsg::SyncFinished {
                        config_gen,
                        kind,
                        should_refresh_roster,
                        ok,
                        is_server_conn_err,
                    } => {
                        state.sync_busy = false;
                        if config_gen == state.config_gen {
                            if kind == SyncKind::SelfOnly {
                                if ok {
                                    state.pending_self_sync = false;
                                    state.next_reconnect_probe_at = None;
                                    state.reconnect_probe_backoff_secs = 5;
                                } else if is_server_conn_err {
                                    state.pending_self_sync = true;
                                    if state.sync_retry_budget == 0 || !state.server_connected {
                                        state.server_connected = false;
                                        if !state.server_probe_in_flight {
                                            state.schedule_reconnect_probe(Instant::now());
                                        }
                                    }
                                }
                            }
                            if should_refresh_roster {
                                state.spawn_refresh_roster();
                            }
                        }
                        state.maybe_trigger_pending_self_sync();
                    }
                    InternalMsg::UpdateCheckFinished {
                        task_id,
                        mirror_gen,
                        result,
                    } => {
                        if task_id != state.update_task_id {
                            continue;
                        }
                        let manual = state.update_manual_promoted;
                        state.update_busy = false;
                        state.update_kind = None;
                        state.update_manual_promoted = false;
                        if mirror_gen != state.mirror_config_gen && !manual {
                            tracing::debug!("丢弃过期的自动更新检查结果（加速配置已切换）");
                            continue;
                        }
                        match result {
                            Ok(UpdateCheckOutcome::UpToDate {
                                current_version,
                                latest_version,
                                note,
                            }) => {
                                let base = if current_version == latest_version {
                                    format!("当前已是最新版本 v{current_version}")
                                } else {
                                    format!("未发现更新（当前 v{current_version}，远端最新 v{latest_version}）")
                                };
                                let msg = match note {
                                    Some(n) => format!("{base}（{n}）"),
                                    None => base,
                                };
                                state.emit(AppEvent::UpdateStateChanged(UpdateState {
                                    phase: UpdatePhase::UpToDate,
                                    message: Some(msg),
                                    last_checked_at: Some(now_secs()),
                                    ..UpdateState::default()
                                }));
                            }
                            Ok(UpdateCheckOutcome::Available(release)) => {
                                let msg = if release.official_verified {
                                    format!("发现新版本 v{}，请点击确认下载并安装", release.version)
                                } else {
                                    format!(
                                        "发现新版本 v{}，但无法核验官方校验文件，请前往 GitHub Release 手动下载",
                                        release.version
                                    )
                                };
                                state.emit(AppEvent::UpdateStateChanged(UpdateState {
                                    phase: UpdatePhase::Available,
                                    message: Some(msg),
                                    release: Some(release),
                                    last_checked_at: Some(now_secs()),
                                    ..UpdateState::default()
                                }));
                            }
                            Err(err) => {
                                if manual {
                                    state.emit(AppEvent::UpdateStateChanged(UpdateState {
                                        phase: UpdatePhase::Error,
                                        error: Some(err),
                                        last_checked_at: Some(now_secs()),
                                        ..UpdateState::default()
                                    }));
                                } else {
                                    tracing::debug!(
                                        "启动时自动检查更新未成功（已静默忽略）: {err}"
                                    );
                                }
                            }
                        }
                    }
                    InternalMsg::UpdateDownloadFinished {
                        task_id,
                        release,
                        downloaded,
                        total,
                        result,
                    } => {
                        if task_id != state.update_task_id {
                            continue;
                        }
                        match result {
                            Ok(verified) => {
                                // 保持 update_busy = true 直到 UI 成功退出或发送 ReleaseUpdateLock。
                                state.update_kind = Some(UpdateTaskKind::Installing);
                                state.emit(AppEvent::UpdateStateChanged(UpdateState {
                                    phase: UpdatePhase::Installing,
                                    release: Some(release.clone()),
                                    active_task_id: Some(task_id),
                                    downloaded_bytes: downloaded,
                                    total_bytes: total,
                                    message: Some(
                                        "安装包已通过官方 SHA-256 校验，正在启动安装程序..."
                                            .to_string(),
                                    ),
                                    last_checked_at: Some(now_secs()),
                                    ..UpdateState::default()
                                }));
                                state.emit(AppEvent::UpdateInstallerReady {
                                    task_id,
                                    version: release.version,
                                    installer_path: verified.path.to_string_lossy().to_string(),
                                    expected_sha256: verified.sha256,
                                });
                            }
                            Err(err) => {
                                state.update_busy = false;
                                state.update_kind = None;
                                state.update_manual_promoted = false;
                                state.emit(AppEvent::UpdateStateChanged(UpdateState {
                                    phase: UpdatePhase::Error,
                                    release: Some(release),
                                    error: Some(err),
                                    last_checked_at: Some(now_secs()),
                                    ..UpdateState::default()
                                }));
                            }
                        }
                    }
                    InternalMsg::AutoCheckUpdateTimer => {
                        if state.auto_check_update && !state.update_busy {
                            state.spawn_check_update(false);
                        }
                    }
                    InternalMsg::IconFinished { icon_gen, key, ok } => {
                        if icon_gen != state.icon_gen {
                            continue;
                        }
                        state.icon_in_flight.remove(&key);
                        if ok {
                            state.icon_done.insert(key.clone());
                            state.icon_failed_at.remove(&key);
                        } else {
                            state.icon_failed_at.insert(key, Instant::now());
                        }
                    }
                    InternalMsg::AdminVerifyFinished {
                        config_gen,
                        verify_seq,
                        status,
                    } => {
                        if config_gen == state.config_gen && verify_seq == state.admin_verify_seq {
                            state.admin_verified = status.verified;
                            state.emit(AppEvent::AdminStatusUpdated { config_gen, verify_seq, status });
                        }
                    }
                    InternalMsg::AdminAuthRevoked {
                        config_gen,
                        verify_seq,
                        reason,
                    } => {
                        if config_gen == state.config_gen
                            && verify_seq == state.admin_verify_seq
                            && state.admin_verified
                        {
                            state.admin_verified = false;
                            state.emit(AppEvent::AdminStatusUpdated {
                                config_gen,
                                verify_seq,
                                status: AdminAuthStatus {
                                    configured: !state.admin_token.is_empty(),
                                    verified: false,
                                    checking: false,
                                    error: Some(reason),
                                },
                            });
                        }
                    }
                    InternalMsg::EnrollTaskFinished {
                        config_gen,
                        puuid,
                        scope,
                        ok,
                        pending_review,
                        message,
                    } => {
                        if config_gen != state.config_gen {
                            continue;
                        }
                        state.on_enroll_finished(puuid, scope, ok, pending_review, message);
                    }
                }
            }
            else => break,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SyncRunReport {
    summary: String,
    inserted_or_updated: usize,
    failed_accounts: usize,
    total_accounts: usize,
    last_error: Option<String>,
    has_retryable_server_err: bool,
}

#[derive(Default)]
struct AccountSyncAccumulator {
    failed: bool,
    retryable_server_err: bool,
    last_error: Option<String>,
}

impl AccountSyncAccumulator {
    fn record_lcu_error(&mut self, account_label: &str, err: impl std::fmt::Display) {
        self.failed = true;
        self.last_error = Some(format!("{account_label}: {err}"));
    }

    fn record_server_error(&mut self, account_label: &str, err: &ApiError) {
        self.failed = true;
        self.retryable_server_err |= err.is_retryable_server_error();
        self.last_error = Some(format!("{account_label}: {}", err.message));
    }

    fn commit_into(
        self,
        failed_accounts: &mut usize,
        last_error: &mut Option<String>,
        has_retryable_server_err: &mut bool,
    ) {
        if self.failed {
            *failed_accounts += 1;
            if let Some(err) = self.last_error {
                *last_error = Some(err);
            }
            *has_retryable_server_err |= self.retryable_server_err;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_sync_report(
    total_accounts: usize,
    total_inserted: usize,
    total_updated: usize,
    total_valid: usize,
    total_skipped: usize,
    failed_accounts: usize,
    last_error: Option<String>,
    has_retryable_server_err: bool,
) -> SyncRunReport {
    let clamped_failed = failed_accounts.min(total_accounts);
    let inserted_or_updated = total_inserted + total_updated;
    let normalized_err = if clamped_failed == 0 {
        None
    } else {
        last_error
            .filter(|msg| !msg.trim().is_empty())
            .or_else(|| Some("同步失败，请确认 LOL 客户端已运行".to_string()))
    };
    let updated_part = if total_updated > 0 {
        format!("，回填 {total_updated} 局")
    } else {
        String::new()
    };
    let summary = if clamped_failed == total_accounts && total_accounts > 0 {
        format!("同步失败：{clamped_failed}/{total_accounts} 个账号未完成")
    } else if clamped_failed > 0 {
        format!(
            "同步完成：新增 {total_inserted} 局（有效内战 {total_valid}）{updated_part}，跳过 {total_skipped}，失败 {clamped_failed} 个账号"
        )
    } else {
        format!(
            "同步完成：新增 {total_inserted} 局（有效内战 {total_valid}）{updated_part}，跳过 {total_skipped}"
        )
    };
    SyncRunReport {
        summary,
        inserted_or_updated,
        failed_accounts: clamped_failed,
        total_accounts,
        last_error: normalized_err,
        has_retryable_server_err: clamped_failed > 0 && has_retryable_server_err,
    }
}

async fn sync_accounts(
    config_gen: u64,
    client: &ServerClient,
    accounts: Vec<(String, String, String)>,
    label: &'static str,
    max_pages: usize,
    uploader: Option<String>,
    tx: &Sender<AppEvent>,
) -> SyncRunReport {
    let total = accounts.len();
    let mut total_inserted = 0_usize;
    let mut total_updated = 0_usize;
    let mut total_valid = 0_usize;
    let mut total_skipped = 0_usize;
    let mut pending_review = 0;
    let mut conflicts = 0;
    let mut failed_accounts = 0_usize;
    let mut last_err: Option<String> = None;
    let mut has_retryable_server_err = false;

    for (idx, (puuid, fallback_platform, account_label)) in accounts.into_iter().enumerate() {
        let _ = tx.send(AppEvent::SyncUpdated {
            config_gen,
            status: SyncStatus {
                running: true,
                label: format!("{label} · {account_label}"),
                done: idx,
                total,
                ..SyncStatus::default()
            },
            inserted_matches: 0,
        });

        let mut account_outcome = AccountSyncAccumulator::default();

        let (detected_platform, game_ids) = match get_recent_game_ids(&puuid, max_pages).await {
            Ok(res) => res,
            Err(err) => {
                account_outcome.record_lcu_error(&account_label, err);
                account_outcome.commit_into(
                    &mut failed_accounts,
                    &mut last_err,
                    &mut has_retryable_server_err,
                );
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
                account_outcome.record_server_error(&account_label, &err);
                account_outcome.commit_into(
                    &mut failed_accounts,
                    &mut last_err,
                    &mut has_retryable_server_err,
                );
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
                        Ok(resp) => {
                            total_inserted += resp.inserted;
                            total_updated += resp.updated_existing;
                            total_valid += resp.valid_custom;
                            total_skipped += resp.skipped_existing;
                            pending_review += resp.pending_review;
                            conflicts += resp.conflicts;
                        }
                        Err(err) => {
                            account_outcome.record_server_error(&account_label, &err);
                        }
                    }
                }
            }
        }
        if !batch.is_empty() {
            match flush_ingest(client, &mut batch, uploader.clone()).await {
                Ok(resp) => {
                    total_inserted += resp.inserted;
                    total_updated += resp.updated_existing;
                    total_valid += resp.valid_custom;
                    total_skipped += resp.skipped_existing;
                    pending_review += resp.pending_review;
                    conflicts += resp.conflicts;
                }
                Err(err) => {
                    account_outcome.record_server_error(&account_label, &err);
                }
            }
        }
        account_outcome.commit_into(
            &mut failed_accounts,
            &mut last_err,
            &mut has_retryable_server_err,
        );
    }

    let mut report = finalize_sync_report(
        total,
        total_inserted,
        total_updated,
        total_valid,
        total_skipped,
        failed_accounts,
        last_err,
        has_retryable_server_err,
    );
    if pending_review > 0 || conflicts > 0 {
        report
            .summary
            .push_str(&format!("，待审核 {pending_review}，冲突 {conflicts}"));
    }
    report
}

async fn flush_ingest(
    client: &ServerClient,
    batch: &mut Vec<MatchIngestPayload>,
    uploaded_by: Option<String>,
) -> Result<IngestResponse, ApiError> {
    client
        .ingest_matches(&IngestRequest {
            matches: std::mem::take(batch),
            uploaded_by,
        })
        .await
}

fn sorted_puuids(members: &[LobbyMemberQuery]) -> Vec<String> {
    let mut puuids: Vec<_> = members.iter().map(|m| m.puuid.clone()).collect();
    puuids.sort_unstable();
    puuids
}

async fn request_balance(
    client: &ServerClient,
    request: &zhenxin_core::BalanceRequest,
    expected: &RosterPublication,
) -> Result<zhenxin_core::BalanceResponse, ApiError> {
    let result = client.balance(request).await?;
    if !expected.matches(&result.run_id, &result.rule_version, result.roster_revision) {
        return Err(ApiError {
            status: Some(409),
            ..ApiError::other("评分或名单批次已变化，请刷新后重新分组")
        });
    }
    Ok(result)
}

async fn check_live_members(expected: &[String]) -> Result<(), String> {
    if get_phase().await.map_err(|e| e.to_string())? != "Lobby" {
        return Err("已离开实时房间，请重新识别".into());
    }
    let members = get_custom_lobby_members()
        .await
        .map_err(|e| e.to_string())?;
    if members
        .as_deref()
        .is_some_and(|current| sorted_puuids(current) == expected)
    {
        Ok(())
    } else {
        Err("实时房间成员已变更，请重新识别".into())
    }
}

fn notify_admin_err(
    tx: &Sender<AppEvent>,
    itx: &tokio_mpsc::UnboundedSender<InternalMsg>,
    config_gen: u64,
    verify_seq: u64,
    err: ApiError,
) {
    if err.is_auth_failure() {
        let _ = itx.send(InternalMsg::AdminAuthRevoked {
            config_gen,
            verify_seq,
            reason: err.message.clone(),
        });
    }
    let _ = tx.send(AppEvent::AdminActionFeedback {
        config_gen,
        verify_seq,
        ok: false,
        message: err.message,
    });
}

fn to_friend_snapshot(f: Friend, platform_id: &str) -> FriendSnapshot {
    let display_name = if !f.name.is_empty() {
        f.name
    } else {
        f.game_name.clone()
    };
    FriendSnapshot {
        puuid: f.puuid,
        platform_id: platform_id.to_string(),
        game_name: f.game_name,
        tag_line: f.game_tag,
        display_name,
        availability: f.availability,
        group_name: f.group_name,
    }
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

fn send_catalog(tx: &Sender<AppEvent>, catalog: GameAssetCatalog) {
    let _ = tx.send(AppEvent::AssetCatalogLoaded(catalog));
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn synthetic_worker(
        cache: Option<RosterResponse>,
    ) -> (
        WorkerState,
        Receiver<AppEvent>,
        tokio_mpsc::UnboundedReceiver<InternalMsg>,
    ) {
        let (event_tx, event_rx) = mpsc::channel();
        let (internal_tx, internal_rx) = tokio_mpsc::unbounded_channel();
        (
            WorkerState::new(AppConfig::default(), cache, event_tx, internal_tx),
            event_rx,
            internal_rx,
        )
    }

    fn synthetic_roster(revision: i64) -> RosterResponse {
        RosterResponse {
            api_version: zhenxin_core::API_VERSION,
            run_id: "same-run".into(),
            rule_version: "rules-v2".into(),
            roster_revision: revision,
            ..Default::default()
        }
    }

    async fn json_server(
        replies: Vec<(&'static str, serde_json::Value)>,
    ) -> (ServerClient, tokio::task::JoinHandle<()>) {
        http_server(
            replies
                .into_iter()
                .map(|(line, value)| (line, "200 OK", value))
                .collect(),
        )
        .await
    }

    async fn http_server(
        replies: Vec<(&'static str, &'static str, serde_json::Value)>,
    ) -> (ServerClient, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            for (expected, status, data) in replies {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(line.trim_end(), expected);
                let mut len = 0;
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            len = value.trim().parse().unwrap();
                        }
                    }
                }
                stream.read_exact(&mut vec![0; len]).await.unwrap();
                let body = data.to_string();
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                stream
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        (client, task)
    }

    #[test]
    fn v2_worker_does_not_balance_from_cache_or_a_superseded_publication() {
        let roster = synthetic_roster(7);
        let expected = RosterPublication::from(&roster);
        let (mut worker, _, _) = synthetic_worker(Some(roster));
        worker.server_connected = true;
        assert!(!worker.can_balance(&expected, "same-run", 7));
        worker.online_publication = Some(expected.clone());
        assert!(worker.can_balance(&expected, "same-run", 7));
        assert!(!worker.can_balance(&expected, "same-run", 6));
        assert!(!worker.can_balance(&expected, "different-run", 7));
        worker.online_publication.as_mut().unwrap().roster_revision += 1;
        assert!(!worker.can_balance(&expected, "same-run", 7));
    }

    #[test]
    fn v2_worker_drops_late_lobby_checks_and_old_scores_even_with_same_run_id() {
        let (mut worker, events, _) = synthetic_worker(None);
        let lineup = vec![LobbyMemberQuery {
            puuid: "new-account".into(),
            ..Default::default()
        }];
        worker.on_lobby_checked(5, Ok(Some(lineup.clone())));
        worker.on_lobby_checked(4, Ok(None));
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::LobbyObserved { req_id: 5, .. }
        ));
        assert!(events.try_recv().is_err());

        let old = RosterPublication::from(&synthetic_roster(6));
        let current = RosterPublication::from(&synthetic_roster(7));
        worker.online_publication = Some(current.clone());
        worker.lobby_scoring = Some((5, old.clone(), lineup.clone()));
        worker.on_lobby_scored(5, old, Ok(LobbyResolveResponse::default()));
        assert!(events.try_recv().is_err());

        worker.lobby_scoring = Some((6, current.clone(), lineup));
        worker.on_lobby_scored(5, current.clone(), Ok(LobbyResolveResponse::default()));
        assert!(events.try_recv().is_err());
        worker.on_lobby_scored(6, current, Ok(LobbyResolveResponse::default()));
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::LobbyResolved { req_id: 6, .. }
        ));
    }

    #[tokio::test]
    async fn v2_balance_checks_response_stamp_or_conflict_without_fetching_roster() {
        let expected = RosterPublication::from(&synthetic_roster(7));
        let request = zhenxin_core::BalanceRequest {
            run_id: expected.run_id.clone(),
            roster_revision: expected.roster_revision,
            ..Default::default()
        };
        let path = "POST /api/v2/lobby/balance HTTP/1.1";
        let reply = |run_id, rule_version, roster_revision| {
            serde_json::json!({
                "runId": run_id, "ruleVersion": rule_version, "rosterRevision": roster_revision, "plans": [],
            })
        };
        let (client, server) = http_server(vec![
            (path, "200 OK", reply("same-run", "rules-v2", 7)),
            (path, "200 OK", reply("other-run", "rules-v2", 7)),
            (path, "200 OK", reply("same-run", "other-rules", 7)),
            (path, "200 OK", reply("same-run", "rules-v2", 8)),
            (
                path,
                "409 Conflict",
                serde_json::json!({"error":"名单版本变化"}),
            ),
        ])
        .await;
        assert!(request_balance(&client, &request, &expected).await.is_ok());
        for _ in 0..4 {
            assert!(request_balance(&client, &request, &expected)
                .await
                .unwrap_err()
                .is_conflict());
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn v2_balance_conflict_refreshes_only_the_publication_that_was_requested() {
        let expected = RosterPublication::from(&synthetic_roster(7));
        let newer = RosterPublication::from(&synthetic_roster(8));
        let (mut worker, events, mut internal) = synthetic_worker(None);
        let (client, server) = http_server(vec![
            (
                "POST /api/v2/lobby/balance HTTP/1.1",
                "409 Conflict",
                serde_json::Value::Null,
            ),
            (
                "GET /api/v2/roster HTTP/1.1",
                "200 OK",
                serde_json::to_value(synthetic_roster(8)).unwrap(),
            ),
        ])
        .await;
        worker.server_connected = true;
        worker.online_publication = Some(expected.clone());
        worker.client = Some(client);
        worker.handle_command(AppCommand::BalanceLobby {
            req_id: 1,
            live: false,
            publication: expected.clone(),
            request: zhenxin_core::BalanceRequest {
                run_id: expected.run_id.clone(),
                roster_revision: expected.roster_revision,
                ..Default::default()
            },
        });
        let Some(InternalMsg::InvalidatePublication {
            publication, error, ..
        }) = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .unwrap()
        else {
            panic!("expected publication invalidation");
        };
        assert_eq!(publication, expected);
        worker.online_publication = Some(newer.clone());
        worker.invalidate_publication(&publication, error.clone());
        assert_eq!(worker.online_publication, Some(newer));
        assert_eq!(worker.roster_req_id, 0);
        worker.online_publication = Some(expected);
        worker.invalidate_publication(&publication, error);
        assert!(worker.online_publication.is_none());
        assert_eq!(worker.roster_req_id, 1);
        let message = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(message, InternalMsg::RosterFetched { result: Ok(roster), .. } if roster.roster_revision == 8)
        );
        assert!(events
            .try_iter()
            .any(|ev| matches!(ev, AppEvent::RosterError { .. })));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn v2_registration_poll_is_single_flight_and_distinguishes_not_found_from_failure() {
        let (mut worker, events, mut internal) = synthetic_worker(None);
        let path = "GET /api/v2/lobby/registrations/reg%2Fid HTTP/1.1";
        let (client, server) = http_server(vec![
            (path, "503 Service Unavailable", serde_json::Value::Null),
            (path, "404 Not Found", serde_json::Value::Null),
        ])
        .await;
        worker.client = Some(client);
        worker.lcu.connected = true;
        worker.lcu.phase = "Lobby".into();
        worker.watch_registration(4, Some("reg/id".into()));
        assert!(!worker.registration_poll_in_flight);
        worker.on_lobby_checked(1, Ok(Some(Vec::new())));
        assert!(worker.registration_poll_in_flight);
        worker.poll_registration_status();
        worker.on_registration_status_fetched(3, "reg/id".into(), Ok(None));
        assert!(worker.registration_poll_in_flight);
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::LobbyObserved { .. }
        ));
        for expect_missing in [false, true] {
            let message = tokio::time::timeout(Duration::from_secs(5), internal.recv())
                .await
                .unwrap()
                .unwrap();
            let InternalMsg::RegistrationStatusFetched {
                generation,
                id,
                result,
                ..
            } = message
            else {
                panic!("expected registration status");
            };
            assert_eq!(matches!(&result, Ok(None)), expect_missing);
            assert_eq!(result.is_err(), !expect_missing);
            worker.on_registration_status_fetched(generation, id, result);
            assert!(matches!(
                events.try_recv().unwrap(),
                AppEvent::RegistrationStatusLoaded { generation: 4, .. }
            ));
            if !expect_missing {
                worker.poll_registration_status();
            }
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn v2_registration_cancel_conflict_queries_actual_terminal_state() {
        let (mut worker, events, _) = synthetic_worker(None);
        let registration = LobbyRegistration {
            id: "reg/id".into(),
            state: "matched".into(),
            game_id: Some(42),
            ..Default::default()
        };
        let (client, server) = http_server(vec![
            (
                "DELETE /api/v2/lobby/registrations/reg%2Fid HTTP/1.1",
                "409 Conflict",
                serde_json::Value::Null,
            ),
            (
                "GET /api/v2/lobby/registrations/reg%2Fid HTTP/1.1",
                "200 OK",
                serde_json::to_value(&registration).unwrap(),
            ),
        ])
        .await;
        worker.client = Some(client);
        worker.handle_command(AppCommand::CancelRegistration {
            req_id: 8,
            id: "reg/id".into(),
        });
        server.await.unwrap();
        let event =
            tokio::task::spawn_blocking(move || events.recv_timeout(Duration::from_secs(5)))
                .await
                .unwrap()
                .unwrap();
        assert!(matches!(event, AppEvent::RegistrationFinished {
            req_id: 8,
            result: Ok(RegistrationUpdate::Status { id, registration: Some(reg) }),
            ..
        } if id == "reg/id" && reg == registration));
    }

    #[tokio::test]
    async fn v2_explicit_pending_enrollment_emits_review_feedback_without_publishing() {
        let profile = zhenxin_core::PlayerProfile {
            pending_review: true,
            ..Default::default()
        };
        let (client, server) = json_server(vec![(
            "POST /api/v2/roster/players HTTP/1.1",
            serde_json::to_value(profile).unwrap(),
        )])
        .await;
        let (mut worker, events, mut internal) = synthetic_worker(None);
        worker.client = Some(client);
        worker.spawn_enroll_task(
            FeedbackScope::Room,
            CreatePlayerRequest {
                display_name: "synthetic participant".into(),
                note: None,
                puuid: "synthetic-puuid".into(),
                platform_id: "TEST".into(),
                game_name: "synthetic".into(),
                tag_line: "test".into(),
            },
        );
        let msg = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .unwrap()
            .unwrap();
        let InternalMsg::EnrollTaskFinished {
            puuid,
            scope,
            ok,
            pending_review,
            message,
            ..
        } = msg
        else {
            panic!("expected enrollment completion");
        };
        worker.on_enroll_finished(puuid, scope, ok, pending_review, message);
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::EnrollFinished { scope: FeedbackScope::Room, ok: true, pending_review: true, message, .. }
                if message.contains("待管理员") && !message.contains("加入名单")
        ));
        assert_eq!(worker.roster_req_id, 0);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn admin_unbind_command_requires_and_encodes_the_expected_owner() {
        let (client, server) = json_server(vec![(
            "DELETE /api/v2/roster/accounts/account%2Fid?expectedPlayerId=%E7%8E%A9%E5%AE%B6%20%2B%26%3F HTTP/1.1",
            serde_json::Value::Null,
        )])
        .await;
        assert!(client.unbind_account("account/id", "  ").await.is_err());
        let (mut worker, events, mut internal) = synthetic_worker(None);
        worker.admin_verified = true;
        worker.admin_client = Some(client);
        worker.handle_command(AppCommand::UnbindAccount {
            puuid: "account/id".into(),
            player_id: "玩家 +&?".into(),
        });
        let result = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, InternalMsg::RefreshRosterOnly { .. }));
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::AdminActionFeedback { ok: true, .. }
        ));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn admin_reverification_revokes_old_worker_authority_before_reply() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let (mut worker, events, _) = synthetic_worker(None);
        worker.admin_verified = true;
        worker.admin_token = "synthetic-test-token".into();
        worker.admin_client = Some(ServerClient::loopback(listener.local_addr().unwrap()));
        worker.spawn_verify_admin();
        assert!(!worker.admin_verified);
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::AdminStatusUpdated {
                status: AdminAuthStatus {
                    verified: false,
                    checking: true,
                    ..
                },
                ..
            }
        ));
        assert!(worker
            .require_verified_admin(FeedbackScope::Admin)
            .is_none());
    }

    #[test]
    fn admin_reverification_drops_queued_authority_and_feedback_from_old_session() {
        let (cmd_tx, mut commands) = tokio_mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::channel();
        let runtime = RuntimeHandle {
            cmd_tx,
            event_rx,
            admin_verify_seq: Cell::new(1),
        };
        events
            .send(AppEvent::AdminStatusUpdated {
                config_gen: 1,
                verify_seq: 1,
                status: AdminAuthStatus {
                    verified: true,
                    ..Default::default()
                },
            })
            .unwrap();
        events
            .send(AppEvent::AdminActionFeedback {
                config_gen: 1,
                verify_seq: 1,
                ok: true,
                message: "old feedback".into(),
            })
            .unwrap();
        runtime.send(AppCommand::VerifyAdminKey);
        assert!(matches!(
            commands.try_recv().unwrap(),
            AppCommand::VerifyAdminKey
        ));
        assert!(runtime.try_recv().is_none());
        events
            .send(AppEvent::AdminStatusUpdated {
                config_gen: 1,
                verify_seq: 2,
                status: AdminAuthStatus {
                    checking: true,
                    ..Default::default()
                },
            })
            .unwrap();
        assert!(matches!(
            runtime.try_recv().unwrap(),
            AppEvent::AdminStatusUpdated { verify_seq: 2, .. }
        ));
    }

    #[test]
    fn account_sync_batches_count_as_one_failed_account_and_classify_retryable() {
        let mut failed_accounts = 0_usize;
        let mut last_error = None;
        let mut has_retryable = false;

        let mut retryable_acc = AccountSyncAccumulator::default();
        retryable_acc.record_server_error("甲#0001", &ApiError::retryable_network("连接超时"));
        retryable_acc.record_server_error(
            "甲#0001",
            &ApiError {
                status: Some(503),
                message: "服务暂不可用".to_string(),
                retryable: true,
            },
        );
        retryable_acc.commit_into(&mut failed_accounts, &mut last_error, &mut has_retryable);

        let report =
            finalize_sync_report(1, 0, 0, 0, 0, failed_accounts, last_error, has_retryable);
        assert_eq!(report.failed_accounts, 1);
        assert_eq!(report.total_accounts, 1);
        assert!(report.has_retryable_server_err);
        assert!(report
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("服务暂不可用"));

        let mut auth_failed_accounts = 0_usize;
        let mut auth_last_error = None;
        let mut auth_has_retryable = false;
        let mut auth_acc = AccountSyncAccumulator::default();
        auth_acc.record_server_error(
            "乙#0002",
            &ApiError {
                status: Some(401),
                message: "令牌无效".to_string(),
                retryable: false,
            },
        );
        auth_acc.record_server_error(
            "乙#0002",
            &ApiError {
                status: Some(403),
                message: "无权限".to_string(),
                retryable: false,
            },
        );
        auth_acc.commit_into(
            &mut auth_failed_accounts,
            &mut auth_last_error,
            &mut auth_has_retryable,
        );

        let auth_report = finalize_sync_report(
            2,
            1,
            0,
            1,
            0,
            auth_failed_accounts,
            auth_last_error,
            auth_has_retryable,
        );
        assert_eq!(auth_report.failed_accounts, 1);
        assert!(!auth_report.has_retryable_server_err);
        assert!(auth_report.summary.contains("失败 1 个账号"));
    }

    #[test]
    fn reconnect_probe_backoff_caps_at_60s_and_requires_pending_state() {
        let (event_tx, _event_rx) = mpsc::channel();
        let (internal_tx, _internal_rx) = tokio_mpsc::unbounded_channel();
        let cfg = AppConfig {
            server_url: "https://example.com".to_string(),
            api_token: "tok".to_string(),
            auto_sync: true,
            ..AppConfig::default()
        };
        let mut state = WorkerState::new(cfg, None, event_tx, internal_tx);
        state.lcu.connected = true;
        state.pending_self_sync = true;
        state.server_connected = false;
        state.server_probe_in_flight = false;

        let base = Instant::now();
        assert!(!state.should_trigger_reconnect_probe(base));

        let expected_waits = [5_u64, 10, 20, 40, 60, 60];
        for secs in expected_waits {
            state.schedule_reconnect_probe(base);
            assert!(!state.should_trigger_reconnect_probe(base + Duration::from_secs(secs - 1)));
            assert!(state.should_trigger_reconnect_probe(base + Duration::from_secs(secs)));
        }
        assert_eq!(state.reconnect_probe_backoff_secs, 60);

        state.server_probe_in_flight = true;
        assert!(!state.should_trigger_reconnect_probe(base + Duration::from_secs(120)));
        state.server_probe_in_flight = false;

        // 恢复连接后退避重置回 5s
        state.server_connected = true;
        state.next_reconnect_probe_at = None;
        state.reconnect_probe_backoff_secs = 5;
        assert!(!state.should_trigger_reconnect_probe(base + Duration::from_secs(120)));
        assert_eq!(state.reconnect_probe_backoff_secs, 5);
    }

    #[tokio::test]
    async fn get_player_record_sends_rated_only_flag() {
        let (client, server) = json_server(vec![
            (
                "GET /api/v2/players/p1/record?page=1&page_size=15&rated_only=true HTTP/1.1",
                serde_json::to_value(zhenxin_core::PlayerRecordResponse::default()).unwrap(),
            ),
            (
                "GET /api/v2/players/p1/record?page=2&page_size=15&champion_id=103 HTTP/1.1",
                serde_json::to_value(zhenxin_core::PlayerRecordResponse::default()).unwrap(),
            ),
        ])
        .await;
        let _ = client
            .get_player_record("p1", None, 1, 15, true)
            .await
            .unwrap();
        let _ = client
            .get_player_record("p1", Some(103), 2, 15, false)
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn enroll_conflict_matching_pending_puuids_reports_pending_review() {
        let roster = RosterResponse {
            pending_puuids: vec!["pending-p1".into()],
            ..synthetic_roster(1)
        };
        let (client, server) = http_server(vec![
            (
                "POST /api/v2/roster/players HTTP/1.1",
                "409 Conflict",
                serde_json::json!({"error": "该账号已提交加入名单，正在等待管理员试算并发布"}),
            ),
            (
                "GET /api/v2/roster HTTP/1.1",
                "200 OK",
                serde_json::to_value(roster).unwrap(),
            ),
        ])
        .await;
        let (mut worker, events, mut internal) = synthetic_worker(None);
        worker.client = Some(client);
        worker.spawn_enroll_task(
            FeedbackScope::RecordDetail,
            CreatePlayerRequest {
                display_name: "AnotherName".into(),
                note: None,
                puuid: "pending-p1".into(),
                platform_id: "CN".into(),
                game_name: "G".into(),
                tag_line: "1".into(),
            },
        );
        let msg = tokio::time::timeout(Duration::from_secs(5), internal.recv())
            .await
            .unwrap()
            .unwrap();
        let InternalMsg::EnrollTaskFinished {
            puuid,
            scope,
            ok,
            pending_review,
            message,
            ..
        } = msg
        else {
            panic!("expected enrollment completion");
        };
        worker.on_enroll_finished(puuid, scope, ok, pending_review, message);
        assert!(matches!(
            events.try_recv().unwrap(),
            AppEvent::EnrollFinished {
                scope: FeedbackScope::RecordDetail,
                ok: true,
                pending_review: true,
                message,
                ..
            } if message.contains("等待管理员试算并发布")
        ));
        assert_eq!(worker.roster_req_id, 0);
        server.await.unwrap();
    }
}
