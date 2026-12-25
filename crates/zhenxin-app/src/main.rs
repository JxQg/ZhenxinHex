#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ZhenxinHex 桌面客户端主入口与 GPUI 根视图壳层。
//!
//! 布局结构：融合标题导航栏 + 可折叠左侧服务器玩家列表 + 可滚动主舞台 + 可折叠右侧多态联动抽屉 + 底部状态栏。
//! 同时集成 Windows 系统托盘（`tray-icon`）、本地配置与离线名单缓存持久化、
//! 后台 Tokio 通道事件轮询以及 `zhenxin-core` 房间分队引擎。

mod api;
mod config;
mod runtime;
mod single_instance;
mod state;
mod theme;
mod tray;
mod ui;
mod updater;
mod views;

use config::{
    asset_cache_stats, clear_asset_cache, load_config, load_roster_cache, save_config,
    AccentPreset, AppConfig, GithubMirrorPreset, ThemePreference, UiDensity, DEFAULT_DOCK_WIDTH,
    DEFAULT_RAIL_WIDTH, MAX_DOCK_WIDTH, MAX_RAIL_WIDTH, MIN_DOCK_WIDTH, MIN_MAIN_STAGE_WIDTH,
    MIN_RAIL_WIDTH,
};
use gpui::component::input::{InputEvent, InputState};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::TitleBar;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, ease_out_quint, px, size, Animation, AnimationExt as _, App, AppContext as _,
    Bounds, ClipboardItem, Context, DispatchPhase, Entity, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Render, RenderImage, StatefulInteractiveElement as _, Styled as _, Subscription, TaskExt as _,
    Window, WindowBounds, WindowOptions,
};
use runtime::RuntimeHandle;
use single_instance::{AcquireResult, SingleInstanceGuard};
use state::{
    sanitize_riot_query, AdminAuthStatus, AppCommand, AppEvent, DockTab, FeedbackScope,
    FriendSnapshot, LcuStatus, LookupState, LookupTarget, NavTab, ParticipantAddTarget,
    RecordQueryKey, RecordViewState, RoomMode, RoomViewState, RosterState, ServerStatus,
    SyncStatus, UpdatePhase, UpdateState,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray::{AppTray, TrayAction};
use ui::{dock, sidebar, statusbar, titlebar};
use views::{admin, decode_png_render_image, match_detail, record, room, roster, settings};
use zhenxin_core::{balance_teams, BalanceMember, MatchDetailResponse, ScoringConfig, DEFAULT_MU};
use zhenxin_lcu::{normalize_augment_mode, GameAssetCatalog};

const DEFAULT_WIDTH: f32 = 1280.0;
const DEFAULT_HEIGHT: f32 = 800.0;
const MIN_WIDTH: f32 = 980.0;
const MIN_HEIGHT: f32 = 640.0;
const POLL_INTERVAL_MS: u64 = 120;
const TRANSIENT_ERROR_SECS: u64 = 6;
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon-512.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct ResizeDrag {
    side: ResizeSide,
    start_x: f32,
    start_width: f32,
    other_actual_width: f32,
    preview_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SidebarLayout {
    show_rail: bool,
    show_dock: bool,
    rail_width: f32,
    dock_width: f32,
}

struct ZhenxinApp {
    cfg: AppConfig,
    active_tab: NavTab,
    rail_open: bool,
    dock_open: bool,
    dock_tab: DockTab,
    show_add_member_drawer: bool,
    user_picked_player: bool,
    active_drag: Option<ResizeDrag>,
    config_gen: u64,
    last_server_probe_seq: u64,
    icon_gen: u64,
    enrolling_puuids: HashSet<String>,
    runtime: RuntimeHandle,
    single_instance: Arc<SingleInstanceGuard>,
    tray: Option<AppTray>,
    app_icon: Option<Arc<RenderImage>>,
    allow_close: Rc<Cell<bool>>,
    min_to_tray_flag: Rc<Cell<bool>>,
    lcu: LcuStatus,
    server: ServerStatus,
    admin_auth: AdminAuthStatus,
    sync: SyncStatus,
    update: UpdateState,
    mirror_picker: GithubMirrorPreset,
    install_kind: updater::InstallKind,
    roster: RosterState,
    record: RecordViewState,
    room: RoomViewState,
    icon_cache: HashMap<String, Arc<RenderImage>>,
    asset_catalog: GameAssetCatalog,
    expanded_player_id: Option<String>,
    admin_selected_player_id: Option<String>,
    admin_feedback: Option<(bool, String)>,
    search_keyword: String,
    roster_lookup: LookupState,
    admin_lookup: LookupState,
    friends: Vec<FriendSnapshot>,
    friends_loading: bool,
    friends_error: Option<String>,
    friends_show_all: bool,
    settings_notice: Option<String>,
    cache_bytes: u64,
    cache_files: usize,
    search_input: Entity<InputState>,
    add_display_name: Entity<InputState>,
    add_note: Entity<InputState>,
    add_riot_query: Entity<InputState>,
    admin_riot_query: Entity<InputState>,
    admin_edit_name: Entity<InputState>,
    admin_edit_note: Entity<InputState>,
    admin_override_platform: Entity<InputState>,
    admin_override_game_id: Entity<InputState>,
    cfg_min_matches: Entity<InputState>,
    cfg_min_duration: Entity<InputState>,
    cfg_perf_weight: Entity<InputState>,
    cfg_display_base: Entity<InputState>,
    cfg_display_scale: Entity<InputState>,
    cfg_server_url: Entity<InputState>,
    cfg_api_token: Entity<InputState>,
    cfg_admin_token: Entity<InputState>,
    cfg_uploader_name: Entity<InputState>,
    cfg_github_mirror_custom: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl ZhenxinApp {
    fn new(
        window: &mut Window,
        single_instance: Arc<SingleInstanceGuard>,
        cx: &mut Context<Self>,
    ) -> Self {
        let cfg = load_config();
        let init_dark = cfg.theme.resolve_dark(window.appearance());
        theme::apply_theme(init_dark, cfg.accent, cfg.density, cx);
        let cached_roster = load_roster_cache(&cfg.server_url);
        let mut roster_state = RosterState::default();
        if let Some(resp) = cached_roster {
            roster_state.apply_response(resp, true);
        }
        let (cache_bytes, cache_files) = asset_cache_stats();

        let tray = match AppTray::create("ZhenxinHex") {
            Ok(t) => Some(t),
            Err(err) => {
                tracing::warn!("初始化系统托盘失败: {err}");
                None
            }
        };

        let allow_close = Rc::new(Cell::new(false));
        let min_to_tray_flag = Rc::new(Cell::new(cfg.minimize_to_tray && tray.is_some()));
        let allow_close_cb = allow_close.clone();
        let min_to_tray_cb = min_to_tray_flag.clone();
        window.on_window_should_close(cx, move |window, _| {
            if allow_close_cb.get() || !min_to_tray_cb.get() {
                true
            } else {
                tray::hide_window_to_tray(window);
                false
            }
        });

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索玩家昵称 / Riot ID..."));
        let add_display_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("显示名（如 小明）"));
        let add_note = cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选）"));
        let add_riot_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("name#tag（LCU 查找）"));
        let admin_riot_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("name#tag（LCU 查找）"));
        let admin_edit_name = cx.new(|cx| InputState::new(window, cx).placeholder("显示名"));
        let admin_edit_note = cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选）"));
        let admin_override_platform =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 HN1 / CN"));
        let admin_override_game_id =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入数字对局 ID"));
        let cfg_min_matches = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("6")
                .default_value(roster_state.config.min_roster_matches.to_string())
        });
        let cfg_min_duration = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("300")
                .default_value(roster_state.config.min_duration_secs.to_string())
        });
        let cfg_perf_weight = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0.15")
                .default_value(roster_state.config.perf_weight.to_string())
        });
        let cfg_display_base = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("1500")
                .default_value(roster_state.config.display_base.to_string())
        });
        let cfg_display_scale = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("40")
                .default_value(roster_state.config.display_scale.to_string())
        });
        let cfg_server_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://127.0.0.1:8787")
                .default_value(cfg.server_url.clone())
        });
        let cfg_api_token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("MEMBER_TOKEN 或通用访问令牌")
                .default_value(cfg.api_token.clone())
        });
        let cfg_admin_token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ADMIN_TOKEN（校验通过后显示管理模块）")
                .default_value(cfg.admin_token.clone())
        });
        let cfg_uploader_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空则自动使用当前召唤师名")
                .default_value(cfg.uploader_name.clone())
        });
        let cfg_github_mirror_custom = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 https://mirror.example.com/ 或含 {url} 的模板")
                .default_value(cfg.github_mirror_custom_url.clone())
        });
        cfg_api_token.update(cx, |s, cx| s.set_masked(true, window, cx));
        cfg_admin_token.update(cx, |s, cx| s.set_masked(true, window, cx));

        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_keyword = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        let roster_query_sub = cx.subscribe_in(
            &add_riot_query,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if sanitize_riot_query(&state.read(cx).value()).is_empty() {
                        this.roster_lookup.invalidate();
                    }
                    cx.notify();
                }
            },
        );
        let admin_query_sub = cx.subscribe_in(
            &admin_riot_query,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if sanitize_riot_query(&state.read(cx).value()).is_empty() {
                        this.admin_lookup.invalidate();
                    }
                    cx.notify();
                }
            },
        );

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.active_drag.take().is_some() {
                cx.notify();
            }
        });
        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.cfg.theme == ThemePreference::System {
                let is_dark = this.cfg.theme.resolve_dark(window.appearance());
                theme::apply_theme(is_dark, this.cfg.accent, this.cfg.density, cx);
                cx.notify();
            }
        });

        let app_icon = decode_png_render_image(APP_ICON_PNG);
        let init_mirror_picker = cfg.github_mirror;
        let install_kind = updater::detect_install_kind();
        let initial_update = match updater::take_last_update_failure() {
            Some(err) => UpdateState {
                phase: UpdatePhase::Error,
                error: Some(err),
                ..UpdateState::default()
            },
            None => UpdateState::default(),
        };
        let runtime = RuntimeHandle::start(cfg.clone());
        let app = Self {
            cfg,
            active_tab: NavTab::Record,
            rail_open: true,
            dock_open: true,
            dock_tab: DockTab::Room,
            show_add_member_drawer: false,
            user_picked_player: false,
            active_drag: None,
            config_gen: 1,
            last_server_probe_seq: 0,
            icon_gen: 0,
            enrolling_puuids: HashSet::new(),
            runtime,
            single_instance,
            tray,
            app_icon,
            allow_close,
            min_to_tray_flag,
            lcu: LcuStatus::default(),
            server: ServerStatus::default(),
            admin_auth: AdminAuthStatus::default(),
            sync: SyncStatus::default(),
            update: initial_update,
            mirror_picker: init_mirror_picker,
            install_kind,
            roster: roster_state,
            record: RecordViewState::default(),
            room: RoomViewState::default(),
            icon_cache: HashMap::new(),
            asset_catalog: GameAssetCatalog::default(),
            expanded_player_id: None,
            admin_selected_player_id: None,
            admin_feedback: None,
            search_keyword: String::new(),
            roster_lookup: LookupState::default(),
            admin_lookup: LookupState::default(),
            friends: Vec::new(),
            friends_loading: false,
            friends_error: None,
            friends_show_all: false,
            settings_notice: None,
            cache_bytes,
            cache_files,
            search_input,
            add_display_name,
            add_note,
            add_riot_query,
            admin_riot_query,
            admin_edit_name,
            admin_edit_note,
            admin_override_platform,
            admin_override_game_id,
            cfg_min_matches,
            cfg_min_duration,
            cfg_perf_weight,
            cfg_display_base,
            cfg_display_scale,
            cfg_server_url,
            cfg_api_token,
            cfg_admin_token,
            cfg_uploader_name,
            cfg_github_mirror_custom,
            _subscriptions: vec![
                search_sub,
                roster_query_sub,
                admin_query_sub,
                activation_sub,
                appearance_sub,
            ],
        };
        app.start_event_pump(window, cx);
        app
    }

    fn start_event_pump(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(POLL_INTERVAL_MS))
                .await;
            let alive = this.update_in(cx, |app, window, cx| {
                let mut changed = false;
                while let Some(ev) = app.runtime.try_recv() {
                    app.handle_event(ev, window, cx);
                    changed = true;
                }
                let tray_actions = app
                    .tray
                    .as_ref()
                    .map(AppTray::poll_events)
                    .unwrap_or_default();
                for action in tray_actions {
                    app.handle_tray_action(action, window, cx);
                    changed = true;
                }
                if app.single_instance.poll_wake_signal() {
                    tray::restore_window_from_tray(window);
                    changed = true;
                }
                if let Some(expires_at) = app.record.error_expires_at {
                    if Instant::now() >= expires_at {
                        app.record.error = None;
                        app.record.error_expires_at = None;
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
    }

    fn handle_event(&mut self, ev: AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            AppEvent::LcuUpdated(status) => {
                let prev_puuid = self.lcu.summoner.as_ref().map(|s| s.puuid.clone());
                let next_puuid = status.summoner.as_ref().map(|s| s.puuid.clone());
                let account_or_conn_changed = self.lcu.connected != status.connected
                    || prev_puuid != next_puuid
                    || self.lcu.platform_id != status.platform_id;
                if account_or_conn_changed {
                    self.friends.clear();
                    self.friends_loading = false;
                    self.friends_error = None;
                    self.friends_show_all = false;
                    self.roster_lookup.invalidate();
                    self.admin_lookup.invalidate();
                    if !status.connected && self.room.mode == RoomMode::Live {
                        self.room.in_custom_lobby = false;
                        if !self.room.live_members.is_empty() {
                            self.room.live_members.clear();
                            self.invalidate_room_plans();
                        }
                    }
                }
                if status.connected {
                    let should_clear = self.record.error_expires_at.is_some()
                        || self
                            .record
                            .error
                            .as_deref()
                            .is_some_and(|e| e.contains("LOL") || e.contains("客户端"));
                    if should_clear {
                        self.record.error = None;
                        self.record.error_expires_at = None;
                    }
                }
                self.lcu = status;
                if account_or_conn_changed {
                    self.reconcile_default_record_player(false);
                }
                self.update_tray_tooltip();
            }
            AppEvent::ServerStatusUpdated {
                config_gen,
                probe_seq,
                status,
            } => {
                if config_gen != self.config_gen || probe_seq < self.last_server_probe_seq {
                    return;
                }
                self.last_server_probe_seq = probe_seq;
                let became_online = !self.server.connected && !status.checking && status.connected;
                let is_settled = !status.checking;
                let is_online = status.connected;
                self.server = status;
                if is_settled && is_online {
                    if !self.sync.running && self.sync.last_error_is_server_conn {
                        self.sync.last_error = None;
                        self.sync.last_error_is_server_conn = false;
                    }
                    if self.settings_notice.as_deref() == Some("配置已保存，正在校验连接与密钥...")
                    {
                        self.settings_notice = Some("服务端连接成功".to_string());
                    }
                } else if is_settled
                    && matches!(
                        self.settings_notice.as_deref(),
                        Some("配置已保存，正在校验连接与密钥...") | Some("服务端连接成功")
                    )
                {
                    self.settings_notice = None;
                }
                if became_online {
                    self.reconcile_default_record_player(false);
                }
            }
            AppEvent::AdminStatusUpdated { config_gen, status } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.admin_auth = status;
                if !self.admin_auth.verified && self.active_tab == NavTab::Admin {
                    self.active_tab = NavTab::Record;
                }
            }
            AppEvent::SyncUpdated {
                config_gen,
                status,
                inserted_matches,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                let finished_with_new = !status.running && inserted_matches > 0;
                self.sync = status;
                if finished_with_new {
                    self.reconcile_default_record_player(true);
                    if let Some((plat, gid)) = self.record.detail_target.clone() {
                        if self.record.loading_detail {
                            self.record.detail_dirty = true;
                        } else {
                            self.trigger_match_detail_reload(plat, gid);
                        }
                    }
                }
                self.update_tray_tooltip();
            }
            AppEvent::RosterUpdated {
                config_gen,
                roster,
                from_offline_cache,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.roster.apply_response(roster, from_offline_cache);
                self.sync_scoring_inputs(window, cx);
                let allow_fetch = !from_offline_cache && self.server.connected;
                if allow_fetch {
                    self.reconcile_default_record_player(false);
                    if let Some((plat, gid)) = self.record.detail_target.clone() {
                        if self.record.loading_detail {
                            self.record.detail_dirty = true;
                        } else if let Some(detail) = self.record.selected_match.as_ref() {
                            let roster_puuids: HashSet<&str> = self
                                .roster
                                .players
                                .iter()
                                .flat_map(|p| p.accounts.iter().map(|a| a.puuid.as_str()))
                                .filter(|s| !s.is_empty())
                                .collect();
                            let delta_changed = detail.deltas.iter().any(|d| {
                                !d.puuid.is_empty()
                                    && d.is_roster_member
                                        != roster_puuids.contains(d.puuid.as_str())
                            });
                            let participant_changed =
                                detail.match_data.participants.iter().any(|p| {
                                    if p.puuid.is_empty() {
                                        return false;
                                    }
                                    let was_member = detail
                                        .deltas
                                        .iter()
                                        .find(|d| d.puuid == p.puuid)
                                        .is_some_and(|d| d.is_roster_member);
                                    was_member != roster_puuids.contains(p.puuid.as_str())
                                });
                            if delta_changed || participant_changed {
                                self.trigger_match_detail_reload(plat, gid);
                            }
                        }
                    }
                }
                self.update_tray_tooltip();
            }
            AppEvent::RosterError { config_gen, error } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.roster.loading = false;
                self.roster.error = Some(error);
            }
            AppEvent::RecordLoaded {
                config_gen,
                req_id,
                query,
                result,
            } => {
                if config_gen != self.config_gen || req_id != self.record.record_req_id {
                    return;
                }
                self.record.loading_record = false;
                self.record.pending_record_query = None;
                match *result {
                    Ok(resp) => {
                        let mut keys: Vec<String> = resp
                            .matches
                            .iter()
                            .map(|m| format!("champ:{}", m.my_participant.champion_id))
                            .collect();
                        for e in &resp.entries {
                            if e.champion_id > 0 {
                                keys.push(format!("champ:{}", e.champion_id));
                            }
                        }
                        for c in &resp.champion_counts {
                            if c.champion_id > 0 {
                                keys.push(format!("champ:{}", c.champion_id));
                            }
                        }
                        self.record.selected_player_id = Some(resp.player.id.clone());
                        self.record.page = resp.page.max(1);
                        self.record.loaded_record_query = Some(query);
                        self.record.error = None;
                        self.record.error_expires_at = None;
                        self.record.record = Some(resp);
                        for key in keys {
                            self.request_missing_icon(key);
                        }
                    }
                    Err(err) => {
                        self.record.error = Some(err);
                        self.record.error_expires_at = None;
                    }
                }
            }
            AppEvent::MatchDetailLoaded {
                config_gen,
                req_id,
                platform_id,
                game_id,
                result,
            } => {
                if config_gen != self.config_gen || req_id != self.record.detail_req_id {
                    return;
                }
                self.record.loading_detail = false;
                match *result {
                    Ok(detail) => {
                        let keys = collect_match_icon_keys(&detail);
                        self.record.detail_target = Some((platform_id, game_id));
                        self.record.detail_error = None;
                        self.record.error = None;
                        self.record.error_expires_at = None;
                        self.record.selected_match = Some(detail);
                        for key in keys {
                            self.request_missing_icon(key);
                        }
                    }
                    Err(err) => {
                        self.record.detail_error = Some(err);
                    }
                }
                if self.record.detail_dirty {
                    self.record.detail_dirty = false;
                    if self.server.connected {
                        if let Some((plat, gid)) = self.record.detail_target.clone() {
                            self.trigger_match_detail_reload(plat, gid);
                        }
                    }
                }
            }
            AppEvent::MatchOverridden {
                config_gen,
                req_id,
                platform_id,
                game_id,
                result,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                let matches_req = req_id != 0 && req_id == self.record.detail_req_id;
                let matches_target = matches_req
                    || self.record.detail_target.as_ref() == Some(&(platform_id, game_id));
                if matches_req {
                    self.record.loading_detail = false;
                }
                match *result {
                    Ok(_) => {
                        if matches_target {
                            if let Some((plat, gid)) = self.record.detail_target.clone() {
                                self.trigger_match_detail_reload(plat, gid);
                            }
                        }
                        if let Some(pid) = self.record.selected_player_id.clone() {
                            self.request_player_record(
                                pid,
                                self.record.champion_filter,
                                self.record.page,
                                true,
                            );
                        }
                    }
                    Err(err) => {
                        if matches_req {
                            self.record.detail_error = Some(err);
                        }
                    }
                }
            }
            AppEvent::LobbyResolved {
                config_gen,
                req_id,
                in_custom_lobby,
                members,
                display_base,
                error,
            } => {
                if config_gen != self.config_gen || req_id < self.room.resolve_req_id {
                    return;
                }
                self.room.resolve_req_id = req_id;
                self.room.resolving = false;
                let lobby_changed = self.room.in_custom_lobby != in_custom_lobby
                    || self.room.live_members.len() != members.len()
                    || self
                        .room
                        .live_members
                        .iter()
                        .zip(members.iter())
                        .any(|(a, b)| {
                            a.puuid != b.puuid
                                || a.player_id != b.player_id
                                || a.is_roster_member != b.is_roster_member
                                || a.score != b.score
                        });
                self.room.in_custom_lobby = in_custom_lobby;
                if display_base > 0 {
                    self.roster.config.display_base = display_base;
                }
                self.room.live_members = members;
                if lobby_changed {
                    self.invalidate_room_plans();
                }
                if let Some(err) = error {
                    if self.room.mode == RoomMode::Live {
                        self.room.error = Some(err);
                    }
                } else if self.room.mode == RoomMode::Live {
                    self.room.error = None;
                }
                self.prune_room_constraints();
                self.update_tray_tooltip();
            }
            AppEvent::ActionFeedback {
                config_gen,
                scope,
                ok,
                message,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.apply_feedback(scope, ok, message);
            }
            AppEvent::EnrollFinished {
                config_gen,
                puuid,
                scope,
                ok,
                message,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.enrolling_puuids.remove(&puuid);
                self.apply_feedback(scope, ok, message);
            }
            AppEvent::SummonerLookedUp {
                target,
                seq,
                query,
                result,
            } => {
                let state = match target {
                    LookupTarget::RosterAdd => &mut self.roster_lookup,
                    LookupTarget::AdminBind => &mut self.admin_lookup,
                };
                if seq != state.seq {
                    return;
                }
                state.loading = false;
                state.query = query;
                match result {
                    Ok(snap) => {
                        state.error = None;
                        state.result = Some(snap);
                    }
                    Err(err) => {
                        state.result = None;
                        state.error = Some(err);
                    }
                }
            }
            AppEvent::FriendsLoaded {
                puuid,
                platform_id,
                result,
            } => {
                let matches_current = self.lcu.connected
                    && self.lcu.summoner.as_ref().is_some_and(|s| s.puuid == puuid)
                    && self.lcu.platform_id == platform_id;
                if !matches_current {
                    return;
                }
                self.friends_loading = false;
                match result {
                    Ok(list) => {
                        self.friends_error = None;
                        self.friends = list;
                    }
                    Err(err) => {
                        self.friends.clear();
                        self.friends_error = Some(err);
                    }
                }
            }
            AppEvent::IconLoaded {
                icon_gen,
                key,
                bytes,
            } => {
                if icon_gen != self.icon_gen {
                    return;
                }
                if let Some(rendered) = decode_png_render_image(&bytes) {
                    self.icon_cache.insert(key, rendered);
                }
            }
            AppEvent::AssetCatalogLoaded(catalog) => {
                self.asset_catalog = catalog;
                self.retry_missing_visible_icons();
            }
            AppEvent::UpdateStateChanged(state) => {
                self.update = state;
            }
            AppEvent::UpdateInstallerReady {
                task_id,
                version,
                installer_path,
                expected_sha256,
            } => {
                if self.update.phase != UpdatePhase::Installing
                    || self.update.active_task_id != Some(task_id)
                {
                    self.runtime.send(AppCommand::ReleaseUpdateLock { task_id });
                    return;
                }
                let path = std::path::Path::new(&installer_path);
                match updater::launch_installer_and_prepare_exit(
                    path,
                    &expected_sha256,
                    &version,
                    &self.install_kind,
                ) {
                    Ok(()) => {
                        tracing::info!("已启动 v{version} 安装程序，准备退出当前客户端");
                        self.allow_close.set(true);
                        cx.quit();
                    }
                    Err(err) => {
                        self.runtime.send(AppCommand::ReleaseUpdateLock { task_id });
                        self.update.phase = UpdatePhase::Error;
                        self.update.active_task_id = None;
                        self.update.message = None;
                        self.update.error = Some(err);
                    }
                }
            }
        }
    }

    fn handle_tray_action(
        &mut self,
        action: TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TrayAction::ShowWindow => {
                tray::restore_window_from_tray(window);
            }
            TrayAction::SyncNow => {
                self.runtime.send(AppCommand::SyncSelfMatches);
            }
            TrayAction::Quit => {
                self.allow_close.set(true);
                cx.quit();
            }
        }
    }

    fn update_tray_tooltip(&self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let tip = if self.sync.running {
            format!(
                "ZhenxinHex · 同步中 ({}/{})",
                self.sync.done, self.sync.total
            )
        } else if self.room.in_custom_lobby {
            format!(
                "ZhenxinHex · 自定义房间 {} 人",
                self.room.live_members.len()
            )
        } else if self.lcu.connected {
            format!(
                "ZhenxinHex · {} · {} 名单",
                self.lcu.phase_label(),
                self.roster.players.len()
            )
        } else {
            format!("ZhenxinHex · {} 名单", self.roster.players.len())
        };
        tray.set_tooltip(&tip);
    }

    fn sync_scoring_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = &self.roster.config;
        self.cfg_min_matches.update(cx, |s, cx| {
            s.set_value(c.min_roster_matches.to_string(), window, cx)
        });
        self.cfg_min_duration.update(cx, |s, cx| {
            s.set_value(c.min_duration_secs.to_string(), window, cx)
        });
        self.cfg_perf_weight.update(cx, |s, cx| {
            s.set_value(c.perf_weight.to_string(), window, cx)
        });
        self.cfg_display_base.update(cx, |s, cx| {
            s.set_value(c.display_base.to_string(), window, cx)
        });
        self.cfg_display_scale.update(cx, |s, cx| {
            s.set_value(c.display_scale.to_string(), window, cx)
        });
    }

    fn find_self_player_id(&self) -> Option<String> {
        let my_puuid = self.lcu.summoner.as_ref()?.puuid.as_str();
        if my_puuid.is_empty() {
            return None;
        }
        self.roster
            .players
            .iter()
            .find(|p| p.accounts.iter().any(|a| a.puuid == my_puuid))
            .map(|p| p.id.clone())
    }

    fn apply_feedback(&mut self, scope: FeedbackScope, ok: bool, message: String) {
        match scope {
            FeedbackScope::RecordDetail => {
                self.record.detail_feedback = Some((ok, message));
            }
            FeedbackScope::Admin => {
                self.admin_feedback = Some((ok, message));
            }
            FeedbackScope::Room => {
                if ok {
                    self.room.notice = Some(message);
                    self.room.error = None;
                } else {
                    self.room.error = Some(message);
                }
            }
            FeedbackScope::Roster => {
                if ok {
                    self.roster.error = None;
                    self.settings_notice = Some(message);
                } else {
                    self.roster.error = Some(message);
                }
            }
            FeedbackScope::Friends => {
                if ok {
                    self.friends_error = None;
                    self.settings_notice = Some(message);
                } else {
                    self.friends_error = Some(message);
                }
            }
            FeedbackScope::Global => {
                let keep_conn_notice = self.server.checking
                    || matches!(
                        self.settings_notice.as_deref(),
                        Some("配置已保存，正在校验连接与密钥...") | Some("服务端连接成功")
                    );
                if !keep_conn_notice {
                    self.settings_notice = Some(message.clone());
                }
                if !ok {
                    match self.active_tab {
                        NavTab::Admin => self.admin_feedback = Some((false, message)),
                        NavTab::Room => self.room.error = Some(message),
                        NavTab::Record => {
                            self.record.error = Some(message);
                            self.record.error_expires_at =
                                Some(Instant::now() + Duration::from_secs(TRANSIENT_ERROR_SECS));
                        }
                        NavTab::Roster => self.roster.error = Some(message),
                        NavTab::Settings => {}
                    }
                }
            }
        }
    }

    fn clear_record_selection(&mut self) {
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1).max(1);
        self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
        self.record.selected_player_id = None;
        self.record.record = None;
        self.record.pending_record_query = None;
        self.record.loaded_record_query = None;
        self.record.champion_filter = None;
        self.record.page = 1;
        self.record.selected_match = None;
        self.record.detail_target = None;
        self.record.detail_dirty = false;
        self.record.detail_feedback = None;
        self.record.detail_error = None;
        self.record.loading_record = false;
        self.record.loading_detail = false;
        self.record.error = None;
        self.record.error_expires_at = None;
    }

    fn trigger_match_detail_reload(&mut self, platform_id: String, game_id: i64) {
        self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
        let req_id = self.record.detail_req_id;
        self.record.detail_dirty = false;
        self.record.detail_target = Some((platform_id.clone(), game_id));
        self.record.loading_detail = true;
        self.runtime.send(AppCommand::LoadMatchDetail {
            config_gen: self.config_gen,
            req_id,
            platform_id,
            game_id,
        });
    }

    fn reconcile_default_record_player(&mut self, force_refresh: bool) {
        let allow_fetch = self.server.connected && !self.roster.from_offline_cache;
        if self.user_picked_player {
            if let Some(selected) = self.record.selected_player_id.clone() {
                let still_exists = self.roster.from_offline_cache
                    || self.roster.players.is_empty()
                    || self.roster.players.iter().any(|p| p.id == selected);
                if still_exists {
                    if allow_fetch {
                        let not_loaded = self
                            .record
                            .record
                            .as_ref()
                            .is_none_or(|r| r.player.id != selected);
                        if force_refresh || not_loaded {
                            self.request_player_record(
                                selected,
                                self.record.champion_filter,
                                self.record.page,
                                force_refresh,
                            );
                        }
                    }
                    return;
                }
            }
            self.user_picked_player = false;
        }

        if let Some(self_id) = self.find_self_player_id() {
            let id_changed = self.record.selected_player_id.as_deref() != Some(self_id.as_str());
            let champ = if id_changed {
                None
            } else {
                self.record.champion_filter
            };
            let page = if id_changed { 1 } else { self.record.page };
            if id_changed {
                self.record.record = None;
                self.record.loaded_record_query = None;
                self.record.pending_record_query = None;
                self.record.selected_player_id = Some(self_id.clone());
                self.record.champion_filter = None;
                self.record.page = 1;
                self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
                self.record.selected_match = None;
                self.record.detail_target = None;
                self.record.detail_dirty = false;
                self.record.detail_feedback = None;
                self.record.detail_error = None;
                self.record.loading_detail = false;
            }
            if allow_fetch {
                let not_loaded = self
                    .record
                    .record
                    .as_ref()
                    .is_none_or(|r| r.player.id != self_id);
                if force_refresh || id_changed || not_loaded {
                    self.request_player_record(self_id, champ, page, force_refresh);
                }
            }
            return;
        }

        if self.lcu.connected
            && self
                .lcu
                .summoner
                .as_ref()
                .is_some_and(|s| !s.puuid.is_empty())
        {
            self.clear_record_selection();
            return;
        }

        let current_valid = self
            .record
            .selected_player_id
            .as_deref()
            .is_some_and(|sid| {
                self.roster.from_offline_cache || self.roster.players.iter().any(|p| p.id == sid)
            });
        let fallback_id = if current_valid {
            self.record.selected_player_id.clone()
        } else {
            self.roster.players.first().map(|p| p.id.clone())
        };
        let Some(id) = fallback_id else {
            self.clear_record_selection();
            return;
        };
        let id_changed = self.record.selected_player_id.as_deref() != Some(id.as_str());
        let champ = if id_changed {
            None
        } else {
            self.record.champion_filter
        };
        let page = if id_changed { 1 } else { self.record.page };
        if id_changed {
            self.record.record = None;
            self.record.loaded_record_query = None;
            self.record.pending_record_query = None;
            self.record.selected_player_id = Some(id.clone());
            self.record.champion_filter = None;
            self.record.page = 1;
        }
        if allow_fetch {
            let not_loaded = self
                .record
                .record
                .as_ref()
                .is_none_or(|r| r.player.id != id);
            if force_refresh || id_changed || not_loaded {
                self.request_player_record(id, champ, page, force_refresh);
            }
        }
    }

    fn current_sidebar_layout(&self, viewport_width: f32) -> SidebarLayout {
        let (pref_rail, pref_dock) = if let Some(drag) = self.active_drag {
            match drag.side {
                ResizeSide::Left => (drag.preview_width, drag.other_actual_width),
                ResizeSide::Right => (drag.other_actual_width, drag.preview_width),
            }
        } else {
            (self.cfg.rail_width, self.cfg.dock_width)
        };
        solve_sidebar_layout(
            viewport_width,
            self.rail_open,
            self.dock_open,
            pref_rail,
            pref_dock,
        )
    }

    fn apply_resize_drag(&mut self, mouse_x: f32, viewport_width: f32) {
        let Some(mut drag) = self.active_drag else {
            return;
        };
        let layout = solve_sidebar_layout(
            viewport_width,
            self.rail_open,
            self.dock_open,
            self.cfg.rail_width,
            self.cfg.dock_width,
        );
        let side_still_open = match drag.side {
            ResizeSide::Left => layout.show_rail,
            ResizeSide::Right => layout.show_dock,
        };
        if !side_still_open {
            self.active_drag = None;
            return;
        }
        let both_open = layout.show_rail && layout.show_dock;
        drag.preview_width = compute_drag_width(drag, mouse_x, viewport_width, both_open);
        self.active_drag = Some(drag);
    }

    fn finish_resize_drag(&mut self, final_mouse_x: Option<f32>, viewport_width: f32) {
        let Some(mut drag) = self.active_drag.take() else {
            return;
        };
        let layout = solve_sidebar_layout(
            viewport_width,
            self.rail_open,
            self.dock_open,
            self.cfg.rail_width,
            self.cfg.dock_width,
        );
        let both_open = layout.show_rail && layout.show_dock;
        if let Some(mx) = final_mouse_x {
            drag.preview_width = compute_drag_width(drag, mx, viewport_width, both_open);
        }
        match drag.side {
            ResizeSide::Left => self.cfg.rail_width = drag.preview_width,
            ResizeSide::Right => self.cfg.dock_width = drag.preview_width,
        }
        self.cfg.sanitize_layout();
        if let Err(err) = save_config(&self.cfg) {
            tracing::warn!("保存侧栏宽度失败: {err}");
        }
    }

    fn request_missing_icon(&self, key: String) {
        if !self.icon_cache.contains_key(&key) {
            self.runtime.send(AppCommand::RequestIcon {
                icon_gen: self.icon_gen,
                key,
            });
        }
    }

    fn retry_missing_visible_icons(&self) {
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        let mut push_if_resolvable = |key: String| {
            if self.icon_cache.contains_key(&key) || !seen.insert(key.clone()) {
                return;
            }
            if is_icon_resolvable(&self.asset_catalog, &key) {
                keys.push(key);
            }
        };
        if let Some(rec) = &self.record.record {
            for m in &rec.matches {
                if m.my_participant.champion_id > 0 {
                    push_if_resolvable(format!("champ:{}", m.my_participant.champion_id));
                }
            }
            for e in &rec.entries {
                if e.champion_id > 0 {
                    push_if_resolvable(format!("champ:{}", e.champion_id));
                }
            }
            for c in &rec.champion_counts {
                if c.champion_id > 0 {
                    push_if_resolvable(format!("champ:{}", c.champion_id));
                }
            }
        }
        if let Some(detail) = &self.record.selected_match {
            for key in collect_match_icon_keys(detail) {
                push_if_resolvable(key);
            }
        }
        if !keys.is_empty() {
            self.runtime.send(AppCommand::RetryIcons {
                icon_gen: self.icon_gen,
                keys,
            });
        }
    }

    fn request_player_record(
        &mut self,
        id: String,
        champion_id: Option<i32>,
        page: usize,
        force: bool,
    ) {
        let page = page.max(1);
        let query = RecordQueryKey {
            player_id: id.clone(),
            champion_id,
            page,
            page_size: self.record.page_size,
        };
        if !force
            && (self.record.pending_record_query.as_ref() == Some(&query)
                || self.record.loaded_record_query.as_ref() == Some(&query))
        {
            return;
        }
        if self.record.selected_player_id.as_deref() != Some(id.as_str()) {
            self.record.record = None;
            self.record.loaded_record_query = None;
            self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
            self.record.selected_match = None;
            self.record.detail_target = None;
            self.record.detail_error = None;
            self.record.detail_dirty = false;
            self.record.detail_feedback = None;
            self.record.loading_detail = false;
        }
        self.record.selected_player_id = Some(id.clone());
        self.record.champion_filter = champion_id;
        self.record.page = page;
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1).max(1);
        let req_id = self.record.record_req_id;
        self.record.pending_record_query = Some(query);
        self.record.loading_record = true;
        self.record.error = None;
        self.record.error_expires_at = None;
        self.runtime.send(AppCommand::LoadPlayerRecord {
            config_gen: self.config_gen,
            req_id,
            id,
            champion_id,
            page,
            page_size: self.record.page_size,
        });
    }

    fn prune_room_constraints(&mut self) {
        let valid_keys: std::collections::HashSet<String> = self
            .room
            .active_members(&self.roster.players, self.roster.config.display_base)
            .into_iter()
            .map(|m| RoomViewState::member_key(&m))
            .collect();
        self.room
            .constraints
            .locked_blue
            .retain(|id| valid_keys.contains(id));
        self.room
            .constraints
            .locked_red
            .retain(|id| valid_keys.contains(id));
        self.room
            .constraints
            .same_team
            .retain(|(a, b)| valid_keys.contains(a) && valid_keys.contains(b));
        self.room
            .constraints
            .split_pairs
            .retain(|(a, b)| valid_keys.contains(a) && valid_keys.contains(b));
        self.room
            .score_overrides
            .retain(|k, _| valid_keys.contains(k));
        if let Some(pending) = &self.room.pending_pair_member {
            if !valid_keys.contains(pending) {
                self.room.pending_pair_member = None;
            }
        }
    }

    fn compute_room_plans(&mut self) {
        let members = self
            .room
            .active_members(&self.roster.players, self.roster.config.display_base);
        let base = self.roster.config.display_base;
        let scale = if self.roster.config.display_scale.is_finite()
            && self.roster.config.display_scale > 0.0
        {
            self.roster.config.display_scale
        } else {
            40.0
        };
        let balance_members: Vec<BalanceMember> = members
            .iter()
            .map(|m| {
                let key = RoomViewState::member_key(m);
                let eff_score = self.room.effective_score(m);
                let mu = if self.room.score_overrides.contains_key(&key) {
                    DEFAULT_MU + (eff_score - base) as f64 / scale
                } else {
                    m.mu
                };
                BalanceMember {
                    id: key,
                    name: m.display_name.clone(),
                    score: eff_score,
                    mu,
                    sigma: m.sigma.max(0.0),
                    is_roster_member: m.is_roster_member,
                }
            })
            .collect();
        match balance_teams(&balance_members, &self.room.constraints) {
            Ok(plans) => {
                self.room.error = None;
                self.room.notice = Some(format!("已生成 {} 套房间分队方案。", plans.len()));
                self.room.plans = plans;
                self.room.current_plan_idx = 0;
            }
            Err(err) => {
                self.room.plans.clear();
                self.room.current_plan_idx = 0;
                self.room.notice = None;
                self.room.error = Some(err.to_string());
            }
        }
    }

    fn copy_current_plan(&mut self, cx: &mut Context<Self>) {
        if let Some(plan) = self.room.plans.get(self.room.current_plan_idx) {
            let text = room::format_plan_for_clipboard(
                plan,
                self.room.current_plan_idx,
                self.room.plans.len(),
            );
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.room.error = None;
            self.room.notice = Some("已复制当前分队方案到剪贴板。".to_string());
        }
    }

    fn invalidate_room_plans(&mut self) {
        self.room.plans.clear();
        self.room.current_plan_idx = 0;
        self.room.notice = None;
    }

    fn request_resolve_live_lobby(&mut self) {
        self.room.resolving = true;
        self.runtime.send(AppCommand::ResolveLiveLobby);
    }

    fn next_config_gen(&mut self) -> u64 {
        self.config_gen = self.config_gen.wrapping_add(1);
        let has_admin = !self.cfg.admin_token.is_empty();
        self.admin_auth = AdminAuthStatus {
            configured: has_admin,
            verified: false,
            checking: has_admin && !self.cfg.server_url.is_empty(),
            error: None,
        };
        if self.active_tab == NavTab::Admin {
            self.active_tab = NavTab::Record;
        }
        self.config_gen
    }

    fn pick_pair_member(&mut self, key: String, is_same: bool) {
        match self.room.pending_pair_member.take() {
            None => {
                self.room.pending_pair_member = Some(key);
                self.room.notice = Some(if is_same {
                    "已选中第一位玩家，请再点击另一位玩家的「同队」或「拆开」。".to_string()
                } else {
                    "已选中第一位玩家，请再点击另一位玩家的「拆开」或「同队」。".to_string()
                });
            }
            Some(first) if first == key => {
                self.room.notice = Some("已取消配对选择。".to_string());
            }
            Some(first) => {
                self.invalidate_room_plans();
                let pair = (first, key);
                if is_same {
                    self.room.constraints.same_team.push(pair);
                    self.room.notice = Some("已添加「同队」约束。".to_string());
                } else {
                    self.room.constraints.split_pairs.push(pair);
                    self.room.notice = Some("已添加「拆开」约束。".to_string());
                }
                self.room.error = None;
            }
        }
    }

    fn toggle_lock_member(&mut self, key: String, target: i8) {
        self.room.constraints.locked_blue.retain(|id| id != &key);
        self.room.constraints.locked_red.retain(|id| id != &key);
        match target {
            1 => self.room.constraints.locked_blue.push(key),
            -1 => self.room.constraints.locked_red.push(key),
            _ => {}
        }
        self.invalidate_room_plans();
    }

    fn save_and_test_settings(&mut self, cx: &mut Context<Self>) {
        let url = self.cfg_server_url.read(cx).value().to_string();
        let token = self.cfg_api_token.read(cx).value().to_string();
        let admin_token = self.cfg_admin_token.read(cx).value().to_string();
        let uploader = self.cfg_uploader_name.read(cx).value().to_string();
        let next_url = url.trim().trim_end_matches('/').to_string();
        let next_token = token.trim().to_string();
        let next_admin = admin_token.trim().to_string();
        let next_uploader = uploader.trim().to_string();
        let endpoint_changed = self.cfg.server_url != next_url
            || self.cfg.api_token != next_token
            || (next_token.is_empty() && self.cfg.admin_token != next_admin);
        let admin_changed = self.cfg.admin_token != next_admin;
        let mut next_cfg = self.cfg.clone();
        next_cfg.server_url = next_url;
        next_cfg.api_token = next_token;
        next_cfg.admin_token = next_admin;
        next_cfg.uploader_name = next_uploader;
        match save_config(&next_cfg) {
            Ok(()) => {
                self.cfg = next_cfg;
                let config_gen = if endpoint_changed {
                    self.server = ServerStatus::default();
                    self.sync = SyncStatus::default();
                    self.roster = RosterState::default();
                    if let Some(resp) = load_roster_cache(&self.cfg.server_url) {
                        self.roster.apply_response(resp, true);
                    }
                    self.clear_record_selection();
                    self.enrolling_puuids.clear();
                    self.room.in_custom_lobby = false;
                    self.room.live_members.clear();
                    self.invalidate_room_plans();
                    self.last_server_probe_seq = 0;
                    self.next_config_gen()
                } else {
                    if admin_changed {
                        let has_admin = !self.cfg.admin_token.is_empty();
                        self.admin_auth = AdminAuthStatus {
                            configured: has_admin,
                            verified: false,
                            checking: has_admin && !self.cfg.server_url.is_empty(),
                            error: None,
                        };
                        if self.active_tab == NavTab::Admin {
                            self.active_tab = NavTab::Record;
                        }
                    }
                    self.config_gen
                };
                self.settings_notice = Some("配置已保存，正在校验连接与密钥...".to_string());
                self.runtime.send(AppCommand::ReloadConfig {
                    config_gen,
                    server_url: self.cfg.server_url.clone(),
                    token: self.cfg.api_token.clone(),
                    admin_token: self.cfg.admin_token.clone(),
                    auto_sync: self.cfg.auto_sync,
                    auto_enroll_self: self.cfg.auto_enroll_self,
                    uploader_name: self.cfg.uploader_name.clone(),
                });
            }
            Err(err) => {
                self.settings_notice = Some(format!("保存配置失败: {err}"));
            }
        }
    }

    fn close_match_detail(&mut self) {
        self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
        self.record.detail_target = None;
        self.record.selected_match = None;
        self.record.detail_dirty = false;
        self.record.detail_feedback = None;
        self.record.detail_error = None;
        self.record.loading_detail = false;
    }

    fn cycle_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let next = self.cfg.theme.cycled();
        self.set_theme_preference(next, window, cx);
    }

    fn set_theme_preference(
        &mut self,
        pref: ThemePreference,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.cfg.theme == pref {
            return;
        }
        self.cfg.theme = pref;
        let is_dark = self.cfg.theme.resolve_dark(window.appearance());
        theme::apply_theme(is_dark, self.cfg.accent, self.cfg.density, cx);
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存主题偏好失败: {err}"));
        }
    }

    fn set_accent_preset(&mut self, preset: AccentPreset, window: &Window, cx: &mut Context<Self>) {
        if self.cfg.accent == preset {
            return;
        }
        self.cfg.accent = preset;
        let is_dark = self.cfg.theme.resolve_dark(window.appearance());
        theme::apply_theme(is_dark, self.cfg.accent, self.cfg.density, cx);
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存主题色偏好失败: {err}"));
        }
    }

    fn set_density(&mut self, density: UiDensity, window: &Window, cx: &mut Context<Self>) {
        if self.cfg.density == density {
            return;
        }
        self.cfg.density = density;
        let is_dark = self.cfg.theme.resolve_dark(window.appearance());
        theme::apply_theme(is_dark, self.cfg.accent, self.cfg.density, cx);
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存展示密度偏好失败: {err}"));
        }
    }

    fn toggle_auto_sync(&mut self, enabled: bool) {
        let mut next_cfg = self.cfg.clone();
        next_cfg.auto_sync = enabled;
        if let Err(err) = save_config(&next_cfg) {
            self.settings_notice = Some(format!("保存自动同步偏好失败: {err}"));
            return;
        }
        self.cfg.auto_sync = enabled;
        self.runtime.send(AppCommand::UpdateSyncPreferences {
            auto_sync: enabled,
            auto_enroll_self: self.cfg.auto_enroll_self,
            uploader_name: self.cfg.uploader_name.clone(),
        });
    }

    fn toggle_auto_enroll(&mut self, enabled: bool) {
        let mut next_cfg = self.cfg.clone();
        next_cfg.auto_enroll_self = enabled;
        if let Err(err) = save_config(&next_cfg) {
            self.settings_notice = Some(format!("保存自动加入名单偏好失败: {err}"));
            return;
        }
        self.cfg.auto_enroll_self = enabled;
        self.runtime.send(AppCommand::UpdateSyncPreferences {
            auto_sync: self.cfg.auto_sync,
            auto_enroll_self: enabled,
            uploader_name: self.cfg.uploader_name.clone(),
        });
    }

    fn toggle_min_to_tray(&mut self, enabled: bool) {
        self.cfg.minimize_to_tray = enabled;
        self.min_to_tray_flag.set(enabled && self.tray.is_some());
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存托盘偏好失败: {err}"));
        } else if enabled && self.tray.is_none() {
            self.settings_notice = Some("系统托盘初始化失败，已降级为正常关闭窗口。".to_string());
        }
    }

    fn send_update_mirror_config(&self) {
        self.runtime.send(AppCommand::UpdateMirrorConfig {
            auto_check_update: self.cfg.auto_check_update,
            github_mirror: self.cfg.github_mirror,
            github_mirror_custom_url: self.cfg.github_mirror_custom_url.clone(),
        });
    }

    fn toggle_auto_check_update(&mut self, enabled: bool) {
        let mut next_cfg = self.cfg.clone();
        next_cfg.auto_check_update = enabled;
        if let Err(err) = save_config(&next_cfg) {
            self.settings_notice = Some(format!("保存自动检查更新偏好失败: {err}"));
            return;
        }
        self.cfg.auto_check_update = enabled;
        self.send_update_mirror_config();
    }

    fn select_github_mirror(&mut self, preset: GithubMirrorPreset) {
        if matches!(
            self.update.phase,
            UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
        ) {
            return;
        }
        if preset == GithubMirrorPreset::Custom {
            self.mirror_picker = GithubMirrorPreset::Custom;
            if self.cfg.github_mirror_custom_url.trim().is_empty() {
                self.settings_notice = Some("请填写自定义加速地址并点击保存后生效".to_string());
                return;
            }
            if self.cfg.github_mirror == GithubMirrorPreset::Custom {
                return;
            }
        } else if self.cfg.github_mirror == preset && self.mirror_picker == preset {
            return;
        }
        let mut next_cfg = self.cfg.clone();
        next_cfg.github_mirror = preset;
        if let Err(err) = save_config(&next_cfg) {
            self.settings_notice = Some(format!("保存 GitHub 加速节点失败: {err}"));
            return;
        }
        self.cfg.github_mirror = preset;
        self.mirror_picker = preset;
        self.send_update_mirror_config();
        self.settings_notice = Some(format!("已切换 GitHub 下载通道：{}", preset.label()));
    }

    fn save_github_mirror_custom(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.update.phase,
            UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
        ) {
            return;
        }
        let raw = self
            .cfg_github_mirror_custom
            .read(cx)
            .value()
            .trim()
            .to_string();
        let normalized = match config::validate_github_mirror_custom(&raw) {
            Ok(v) => v,
            Err(err) => {
                self.update.error = Some(err);
                return;
            }
        };
        let mut next_cfg = self.cfg.clone();
        next_cfg.github_mirror = GithubMirrorPreset::Custom;
        next_cfg.github_mirror_custom_url = normalized.clone();
        match save_config(&next_cfg) {
            Ok(()) => {
                self.cfg = next_cfg;
                self.mirror_picker = GithubMirrorPreset::Custom;
                self.send_update_mirror_config();
                if self.update.phase == UpdatePhase::Error {
                    self.update.phase = if self.update.release.is_some() {
                        UpdatePhase::Available
                    } else {
                        UpdatePhase::Idle
                    };
                }
                self.update.error = None;
                self.settings_notice = Some("已保存自定义 GitHub 加速地址".to_string());
            }
            Err(err) => {
                self.settings_notice = Some(format!("保存自定义加速地址失败: {err}"));
            }
        }
    }

    fn trigger_check_update(&mut self) {
        if matches!(
            self.update.phase,
            UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
        ) {
            return;
        }
        self.send_update_mirror_config();
        self.runtime
            .send(AppCommand::CheckForUpdate { manual: true });
    }

    fn trigger_install_update(&mut self) {
        if matches!(
            self.update.phase,
            UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
        ) {
            return;
        }
        let Some(release) = self.update.release.clone() else {
            return;
        };
        if let Some(reason) = self.install_kind.block_reason() {
            self.update.error = Some(reason.to_string());
            return;
        }
        if !release.official_verified {
            self.update.error = Some(
                "该版本尚未通过官方 GitHub API 与 .sha256 校验资产核验，请前往 GitHub Release 手动下载"
                    .to_string(),
            );
            return;
        }
        self.send_update_mirror_config();
        self.runtime
            .send(AppCommand::StartUpdateInstall { release });
    }

    fn open_update_release_page(&mut self) {
        let target = self
            .update
            .release
            .as_ref()
            .map(|r| r.html_url.as_str())
            .filter(|u| updater::is_official_release_page_url(u))
            .unwrap_or("https://github.com/JxQg/ZhenxinHex/releases");
        if let Err(err) = updater::open_release_page(target) {
            self.update.error = Some(err);
        }
    }

    fn clear_cache(&mut self) {
        match clear_asset_cache() {
            Ok((bytes, count)) => {
                self.icon_gen = self.icon_gen.wrapping_add(1).max(1);
                self.icon_cache.clear();
                self.cache_bytes = 0;
                self.cache_files = 0;
                self.runtime.send(AppCommand::ClearIconCache {
                    icon_gen: self.icon_gen,
                });
                self.settings_notice = Some(format!(
                    "已清理 {count} 个缓存文件（{:.2} MB）。",
                    bytes as f64 / (1024.0 * 1024.0)
                ));
            }
            Err(err) => {
                self.settings_notice = Some(format!("清理缓存失败: {err}"));
            }
        }
    }

    fn save_scoring_config(&mut self, cx: &mut Context<Self>) {
        let parse_err = |label: &str| format!("{label} 格式无效");
        let min_roster_matches = match self
            .cfg_min_matches
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
        {
            Ok(v) => v,
            Err(_) => {
                self.admin_feedback = Some((false, parse_err("最少名单人数")));
                return;
            }
        };
        let min_duration_secs = match self.cfg_min_duration.read(cx).value().trim().parse::<i32>() {
            Ok(v) => v,
            Err(_) => {
                self.admin_feedback = Some((false, parse_err("最短时长(秒)")));
                return;
            }
        };
        let perf_weight = match self.cfg_perf_weight.read(cx).value().trim().parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                self.admin_feedback = Some((false, parse_err("表现权重")));
                return;
            }
        };
        let display_base = match self.cfg_display_base.read(cx).value().trim().parse::<i32>() {
            Ok(v) => v,
            Err(_) => {
                self.admin_feedback = Some((false, parse_err("展示基准分")));
                return;
            }
        };
        let display_scale = match self
            .cfg_display_scale
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
        {
            Ok(v) => v,
            Err(_) => {
                self.admin_feedback = Some((false, parse_err("展示比例")));
                return;
            }
        };
        let config = ScoringConfig {
            min_roster_matches,
            min_duration_secs,
            perf_weight,
            display_base,
            display_scale,
            tau: self.roster.config.tau,
        };
        if let Err(err) = config.validate() {
            self.admin_feedback = Some((false, err));
            return;
        }
        self.admin_feedback = None;
        self.runtime
            .send(AppCommand::UpdateScoringConfig { config });
    }

    fn lookup_summoner_for(&mut self, target: LookupTarget, raw: String) {
        let query = sanitize_riot_query(&raw);
        let state = match target {
            LookupTarget::RosterAdd => &mut self.roster_lookup,
            LookupTarget::AdminBind => &mut self.admin_lookup,
        };
        state.invalidate();
        if query.is_empty() {
            state.error = Some("请输入 name#tag 后再查找。".to_string());
            return;
        }
        state.query = query.clone();
        state.loading = true;
        let seq = state.seq;
        self.runtime
            .send(AppCommand::LookupSummonerByName { target, seq, query });
    }

    fn lookup_summoner(&mut self, cx: &mut Context<Self>) {
        let raw = self.add_riot_query.read(cx).value().to_string();
        self.lookup_summoner_for(LookupTarget::RosterAdd, raw);
    }

    fn select_admin_player(
        &mut self,
        player_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.admin_selected_player_id.as_deref() == Some(player_id.as_str()) {
            self.admin_selected_player_id = None;
            return;
        }
        if let Some(player) = self.roster.players.iter().find(|p| p.id == player_id) {
            let name = player.display_name.clone();
            let note = player.note.clone();
            self.admin_edit_name
                .update(cx, |s, cx| s.set_value(name, window, cx));
            self.admin_edit_note
                .update(cx, |s, cx| s.set_value(note, window, cx));
        }
        self.admin_selected_player_id = Some(player_id);
    }

    fn save_admin_player(&mut self, player_id: String, cx: &mut Context<Self>) {
        let name = self.admin_edit_name.read(cx).value().trim().to_string();
        let note = self.admin_edit_note.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.admin_feedback = Some((false, "玩家显示名不能为空".to_string()));
            return;
        }
        self.admin_feedback = None;
        self.runtime.send(AppCommand::UpdatePlayer {
            player_id,
            display_name: Some(name),
            note: Some(note),
        });
    }

    fn override_admin_match(&mut self, manual_override: Option<bool>, cx: &mut Context<Self>) {
        let mut platform = self
            .admin_override_platform
            .read(cx)
            .value()
            .trim()
            .to_string();
        if platform.is_empty() {
            if !self.lcu.platform_id.is_empty() {
                platform = self.lcu.platform_id.clone();
            } else {
                self.admin_feedback = Some((false, "请输入大区代码（如 HN1 / CN）".to_string()));
                return;
            }
        }
        let game_id = match self
            .admin_override_game_id
            .read(cx)
            .value()
            .trim()
            .parse::<i64>()
        {
            Ok(id) if id > 0 => id,
            _ => {
                self.admin_feedback = Some((false, "对局 ID 须为正整数".to_string()));
                return;
            }
        };
        self.admin_feedback = None;
        self.runtime.send(AppCommand::OverrideMatch {
            config_gen: self.config_gen,
            req_id: 0,
            platform_id: platform,
            game_id,
            manual_override,
        });
    }

    fn create_player_from_lookup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_q = sanitize_riot_query(&self.add_riot_query.read(cx).value());
        if self.roster_lookup.loading {
            self.roster_lookup.error = Some("正在查找账号，请稍候...".to_string());
            return;
        }
        let Some(snap) = self.roster_lookup.result.clone() else {
            self.roster_lookup.error = Some("请先点击「LCU 查找」定位账号。".to_string());
            return;
        };
        if current_q.is_empty() || self.roster_lookup.query != current_q {
            self.roster_lookup.error =
                Some("输入框已变更，请重新点击「LCU 查找」后再新增。".to_string());
            return;
        }
        let display_name = self.add_display_name.read(cx).value().trim().to_string();
        let final_name = if display_name.is_empty() {
            snap.full_name()
        } else {
            display_name
        };
        let note_raw = self.add_note.read(cx).value().trim().to_string();
        let note = if note_raw.is_empty() {
            None
        } else {
            Some(note_raw)
        };
        let platform_id = self.lcu.platform_id.trim().to_string();
        if platform_id.is_empty() {
            self.roster_lookup.error = Some("尚未探测到所属大区，请稍后重试。".to_string());
            return;
        }
        if !self.enrolling_puuids.insert(snap.puuid.clone()) {
            self.roster_lookup.error = Some("该账号正在加入名单，请勿重复提交。".to_string());
            return;
        }
        self.runtime.send(AppCommand::CreatePlayer {
            scope: FeedbackScope::Roster,
            display_name: final_name,
            note,
            puuid: snap.puuid,
            platform_id,
            game_name: snap.game_name,
            tag_line: snap.tag_line,
        });
        self.roster_lookup.invalidate();
        self.add_display_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_note
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_riot_query
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn bind_lookup_to_player(
        &mut self,
        player_id: String,
        is_primary: bool,
        cx: &mut Context<Self>,
    ) {
        let current_q = sanitize_riot_query(&self.admin_riot_query.read(cx).value());
        if self.admin_lookup.loading {
            self.admin_lookup.error = Some("正在查找账号，请稍候...".to_string());
            return;
        }
        let Some(snap) = self.admin_lookup.result.clone() else {
            self.admin_lookup.error = Some("请先点击「LCU 查找」定位账号。".to_string());
            return;
        };
        if current_q.is_empty() || self.admin_lookup.query != current_q {
            self.admin_lookup.error =
                Some("输入框已变更，请重新点击「LCU 查找」后再绑定。".to_string());
            return;
        }
        let platform_id = self.lcu.platform_id.trim().to_string();
        if platform_id.is_empty() {
            self.admin_lookup.error = Some("尚未探测到所属大区，请稍后重试。".to_string());
            return;
        }
        self.runtime.send(AppCommand::BindAccount {
            player_id,
            puuid: snap.puuid,
            platform_id,
            game_name: snap.game_name,
            tag_line: snap.tag_line,
            is_primary,
        });
        self.admin_lookup.invalidate();
    }

    fn quick_add_lobby_member(&mut self, member: zhenxin_core::ResolvedLobbyMember) {
        if member.puuid.is_empty() {
            self.room.error = Some("该成员缺少有效 PUUID，无法加入名单。".to_string());
            return;
        }
        let platform_id = self.lcu.platform_id.trim().to_string();
        if platform_id.is_empty() {
            self.room.error = Some("尚未探测到所属大区，请稍后重试。".to_string());
            return;
        }
        if !self.enrolling_puuids.insert(member.puuid.clone()) {
            return;
        }
        let (game_name, tag_line) = member
            .account_label
            .rsplit_once('#')
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .unwrap_or_else(|| (member.account_label.clone(), String::new()));
        self.runtime.send(AppCommand::CreatePlayer {
            scope: FeedbackScope::Room,
            display_name: member.display_name,
            note: None,
            puuid: member.puuid,
            platform_id,
            game_name,
            tag_line,
        });
    }

    fn add_current_lcu_to_roster(&mut self, scope: FeedbackScope) {
        let Some(me) = self.lcu.summoner.clone() else {
            self.apply_feedback(scope, false, "未检测到正在运行的 LOL 客户端。".to_string());
            return;
        };
        if me.puuid.is_empty() {
            self.apply_feedback(
                scope,
                false,
                "当前召唤师缺少有效 PUUID，请稍后重试。".to_string(),
            );
            return;
        }
        let platform_id = self.lcu.platform_id.trim().to_string();
        if platform_id.is_empty() {
            self.apply_feedback(scope, false, "尚未探测到所属大区，请稍后重试。".to_string());
            return;
        }
        if !self.enrolling_puuids.insert(me.puuid.clone()) {
            return;
        }
        let display_name = me.full_name();
        self.runtime.send(AppCommand::AutoEnrollSelf {
            scope,
            display_name,
            puuid: me.puuid,
            platform_id,
            game_name: me.game_name,
            tag_line: me.tag_line,
        });
    }

    fn add_participant_to_roster(&mut self, target: ParticipantAddTarget) {
        if target.puuid.is_empty() {
            self.record.detail_feedback =
                Some((false, "该玩家缺少有效 PUUID，无法加入名单。".to_string()));
            return;
        }
        let platform_id = if !target.platform_id.trim().is_empty() {
            target.platform_id.trim().to_string()
        } else if !self.lcu.platform_id.trim().is_empty() {
            self.lcu.platform_id.trim().to_string()
        } else {
            self.record.detail_feedback =
                Some((false, "尚未探测到该玩家所属大区，请稍后重试。".to_string()));
            return;
        };
        if !self.enrolling_puuids.insert(target.puuid.clone()) {
            return;
        }
        let display_name = if !target.display_name.trim().is_empty() {
            target.display_name.trim().to_string()
        } else if !target.game_name.is_empty() && !target.tag_line.is_empty() {
            format!("{}#{}", target.game_name, target.tag_line)
        } else if !target.game_name.is_empty() {
            target.game_name.clone()
        } else {
            target.puuid.clone()
        };
        let game_name = if !target.game_name.is_empty() {
            target.game_name
        } else {
            display_name.clone()
        };
        self.record.detail_feedback = None;
        self.runtime.send(AppCommand::CreatePlayer {
            scope: FeedbackScope::RecordDetail,
            display_name,
            note: None,
            puuid: target.puuid,
            platform_id,
            game_name,
            tag_line: target.tag_line,
        });
    }

    fn add_friend_to_roster(&mut self, friend: FriendSnapshot) {
        if !self.lcu.connected {
            self.friends_error = Some("LOL 客户端已断开，请重新连接并刷新好友列表。".to_string());
            return;
        }
        if friend.puuid.is_empty() {
            self.friends_error = Some("该好友缺少有效 PUUID，无法添加。".to_string());
            return;
        }
        let platform_id = if !friend.platform_id.trim().is_empty() {
            friend.platform_id.trim().to_string()
        } else if !self.lcu.platform_id.trim().is_empty() {
            self.lcu.platform_id.trim().to_string()
        } else {
            self.friends_error = Some("尚未探测到所属大区，请稍后重试。".to_string());
            return;
        };
        if !self.enrolling_puuids.insert(friend.puuid.clone()) {
            return;
        }
        let display_name = friend.full_name();
        let game_name = if !friend.game_name.is_empty() {
            friend.game_name
        } else {
            friend.display_name
        };
        self.runtime.send(AppCommand::CreatePlayer {
            scope: FeedbackScope::Friends,
            display_name,
            note: None,
            puuid: friend.puuid,
            platform_id,
            game_name,
            tag_line: friend.tag_line,
        });
    }
}

impl Render for ZhenxinApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = self.cfg.theme.resolve_dark(window.appearance());
        let palette = theme::Palette::for_mode(is_dark, self.cfg.accent);
        let density = theme::DensityMetrics::for_density(self.cfg.density);
        let admin_verified = self.admin_auth.verified;
        if !admin_verified && self.active_tab == NavTab::Admin {
            self.active_tab = NavTab::Record;
        }
        let is_admin = admin_verified;
        let can_add_member = self.server.connected && self.server.role.is_some();
        let viewport_w = f32::from(window.viewport_size().width);
        let viewport_h = f32::from(window.viewport_size().height);
        let layout = self.current_sidebar_layout(viewport_w);
        let (rail_width, dock_width) = (layout.rail_width, layout.dock_width);
        let entity = cx.entity();

        let e_nav = entity.clone();
        let e_rail_t = entity.clone();
        let e_dock_t = entity.clone();
        let e_theme = entity.clone();
        let tb = titlebar::render_titlebar(
            self.app_icon.as_ref(),
            self.active_tab,
            self.room.in_custom_lobby,
            admin_verified,
            self.rail_open,
            self.dock_open,
            palette,
            density,
            self.cfg.theme,
            is_dark,
            self.roster.from_offline_cache,
            move |tab, _w, cx| {
                e_nav.update(cx, |this, cx| {
                    this.active_tab = tab;
                    if tab != NavTab::Record {
                        this.close_match_detail();
                    }
                    if tab == NavTab::Room && this.room.mode == RoomMode::Live {
                        this.request_resolve_live_lobby();
                    } else if tab == NavTab::Roster
                        && this.lcu.connected
                        && this.friends.is_empty()
                        && !this.friends_loading
                    {
                        this.friends_loading = true;
                        this.friends_error = None;
                        this.runtime.send(AppCommand::LoadFriends);
                    }
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_rail_t.update(cx, |this, cx| {
                    this.rail_open = !this.rail_open;
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_dock_t.update(cx, |this, cx| {
                    this.dock_open = !this.dock_open;
                    if this.dock_open
                        && this.dock_tab == DockTab::Friends
                        && this.lcu.connected
                        && this.friends.is_empty()
                        && !this.friends_loading
                    {
                        this.friends_loading = true;
                        this.friends_error = None;
                        this.runtime.send(AppCommand::LoadFriends);
                    }
                    cx.notify();
                });
            },
            move |w, cx| {
                e_theme.update(cx, |this, cx| {
                    this.cycle_theme(w, cx);
                    cx.notify();
                });
            },
        );

        let e_rail_sel = entity.clone();
        let e_rail_self = entity.clone();
        let e_rail_add_self = entity.clone();
        let e_rail_add = entity.clone();
        let rail = sidebar::render_roster_rail(
            rail_width,
            &self.roster.players,
            self.lcu.summoner.as_ref(),
            self.record.selected_player_id.as_deref(),
            matches!(self.active_tab, NavTab::Record | NavTab::Roster),
            &self.search_input,
            &self.search_keyword,
            can_add_member,
            &self.enrolling_puuids,
            palette,
            density,
            move |pid, _w, cx| {
                e_rail_sel.update(cx, |this, cx| {
                    this.user_picked_player = true;
                    this.active_tab = NavTab::Record;
                    this.request_player_record(pid, None, 1, false);
                    cx.notify();
                });
            },
            move |pid, _w, cx| {
                e_rail_self.update(cx, |this, cx| {
                    this.user_picked_player = false;
                    this.active_tab = NavTab::Record;
                    this.request_player_record(pid, None, 1, false);
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_rail_add_self.update(cx, |this, cx| {
                    this.add_current_lcu_to_roster(FeedbackScope::Global);
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_rail_add.update(cx, |this, cx| {
                    this.active_tab = NavTab::Roster;
                    this.show_add_member_drawer = true;
                    cx.notify();
                });
            },
        );

        let e_d_tab = entity.clone();
        let e_d_rr = entity.clone();
        let e_d_go = entity.clone();
        let e_d_rf = entity.clone();
        let e_d_fall = entity.clone();
        let e_d_af = entity.clone();
        let dock_panel = dock::render_dock(
            dock_width,
            self.dock_tab,
            &self.room,
            &self.roster.players,
            &self.friends,
            self.friends_loading,
            self.friends_error.as_deref(),
            self.friends_show_all,
            self.lcu.connected,
            can_add_member,
            &self.enrolling_puuids,
            &self.search_keyword,
            palette,
            density,
            dock::DockCallbacks {
                on_select_tab: Rc::new(move |tab, _w, cx| {
                    e_d_tab.update(cx, |this, cx| {
                        this.dock_tab = tab;
                        if tab == DockTab::Friends
                            && this.lcu.connected
                            && this.friends.is_empty()
                            && !this.friends_loading
                        {
                            this.friends_loading = true;
                            this.friends_error = None;
                            this.runtime.send(AppCommand::LoadFriends);
                        } else if tab == DockTab::Room && this.lcu.connected {
                            this.request_resolve_live_lobby();
                        }
                        cx.notify();
                    });
                }),
                on_refresh_room: Rc::new(move |_w, cx| {
                    e_d_rr.update(cx, |this, cx| {
                        this.request_resolve_live_lobby();
                        cx.notify();
                    });
                }),
                on_go_room: Rc::new(move |_w, cx| {
                    e_d_go.update(cx, |this, cx| {
                        this.active_tab = NavTab::Room;
                        if this.room.mode == RoomMode::Live {
                            this.request_resolve_live_lobby();
                        }
                        cx.notify();
                    });
                }),
                on_refresh_friends: Rc::new(move |_w, cx| {
                    e_d_rf.update(cx, |this, cx| {
                        this.friends_loading = true;
                        this.friends_error = None;
                        this.runtime.send(AppCommand::LoadFriends);
                        cx.notify();
                    });
                }),
                on_toggle_friends_all: Rc::new(move |_w, cx| {
                    e_d_fall.update(cx, |this, cx| {
                        this.friends_show_all = !this.friends_show_all;
                        cx.notify();
                    });
                }),
                on_add_friend: Rc::new(move |friend, _w, cx| {
                    e_d_af.update(cx, |this, cx| {
                        this.add_friend_to_roster(friend);
                        cx.notify();
                    });
                }),
            },
        );

        let e_sb_sync = entity.clone();
        let e_sb_ref = entity.clone();
        let e_sb_upd = entity.clone();
        let status_bar = statusbar::render_statusbar(
            &self.lcu,
            &self.server,
            admin_verified,
            &self.sync,
            &self.update,
            palette,
            density,
            move |_w, cx| {
                e_sb_sync.update(cx, |this, cx| {
                    this.runtime.send(AppCommand::SyncSelfMatches);
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_sb_ref.update(cx, |this, cx| {
                    this.roster.loading = true;
                    this.runtime.send(AppCommand::RefreshRoster);
                    cx.notify();
                });
            },
            move |_w, cx| {
                e_sb_upd.update(cx, |this, cx| {
                    this.close_match_detail();
                    this.active_tab = NavTab::Settings;
                    cx.notify();
                });
            },
        );

        let content = match self.active_tab {
            NavTab::Record => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e10 = entity.clone();
                record::render_record_view(
                    &self.record,
                    &self.icon_cache,
                    &self.asset_catalog,
                    &self.roster.players,
                    self.lcu.summoner.as_ref(),
                    can_add_member,
                    &self.enrolling_puuids,
                    palette,
                    density,
                    record::RecordCallbacks {
                        on_select_sample: Rc::new(move |limit, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.record.sample_limit = limit;
                                cx.notify();
                            });
                        }),
                        on_filter_champion: Rc::new(move |champ, _w, cx| {
                            e2.update(cx, |this, cx| {
                                if let Some(id) = this.record.selected_player_id.clone() {
                                    this.request_player_record(id, champ, 1, false);
                                    cx.notify();
                                }
                            });
                        }),
                        on_change_page: Rc::new(move |page, _w, cx| {
                            e3.update(cx, |this, cx| {
                                if let Some(id) = this.record.selected_player_id.clone() {
                                    let champ = this.record.champion_filter;
                                    this.request_player_record(id, champ, page, false);
                                    cx.notify();
                                }
                            });
                        }),
                        on_select_match: Rc::new(move |plat, gid, _w, cx| {
                            e4.update(cx, |this, cx| {
                                let same_target = this.record.detail_target.as_ref()
                                    == Some(&(plat.clone(), gid));
                                if same_target && !this.record.loading_detail {
                                    this.close_match_detail();
                                    cx.notify();
                                    return;
                                }
                                if !same_target {
                                    this.record.selected_match = None;
                                    this.record.detail_feedback = None;
                                    this.record.detail_anim_seq =
                                        this.record.detail_anim_seq.wrapping_add(1).max(1);
                                }
                                this.record.detail_error = None;
                                this.trigger_match_detail_reload(plat, gid);
                                cx.notify();
                            });
                        }),
                        on_sync_self: Rc::new(move |_w, cx| {
                            e5.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::SyncSelfMatches);
                                cx.notify();
                            });
                        }),
                        on_add_self: Rc::new(move |_w, cx| {
                            e10.update(cx, |this, cx| {
                                this.add_current_lcu_to_roster(FeedbackScope::Global);
                                cx.notify();
                            });
                        }),
                    },
                )
            }
            NavTab::Roster => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e6 = entity.clone();
                let e7 = entity.clone();
                let e8 = entity.clone();
                let e9 = entity.clone();
                let roster_query_matches = !self.roster_lookup.query.is_empty()
                    && sanitize_riot_query(&self.add_riot_query.read(cx).value())
                        == self.roster_lookup.query;
                roster::render_roster_view(
                    &self.roster,
                    self.expanded_player_id.as_deref(),
                    self.record.selected_player_id.as_deref(),
                    &self.search_keyword,
                    self.show_add_member_drawer,
                    &self.roster_lookup,
                    roster_query_matches,
                    self.lcu.summoner.as_ref(),
                    can_add_member,
                    &self.enrolling_puuids,
                    self.sync.running,
                    roster::RosterInputs {
                        search_input: &self.search_input,
                        add_display_name: &self.add_display_name,
                        add_note: &self.add_note,
                        add_riot_query: &self.add_riot_query,
                    },
                    palette,
                    density,
                    roster::RosterCallbacks {
                        on_open_record: Rc::new(move |pid, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.user_picked_player = true;
                                this.active_tab = NavTab::Record;
                                this.request_player_record(pid, None, 1, false);
                                cx.notify();
                            });
                        }),
                        on_toggle_expand: Rc::new(move |pid, _w, cx| {
                            e2.update(cx, |this, cx| {
                                if this.expanded_player_id.as_deref() == Some(pid.as_str()) {
                                    this.expanded_player_id = None;
                                } else {
                                    this.expanded_player_id = Some(pid);
                                }
                                cx.notify();
                            });
                        }),
                        on_sync_roster: Rc::new(move |_w, cx| {
                            e3.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::SyncRosterMatches);
                                cx.notify();
                            });
                        }),
                        on_refresh: Rc::new(move |_w, cx| {
                            e4.update(cx, |this, cx| {
                                this.roster.loading = true;
                                this.runtime.send(AppCommand::RefreshRoster);
                                cx.notify();
                            });
                        }),
                        on_toggle_add_drawer: Rc::new(move |_w, cx| {
                            e5.update(cx, |this, cx| {
                                this.show_add_member_drawer = !this.show_add_member_drawer;
                                cx.notify();
                            });
                        }),
                        on_open_friends_dock: Rc::new(move |_w, cx| {
                            e6.update(cx, |this, cx| {
                                this.dock_open = true;
                                this.dock_tab = DockTab::Friends;
                                if this.lcu.connected
                                    && this.friends.is_empty()
                                    && !this.friends_loading
                                {
                                    this.friends_loading = true;
                                    this.friends_error = None;
                                    this.runtime.send(AppCommand::LoadFriends);
                                }
                                cx.notify();
                            });
                        }),
                        on_lookup_riot: Rc::new(move |_w, cx| {
                            e7.update(cx, |this, cx| {
                                this.lookup_summoner(cx);
                                cx.notify();
                            });
                        }),
                        on_create_player: Rc::new(move |w, cx| {
                            e8.update(cx, |this, cx| {
                                this.create_player_from_lookup(w, cx);
                                cx.notify();
                            });
                        }),
                        on_add_current_lcu: Rc::new(move |_w, cx| {
                            e9.update(cx, |this, cx| {
                                this.add_current_lcu_to_roster(FeedbackScope::Roster);
                                cx.notify();
                            });
                        }),
                    },
                )
            }
            NavTab::Admin => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e6 = entity.clone();
                let e7 = entity.clone();
                let e8 = entity.clone();
                let e9 = entity.clone();
                let e10 = entity.clone();
                let e11 = entity.clone();
                let admin_query_matches = !self.admin_lookup.query.is_empty()
                    && sanitize_riot_query(&self.admin_riot_query.read(cx).value())
                        == self.admin_lookup.query;
                admin::render_admin_view(
                    &self.admin_auth,
                    &self.roster,
                    self.admin_selected_player_id.as_deref(),
                    &self.search_keyword,
                    &self.admin_lookup,
                    admin_query_matches,
                    self.admin_feedback
                        .as_ref()
                        .map(|(ok, msg)| (*ok, msg.as_str())),
                    admin::AdminInputs {
                        cfg_min_matches: &self.cfg_min_matches,
                        cfg_min_duration: &self.cfg_min_duration,
                        cfg_perf_weight: &self.cfg_perf_weight,
                        cfg_display_base: &self.cfg_display_base,
                        cfg_display_scale: &self.cfg_display_scale,
                        riot_query: &self.admin_riot_query,
                        edit_name: &self.admin_edit_name,
                        edit_note: &self.admin_edit_note,
                        override_platform: &self.admin_override_platform,
                        override_game_id: &self.admin_override_game_id,
                    },
                    palette,
                    density,
                    admin::AdminCallbacks {
                        on_reverify_admin: Rc::new(move |_w, cx| {
                            e1.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::VerifyAdminKey);
                                cx.notify();
                            });
                        }),
                        on_refresh_roster: Rc::new(move |_w, cx| {
                            e2.update(cx, |this, cx| {
                                this.roster.loading = true;
                                this.runtime.send(AppCommand::RefreshRoster);
                                cx.notify();
                            });
                        }),
                        on_recompute: Rc::new(move |_w, cx| {
                            e3.update(cx, |this, cx| {
                                this.admin_feedback = None;
                                this.runtime.send(AppCommand::RecomputeRatings);
                                cx.notify();
                            });
                        }),
                        on_save_config: Rc::new(move |_w, cx| {
                            e4.update(cx, |this, cx| {
                                this.save_scoring_config(cx);
                                cx.notify();
                            });
                        }),
                        on_lookup_riot: Rc::new(move |_w, cx| {
                            e5.update(cx, |this, cx| {
                                let raw = this.admin_riot_query.read(cx).value().to_string();
                                this.lookup_summoner_for(LookupTarget::AdminBind, raw);
                                cx.notify();
                            });
                        }),
                        on_select_player: Rc::new(move |pid, w, cx| {
                            e6.update(cx, |this, cx| {
                                this.select_admin_player(pid, w, cx);
                                cx.notify();
                            });
                        }),
                        on_update_player: Rc::new(move |pid, _w, cx| {
                            e7.update(cx, |this, cx| {
                                this.save_admin_player(pid, cx);
                                cx.notify();
                            });
                        }),
                        on_bind_account: Rc::new(move |pid, is_primary, _w, cx| {
                            e8.update(cx, |this, cx| {
                                this.bind_lookup_to_player(pid, is_primary, cx);
                                cx.notify();
                            });
                        }),
                        on_unbind_account: Rc::new(move |puuid, pid, _w, cx| {
                            e9.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::UnbindAccount {
                                    puuid,
                                    player_id: pid,
                                });
                                cx.notify();
                            });
                        }),
                        on_delete_player: Rc::new(move |pid, name, _w, cx| {
                            e10.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::DeletePlayer {
                                    player_id: pid,
                                    display_name: name,
                                });
                                cx.notify();
                            });
                        }),
                        on_override_match: Rc::new(move |ov, _w, cx| {
                            e11.update(cx, |this, cx| {
                                this.override_admin_match(ov, cx);
                                cx.notify();
                            });
                        }),
                    },
                )
            }
            NavTab::Room => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e6 = entity.clone();
                let e7 = entity.clone();
                let e8 = entity.clone();
                let e9 = entity.clone();
                let e10 = entity.clone();
                let e11 = entity.clone();
                let e12 = entity.clone();
                let e13 = entity.clone();
                let e14 = entity.clone();
                let e15 = entity.clone();
                room::render_room_view(
                    &self.room,
                    &self.roster.players,
                    self.roster.config.display_base,
                    can_add_member,
                    &self.enrolling_puuids,
                    palette,
                    density,
                    room::RoomCallbacks {
                        on_switch_mode: Rc::new(move |mode, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.room.mode = mode;
                                this.invalidate_room_plans();
                                this.room.error = None;
                                this.room.pending_pair_member = None;
                                this.prune_room_constraints();
                                if mode == RoomMode::Live {
                                    this.request_resolve_live_lobby();
                                }
                                cx.notify();
                            });
                        }),
                        on_refresh_live: Rc::new(move |_w, cx| {
                            e2.update(cx, |this, cx| {
                                this.request_resolve_live_lobby();
                                cx.notify();
                            });
                        }),
                        on_toggle_offline_player: Rc::new(move |pid, _w, cx| {
                            e3.update(cx, |this, cx| {
                                if let Some(pos) = this
                                    .room
                                    .selected_offline_ids
                                    .iter()
                                    .position(|id| id == &pid)
                                {
                                    this.room.selected_offline_ids.remove(pos);
                                } else if this.room.selected_offline_ids.len() < 10 {
                                    this.room.selected_offline_ids.push(pid);
                                }
                                this.invalidate_room_plans();
                                this.prune_room_constraints();
                                cx.notify();
                            });
                        }),
                        on_clear_offline: Rc::new(move |_w, cx| {
                            e4.update(cx, |this, cx| {
                                this.room.selected_offline_ids.clear();
                                this.invalidate_room_plans();
                                this.prune_room_constraints();
                                cx.notify();
                            });
                        }),
                        on_toggle_lock: Rc::new(move |key, target, _w, cx| {
                            e5.update(cx, |this, cx| {
                                this.toggle_lock_member(key, target);
                                cx.notify();
                            });
                        }),
                        on_pick_pair: Rc::new(move |key, is_same, _w, cx| {
                            e6.update(cx, |this, cx| {
                                this.pick_pair_member(key, is_same);
                                cx.notify();
                            });
                        }),
                        on_remove_constraint: Rc::new(move |is_same, idx, _w, cx| {
                            e7.update(cx, |this, cx| {
                                if is_same {
                                    if idx < this.room.constraints.same_team.len() {
                                        this.room.constraints.same_team.remove(idx);
                                        this.invalidate_room_plans();
                                    }
                                } else if idx < this.room.constraints.split_pairs.len() {
                                    this.room.constraints.split_pairs.remove(idx);
                                    this.invalidate_room_plans();
                                }
                                cx.notify();
                            });
                        }),
                        on_clear_constraints: Rc::new(move |_w, cx| {
                            e8.update(cx, |this, cx| {
                                this.room.constraints = Default::default();
                                this.room.pending_pair_member = None;
                                this.invalidate_room_plans();
                                this.room.notice = Some("已清空所有分队约束。".to_string());
                                cx.notify();
                            });
                        }),
                        on_nudge_score: Rc::new(move |key, delta, _w, cx| {
                            e9.update(cx, |this, cx| {
                                let members = this.room.active_members(
                                    &this.roster.players,
                                    this.roster.config.display_base,
                                );
                                let current = members
                                    .iter()
                                    .find(|m| RoomViewState::member_key(m) == key)
                                    .map(|m| this.room.effective_score(m))
                                    .unwrap_or(this.roster.config.display_base);
                                let next = (current + delta).clamp(100, 4000);
                                this.room.score_overrides.insert(key, next);
                                this.invalidate_room_plans();
                                cx.notify();
                            });
                        }),
                        on_reset_score: Rc::new(move |key, _w, cx| {
                            e10.update(cx, |this, cx| {
                                this.room.score_overrides.remove(&key);
                                this.invalidate_room_plans();
                                cx.notify();
                            });
                        }),
                        on_quick_add_roster: Rc::new(move |member, _w, cx| {
                            e11.update(cx, |this, cx| {
                                this.quick_add_lobby_member(member);
                                cx.notify();
                            });
                        }),
                        on_compute: Rc::new(move |_w, cx| {
                            e12.update(cx, |this, cx| {
                                this.compute_room_plans();
                                cx.notify();
                            });
                        }),
                        on_cycle_plan: Rc::new(move |delta, _w, cx| {
                            e13.update(cx, |this, cx| {
                                let len = this.room.plans.len();
                                if len > 0 {
                                    let idx = (this.room.current_plan_idx as i64 + delta as i64)
                                        .rem_euclid(len as i64)
                                        as usize;
                                    this.room.current_plan_idx = idx;
                                    cx.notify();
                                }
                            });
                        }),
                        on_copy_plan: Rc::new(move |_w, cx| {
                            e14.update(cx, |this, cx| {
                                this.copy_current_plan(cx);
                                cx.notify();
                            });
                        }),
                        on_select_plan: Rc::new(move |idx, _w, cx| {
                            e15.update(cx, |this, cx| {
                                if idx < this.room.plans.len() {
                                    this.room.current_plan_idx = idx;
                                    cx.notify();
                                }
                            });
                        }),
                    },
                )
            }
            NavTab::Settings => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e6 = entity.clone();
                let e7 = entity.clone();
                let e8 = entity.clone();
                let e9 = entity.clone();
                let e10 = entity.clone();
                let e11 = entity.clone();
                let e12 = entity.clone();
                let e13 = entity.clone();
                let e14 = entity.clone();
                let e15 = entity.clone();
                let e16 = entity.clone();
                let e17 = entity.clone();
                settings::render_settings_view(
                    &self.cfg,
                    is_dark,
                    &self.server,
                    &self.admin_auth,
                    &self.update,
                    self.mirror_picker,
                    &self.install_kind,
                    self.cache_bytes,
                    self.cache_files,
                    self.settings_notice.as_deref(),
                    settings::SettingsInputs {
                        server_url: &self.cfg_server_url,
                        api_token: &self.cfg_api_token,
                        admin_token: &self.cfg_admin_token,
                        uploader_name: &self.cfg_uploader_name,
                        github_mirror_custom_url: &self.cfg_github_mirror_custom,
                    },
                    palette,
                    density,
                    settings::SettingsCallbacks {
                        on_save_and_test: Rc::new(move |_w, cx| {
                            e1.update(cx, |this, cx| {
                                this.save_and_test_settings(cx);
                                cx.notify();
                            });
                        }),
                        on_test_only: Rc::new(move |_w, cx| {
                            e2.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::TestServerConnection);
                                cx.notify();
                            });
                        }),
                        on_verify_admin: Rc::new(move |_w, cx| {
                            e9.update(cx, |this, cx| {
                                let url = this
                                    .cfg_server_url
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .trim_end_matches('/')
                                    .to_string();
                                let admin_token =
                                    this.cfg_admin_token.read(cx).value().trim().to_string();
                                if url != this.cfg.server_url || admin_token != this.cfg.admin_token
                                {
                                    this.save_and_test_settings(cx);
                                } else {
                                    this.runtime.send(AppCommand::VerifyAdminKey);
                                }
                                cx.notify();
                            });
                        }),
                        on_select_theme: Rc::new(move |mode, w, cx| {
                            e3.update(cx, |this, cx| {
                                this.set_theme_preference(mode, w, cx);
                                cx.notify();
                            });
                        }),
                        on_select_accent: Rc::new(move |preset, w, cx| {
                            e10.update(cx, |this, cx| {
                                this.set_accent_preset(preset, w, cx);
                                cx.notify();
                            });
                        }),
                        on_select_density: Rc::new(move |mode, w, cx| {
                            e11.update(cx, |this, cx| {
                                this.set_density(mode, w, cx);
                                cx.notify();
                            });
                        }),
                        on_toggle_auto_sync: Rc::new(move |enabled, _w, cx| {
                            e4.update(cx, |this, cx| {
                                this.toggle_auto_sync(enabled);
                                cx.notify();
                            });
                        }),
                        on_toggle_auto_enroll: Rc::new(move |enabled, _w, cx| {
                            e8.update(cx, |this, cx| {
                                this.toggle_auto_enroll(enabled);
                                cx.notify();
                            });
                        }),
                        on_toggle_min_to_tray: Rc::new(move |enabled, _w, cx| {
                            e5.update(cx, |this, cx| {
                                this.toggle_min_to_tray(enabled);
                                cx.notify();
                            });
                        }),
                        on_refresh_cache_stats: Rc::new(move |_w, cx| {
                            e6.update(cx, |this, cx| {
                                let (bytes, files) = asset_cache_stats();
                                this.cache_bytes = bytes;
                                this.cache_files = files;
                                this.settings_notice = Some("已刷新缓存统计。".to_string());
                                cx.notify();
                            });
                        }),
                        on_clear_cache: Rc::new(move |_w, cx| {
                            e7.update(cx, |this, cx| {
                                this.clear_cache();
                                cx.notify();
                            });
                        }),
                        on_check_update: Rc::new(move |_w, cx| {
                            e12.update(cx, |this, cx| {
                                this.trigger_check_update();
                                cx.notify();
                            });
                        }),
                        on_install_update: Rc::new(move |_w, cx| {
                            e13.update(cx, |this, cx| {
                                this.trigger_install_update();
                                cx.notify();
                            });
                        }),
                        on_open_release_page: Rc::new(move |_w, cx| {
                            e17.update(cx, |this, cx| {
                                this.open_update_release_page();
                                cx.notify();
                            });
                        }),
                        on_toggle_auto_check_update: Rc::new(move |enabled, _w, cx| {
                            e14.update(cx, |this, cx| {
                                this.toggle_auto_check_update(enabled);
                                cx.notify();
                            });
                        }),
                        on_select_github_mirror: Rc::new(move |preset, _w, cx| {
                            e15.update(cx, |this, cx| {
                                this.select_github_mirror(preset);
                                cx.notify();
                            });
                        }),
                        on_save_github_mirror_custom: Rc::new(move |_w, cx| {
                            e16.update(cx, |this, cx| {
                                this.save_github_mirror_custom(cx);
                                cx.notify();
                            });
                        }),
                    },
                )
            }
        };

        let e_drag_l = entity.clone();
        let e_drag_r = entity.clone();
        let left_resizer = resize_handle(
            "rail-resize-handle",
            self.active_drag.is_some_and(|d| d.side == ResizeSide::Left),
            palette,
            move |ev: &MouseDownEvent, _w, cx| {
                e_drag_l.update(cx, |this, cx| {
                    this.active_drag = Some(ResizeDrag {
                        side: ResizeSide::Left,
                        start_x: f32::from(ev.position.x),
                        start_width: rail_width,
                        other_actual_width: dock_width,
                        preview_width: rail_width,
                    });
                    cx.notify();
                });
            },
        );
        let right_resizer = resize_handle(
            "dock-resize-handle",
            self.active_drag
                .is_some_and(|d| d.side == ResizeSide::Right),
            palette,
            move |ev: &MouseDownEvent, _w, cx| {
                e_drag_r.update(cx, |this, cx| {
                    this.active_drag = Some(ResizeDrag {
                        side: ResizeSide::Right,
                        start_x: f32::from(ev.position.x),
                        start_width: dock_width,
                        other_actual_width: rail_width,
                        preview_width: dock_width,
                    });
                    cx.notify();
                });
            },
        );
        let is_dragging = self.active_drag.is_some();
        let drag_capture_layer = is_dragging.then(|| {
            let e_mm = entity.clone();
            let e_mu = entity.clone();
            canvas(
                |_bounds, _window, _cx| (),
                move |_bounds, (), window, _cx| {
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, w, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let mx = f32::from(ev.position.x);
                        let vw = f32::from(w.viewport_size().width);
                        if ev.pressed_button == Some(MouseButton::Left) {
                            e_mm.update(cx, |this, cx| {
                                if this.active_drag.is_some() {
                                    this.apply_resize_drag(mx, vw);
                                    cx.notify();
                                }
                            });
                        } else {
                            e_mm.update(cx, |this, cx| {
                                if this.active_drag.is_some() {
                                    this.finish_resize_drag(Some(mx), vw);
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, w, cx| {
                        if phase != DispatchPhase::Capture || ev.button != MouseButton::Left {
                            return;
                        }
                        let mx = f32::from(ev.position.x);
                        let vw = f32::from(w.viewport_size().width);
                        e_mu.update(cx, |this, cx| {
                            if this.active_drag.is_some() {
                                this.finish_resize_drag(Some(mx), vw);
                                cx.notify();
                            }
                        });
                    });
                },
            )
            .absolute()
            .size_0()
        });

        let detail_open = self.active_tab == NavTab::Record
            && (self.record.detail_target.is_some()
                || self.record.selected_match.is_some()
                || self.record.loading_detail
                || self.record.detail_error.is_some());
        let detail_modal_overlay = detail_open.then(|| {
            let left_rail_space = if layout.show_rail {
                rail_width + RESIZE_HANDLE_WIDTH
            } else {
                0.0
            };
            let workspace_h = (viewport_h - density.titlebar_h - density.statusbar_h).max(360.0);
            let max_drawer_w = (viewport_w - 36.0).clamp(480.0, 1380.0).min(viewport_w);
            let beside_rail_w = viewport_w - left_rail_space - 16.0;
            // 宽屏下尽量贴齐主舞台左缘（不遮挡左侧玩家列表），窄屏自动跨过侧栏以保证一屏清晰展示
            let drawer_w = if beside_rail_w >= 920.0 {
                beside_rail_w.min(1380.0)
            } else {
                max_drawer_w
            };
            let anim_seq = self.record.detail_anim_seq as usize;
            let e_close_btn = entity.clone();
            let e_close_bg = entity.clone();
            let e_close_esc = entity.clone();
            let e_open_player = entity.clone();
            let e_add_part = entity.clone();
            let e_override = entity.clone();
            let detail_panel = match_detail::render_match_detail_stage(
                self.record.selected_match.as_ref(),
                self.record.loading_detail,
                self.record.detail_error.as_deref(),
                self.record
                    .detail_feedback
                    .as_ref()
                    .map(|(ok, s)| (*ok, s.as_str())),
                drawer_w,
                workspace_h,
                &self.icon_cache,
                &self.asset_catalog,
                &self.roster.players,
                is_admin,
                can_add_member,
                &self.enrolling_puuids,
                palette,
                density,
                Rc::new(move |_w, cx| {
                    e_close_btn.update(cx, |this, cx| {
                        this.close_match_detail();
                        cx.notify();
                    });
                }),
                Rc::new(move |pid, _w, cx| {
                    e_open_player.update(cx, |this, cx| {
                        this.user_picked_player = true;
                        this.active_tab = NavTab::Record;
                        this.close_match_detail();
                        this.request_player_record(pid, None, 1, false);
                        cx.notify();
                    });
                }),
                Rc::new(move |target, _w, cx| {
                    e_add_part.update(cx, |this, cx| {
                        this.add_participant_to_roster(target);
                        cx.notify();
                    });
                }),
                Rc::new(move |plat, gid, ov, _w, cx| {
                    e_override.update(cx, |this, cx| {
                        if this.record.loading_detail {
                            return;
                        }
                        this.record.loading_detail = true;
                        this.record.detail_error = None;
                        this.record.detail_feedback = None;
                        let req_id = this.record.detail_req_id;
                        this.runtime.send(AppCommand::OverrideMatch {
                            config_gen: this.config_gen,
                            req_id,
                            platform_id: plat,
                            game_id: gid,
                            manual_override: ov,
                        });
                        cx.notify();
                    });
                }),
            );
            let esc_listener = canvas(
                |_bounds, _window, _cx| (),
                move |_bounds, (), window, _cx| {
                    window.on_key_event(move |ev: &KeyDownEvent, phase, _w, cx| {
                        if phase == DispatchPhase::Bubble
                            && ev.keystroke.key.eq_ignore_ascii_case("escape")
                        {
                            e_close_esc.update(cx, |this, cx| {
                                this.close_match_detail();
                                cx.notify();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_0();
            let backdrop_alpha = if is_dark { 0.48_f32 } else { 0.30_f32 };
            div()
                .id("match-detail-modal-layer")
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(esc_listener)
                .child(
                    div()
                        .id("match-detail-modal-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(move |_, _w, cx| {
                            e_close_bg.update(cx, |this, cx| {
                                this.close_match_detail();
                                cx.notify();
                            });
                        })
                        .with_animation(
                            ("match-detail-backdrop-anim", anim_seq),
                            Animation::new(Duration::from_millis(200))
                                .with_easing(ease_out_quint()),
                            move |el, delta| el.bg(theme::hexa(0x000000, backdrop_alpha * delta)),
                        ),
                )
                .child(
                    div()
                        .id("match-detail-drawer-shell")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(drawer_w))
                        .border_l_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_card)
                        .shadow_xl()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(detail_panel)
                        .with_animation(
                            ("match-detail-drawer-anim", anim_seq),
                            Animation::new(Duration::from_millis(230))
                                .with_easing(ease_out_quint()),
                            move |el, delta| {
                                let offset = -drawer_w * (1.0 - delta);
                                el.right(px(offset)).opacity(0.35 + 0.65 * delta)
                            },
                        ),
                )
        });

        div()
            .id("app-root-shell")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .text_color(palette.text_primary)
            .when(is_dragging, |el| el.cursor_col_resize())
            .when_some(drag_capture_layer, |el, layer| el.child(layer))
            .child(tb)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .when(layout.show_rail, |el| el.child(rail).child(left_resizer))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p(px(density.pad_page))
                            .child(content),
                    )
                    .when(layout.show_dock, |el| {
                        el.child(right_resizer).child(dock_panel)
                    })
                    .when_some(detail_modal_overlay, |el, overlay| el.child(overlay)),
            )
            .child(status_bar)
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,zhenxin=debug")),
        )
        .init();

    let instance_guard = match single_instance::acquire() {
        AcquireResult::Primary(guard) => Arc::new(guard),
        AcquireResult::AlreadyRunning => {
            tracing::info!("ZhenxinHex 已在运行，已唤醒已有窗口并退出当前实例");
            return;
        }
    };
    let app_guard = Arc::clone(&instance_guard);

    gpui::application()
        .with_assets(gpui::assets::Assets)
        .run(move |cx: &mut App| {
            gpui::init(cx);
            let cfg = load_config();
            let is_dark = cfg.theme.resolve_dark(cx.window_appearance());
            theme::apply_theme(is_dark, cfg.accent, cfg.density, cx);

            let bounds = Bounds::centered(None, size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT)), cx);
            let mut base_options = TitleBar::window_options();
            base_options
                .titlebar
                .get_or_insert_with(TitleBar::title_bar_options)
                .title = Some("ZhenxinHex".into());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
                ..base_options
            };
            gpui::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ZhenxinApp::new(window, app_guard, cx))
            })
            .detach_and_log_err(cx);
        });

    drop(instance_guard);
}

fn resize_handle(
    id: &'static str,
    active: bool,
    palette: theme::Palette,
    on_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(5.0))
        .h_full()
        .flex_shrink_0()
        .cursor_col_resize()
        .flex()
        .items_center()
        .justify_center()
        .bg(if active {
            palette.accent_soft
        } else {
            palette.bg_canvas
        })
        .hover(|s| s.bg(palette.accent_soft))
        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
            cx.stop_propagation();
            on_down(ev, w, cx);
        })
        .child(
            div()
                .w(px(if active { 2.0 } else { 1.0 }))
                .h_full()
                .bg(if active {
                    palette.accent
                } else {
                    palette.border
                }),
        )
}

const RESIZE_HANDLE_WIDTH: f32 = 5.0;

fn sanitize_pref_width(val: f32, default: f32, min: f32, max: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

fn solve_sidebar_layout(
    viewport_width: f32,
    rail_open: bool,
    dock_open: bool,
    pref_rail: f32,
    pref_dock: f32,
) -> SidebarLayout {
    let vw = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        DEFAULT_WIDTH
    };
    let mut show_rail = rail_open;
    let mut show_dock = dock_open;
    if show_rail
        && show_dock
        && vw < MIN_MAIN_STAGE_WIDTH + MIN_RAIL_WIDTH + MIN_DOCK_WIDTH + RESIZE_HANDLE_WIDTH * 2.0
    {
        show_dock = false;
    }
    if show_rail && !show_dock && vw < MIN_MAIN_STAGE_WIDTH + MIN_RAIL_WIDTH + RESIZE_HANDLE_WIDTH {
        show_rail = false;
    }
    if !show_rail && show_dock && vw < MIN_MAIN_STAGE_WIDTH + MIN_DOCK_WIDTH + RESIZE_HANDLE_WIDTH {
        show_dock = false;
    }

    let handle_space = (if show_rail { RESIZE_HANDLE_WIDTH } else { 0.0 })
        + (if show_dock { RESIZE_HANDLE_WIDTH } else { 0.0 });
    let mut rail_width = if show_rail {
        sanitize_pref_width(
            pref_rail,
            DEFAULT_RAIL_WIDTH,
            MIN_RAIL_WIDTH,
            MAX_RAIL_WIDTH,
        )
    } else {
        0.0
    };
    let mut dock_width = if show_dock {
        sanitize_pref_width(
            pref_dock,
            DEFAULT_DOCK_WIDTH,
            MIN_DOCK_WIDTH,
            MAX_DOCK_WIDTH,
        )
    } else {
        0.0
    };
    let budget = (vw - MIN_MAIN_STAGE_WIDTH - handle_space).max(0.0);
    if rail_width + dock_width > budget {
        let overflow = rail_width + dock_width - budget;
        if show_dock {
            let reduce_dock = overflow.min((dock_width - MIN_DOCK_WIDTH).max(0.0));
            dock_width -= reduce_dock;
            let rem = overflow - reduce_dock;
            if rem > 0.0 && show_rail {
                rail_width = (rail_width - rem).max(MIN_RAIL_WIDTH);
            }
        } else if show_rail {
            rail_width = (rail_width - overflow).max(MIN_RAIL_WIDTH);
        }
    }
    SidebarLayout {
        show_rail,
        show_dock,
        rail_width,
        dock_width,
    }
}

fn compute_drag_width(drag: ResizeDrag, mouse_x: f32, viewport_width: f32, both_open: bool) -> f32 {
    let vw = if viewport_width.is_finite() && viewport_width > 0.0 {
        viewport_width
    } else {
        DEFAULT_WIDTH
    };
    let handle_space = if both_open {
        RESIZE_HANDLE_WIDTH * 2.0
    } else {
        RESIZE_HANDLE_WIDTH
    };
    let other = if both_open {
        drag.other_actual_width
    } else {
        0.0
    };
    match drag.side {
        ResizeSide::Left => {
            let max_allowed = (vw - MIN_MAIN_STAGE_WIDTH - handle_space - other)
                .clamp(MIN_RAIL_WIDTH, MAX_RAIL_WIDTH);
            (drag.start_width + (mouse_x - drag.start_x))
                .clamp(MIN_RAIL_WIDTH, max_allowed)
                .round()
        }
        ResizeSide::Right => {
            let max_allowed = (vw - MIN_MAIN_STAGE_WIDTH - handle_space - other)
                .clamp(MIN_DOCK_WIDTH, MAX_DOCK_WIDTH);
            (drag.start_width + (drag.start_x - mouse_x))
                .clamp(MIN_DOCK_WIDTH, max_allowed)
                .round()
        }
    }
}

fn is_icon_resolvable(catalog: &GameAssetCatalog, key: &str) -> bool {
    let Some((kind, rest)) = key.split_once(':') else {
        return false;
    };
    match kind {
        "champ" => rest
            .parse::<i32>()
            .is_ok_and(|id| catalog.champions.contains_key(&id)),
        "item" => rest
            .parse::<i32>()
            .is_ok_and(|id| catalog.items.contains_key(&id)),
        "spell" => rest
            .parse::<i32>()
            .is_ok_and(|id| catalog.spells.contains_key(&id)),
        "aug" => {
            if let Some((mode, raw_id)) = rest.split_once(':') {
                raw_id
                    .parse::<i32>()
                    .is_ok_and(|id| catalog.has_augment_for_mode(mode, id))
            } else {
                rest.parse::<i32>()
                    .is_ok_and(|id| catalog.has_augment_for_mode("", id))
            }
        }
        _ => false,
    }
}

fn collect_match_icon_keys(detail: &MatchDetailResponse) -> Vec<String> {
    let mut keys = Vec::new();
    let aug_mode = normalize_augment_mode(&detail.match_data.game_mode);
    for p in &detail.match_data.participants {
        if p.champion_id > 0 {
            keys.push(format!("champ:{}", p.champion_id));
        }
        if p.spell1_id > 0 {
            keys.push(format!("spell:{}", p.spell1_id));
        }
        if p.spell2_id > 0 {
            keys.push(format!("spell:{}", p.spell2_id));
        }
        for item in p.items {
            if item > 0 {
                keys.push(format!("item:{item}"));
            }
        }
        for aug in p.augments {
            if aug > 0 {
                if aug_mode.is_empty() {
                    keys.push(format!("aug:{aug}"));
                } else {
                    keys.push(format!("aug:{aug_mode}:{aug}"));
                }
            }
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_layout_at_min_window_avoids_reverse_jump_on_drag() {
        let layout = solve_sidebar_layout(980.0, true, true, 360.0, 480.0);
        assert!(layout.show_rail && layout.show_dock);
        assert_eq!(layout.rail_width, 330.0);
        assert_eq!(layout.dock_width, 220.0);
        assert!(980.0 - layout.rail_width - layout.dock_width - RESIZE_HANDLE_WIDTH * 2.0 >= 420.0);

        let drag = ResizeDrag {
            side: ResizeSide::Left,
            start_x: 330.0,
            start_width: layout.rail_width,
            other_actual_width: layout.dock_width,
            preview_width: layout.rail_width,
        };
        assert_eq!(compute_drag_width(drag, 331.0, 980.0, true), 330.0);
        assert_eq!(compute_drag_width(drag, 310.0, 980.0, true), 310.0);
    }

    #[test]
    fn sidebar_layout_folds_sides_on_narrow_viewports() {
        let l750 = solve_sidebar_layout(750.0, true, true, 240.0, 300.0);
        assert!(l750.show_rail);
        assert!(!l750.show_dock);
        assert!(750.0 - l750.rail_width - RESIZE_HANDLE_WIDTH >= 420.0);

        let l560 = solve_sidebar_layout(560.0, true, true, 240.0, 300.0);
        assert!(!l560.show_rail);
        assert!(!l560.show_dock);
        assert_eq!(l560.rail_width, 0.0);
        assert_eq!(l560.dock_width, 0.0);
    }

    #[test]
    fn default_config_uses_combat_gray_ivory_and_comfortable_density() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.accent, AccentPreset::Default);
        assert_eq!(cfg.density, UiDensity::Comfortable);
        assert!(!cfg.density.is_compact());

        // 兼容旧版未含 accent / density 字段的 JSON 反序列化
        let legacy: AppConfig =
            serde_json::from_str(r#"{"serverUrl":"http://x:8787","theme":"light"}"#).unwrap();
        assert_eq!(legacy.accent, AccentPreset::Default);
        assert_eq!(legacy.density, UiDensity::Comfortable);

        let dark_default = theme::Palette::for_mode(true, AccentPreset::Default);
        let light_default = theme::Palette::for_mode(false, AccentPreset::Default);
        assert_eq!(dark_default.accent, theme::hex(0xF2EFE9));
        assert_eq!(light_default.accent, theme::hex(0x3F4856));

        // 跟随系统主题能正确映射明暗外观并支持配置序列化
        assert!(ThemePreference::System.resolve_dark(gpui::WindowAppearance::Dark));
        assert!(ThemePreference::System.resolve_dark(gpui::WindowAppearance::VibrantDark));
        assert!(!ThemePreference::System.resolve_dark(gpui::WindowAppearance::Light));
        assert!(!ThemePreference::System.resolve_dark(gpui::WindowAppearance::VibrantLight));
        let sys_cfg: AppConfig = serde_json::from_str(r#"{"theme":"system"}"#).unwrap();
        assert_eq!(sys_cfg.theme, ThemePreference::System);

        // 切换按钮主题色不影响深浅底色
        let dark_gold = theme::Palette::for_mode(true, AccentPreset::HextechGold);
        assert_eq!(dark_gold.bg_canvas, dark_default.bg_canvas);
        assert_eq!(dark_gold.bg_card, dark_default.bg_card);
        assert_ne!(dark_gold.accent, dark_default.accent);

        let comfy = theme::DensityMetrics::for_density(UiDensity::Comfortable);
        let compact = theme::DensityMetrics::for_density(UiDensity::Compact);
        assert!(comfy.fs_base > compact.fs_base);
        assert!(comfy.pad_card > compact.pad_card);
        assert!(comfy.titlebar_h > compact.titlebar_h);

        // 兼容旧版未含更新与加速配置字段的 JSON，默认开启检查提醒且直连 GitHub
        assert!(legacy.auto_check_update);
        assert_eq!(legacy.github_mirror, GithubMirrorPreset::Direct);
        assert_eq!(legacy.github_mirror_custom_url, "");

        // 浅色主题下海克斯图标槽位仍须使用不透明深色兜底背景与亮色占位前景色
        assert!(light_default.aug_bg_prismatic.l < 0.30);
        assert!(light_default.aug_bg_gold.l < 0.30);
        assert!(light_default.aug_bg_silver.l < 0.30);
        assert!(light_default.aug_bg_default.l < 0.30);
        assert!(light_default.aug_fallback_fg.l > 0.85);
    }
}
