#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ZhenxinHex 桌面客户端主入口与 GPUI 根视图壳层。
//!
//! 布局结构：融合标题导航栏 + 可折叠左侧服务器玩家列表 + 可滚动主舞台 + 可折叠右侧多态联动抽屉 + 底部状态栏。
//! 同时集成 Windows 系统托盘（`tray-icon`）、本地配置与离线名单缓存持久化、
//! 后台 Tokio 通道事件轮询与服务端房间分队。

mod admin_v2;
mod api;
mod community;
mod config;
mod insights;
mod overlay;
mod postgame;
mod room_session;
mod runtime;
mod seasons;
mod single_instance;
mod state;
mod theme;
mod tray;
mod ui;
mod updater;
mod views;
mod welcome;

use community::{Community, RoomAction};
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
    sanitize_riot_query, AdminAuthStatus, AppCommand, AppEvent, DetailSource, DockTab,
    FeedbackScope, FriendSnapshot, LcuStatus, LookupState, LookupTarget, NavTab,
    ParticipantAddTarget, RatingWork, RecordQueryKey, RecordViewState, RegistrationUpdate,
    RoomMode, RoomViewState, RosterState, ServerStatus, SyncStatus, UpdatePhase, UpdateState,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray::{AppTray, TrayAction};
use ui::{dock, sidebar, statusbar, titlebar};
use views::{decode_png_render_image, match_detail, record, room, roster, settings};
use zhenxin_core::{MatchDetailResponse, RatingStatusResponse};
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

#[derive(Default)]
struct WelcomeState {
    pending: Option<(String, String)>,
    error: Option<String>,
}

impl WelcomeState {
    fn for_config(cfg: &AppConfig) -> Option<Self> {
        (!cfg.is_configured()).then(Self::default)
    }
}

struct ZhenxinApp {
    cfg: AppConfig,
    welcome: Option<WelcomeState>,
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
    standings: seasons::StandingsView,
    record: RecordViewState,
    insights: insights::Insights,
    custom_search: Entity<InputState>,
    room: RoomViewState,
    community: Community,
    overlays: overlay::OverlayManager,
    report: Option<Box<MatchDetailResponse>>,
    last_report: Option<(String, i64)>,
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
    enrollment_notice: Option<(String, bool, Instant)>,
    cache_bytes: u64,
    cache_files: usize,
    search_input: Entity<InputState>,
    add_display_name: Entity<InputState>,
    add_note: Entity<InputState>,
    add_riot_query: Entity<InputState>,
    admin_riot_query: Entity<InputState>,
    admin_edit_name: Entity<InputState>,
    admin_edit_note: Entity<InputState>,
    admin_v2: admin_v2::AdminV2,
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
        let custom_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("玩家 / Riot ID / 对局 ID / 大区 / 模式")
        });
        let custom_sub = cx.subscribe_in(
            &custom_search,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search_custom_matches(cx);
                    cx.notify();
                }
            },
        );
        let add_display_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("显示名（如 小明）"));
        let add_note = cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选）"));
        let add_riot_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("name#tag（LCU 查找）"));
        let admin_riot_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("name#tag（LCU 查找）"));
        let admin_edit_name = cx.new(|cx| InputState::new(window, cx).placeholder("显示名"));
        let admin_edit_note = cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选）"));
        let welcome = WelcomeState::for_config(&cfg);
        let cfg_server_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://")
                .default_value(
                    if welcome.is_some() && cfg.server_url == AppConfig::default().server_url {
                        String::new()
                    } else {
                        cfg.server_url.clone()
                    },
                )
        });
        let cfg_api_token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("MEMBER_TOKEN 或通用访问令牌")
                .default_value(if welcome.is_some() {
                    String::new()
                } else {
                    cfg.api_token.clone()
                })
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

        let endpoint_sub = cx.subscribe_in(
            &cfg_server_url,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if this.welcome.is_some() || !matches!(event, InputEvent::Change) {
                    return;
                }
                let (clear_token, clear_admin) = this.cfg.inherited_credentials(
                    &state.read(cx).value(),
                    &this.cfg_api_token.read(cx).value(),
                    &this.cfg_admin_token.read(cx).value(),
                );
                for (clear, input) in [
                    (clear_token, &this.cfg_api_token),
                    (clear_admin, &this.cfg_admin_token),
                ] {
                    if clear {
                        input.update(cx, |s, cx| {
                            s.set_masked(true, window, cx);
                            s.set_value("", window, cx);
                        });
                    }
                }
                if clear_token || clear_admin {
                    this.settings_notice = Some("地址已变更，请重新填写新服务器的令牌。".into());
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
        let main_id = window.window_handle().window_id();
        cx.on_window_closed(move |cx, id| {
            if main_id == id {
                // 浮窗可能仍存在，不能依赖关闭最后一个窗口触发退出。
                cx.quit();
            }
        })
        .detach();
        let runtime = RuntimeHandle::start(cfg.clone(), cx);
        let app = Self {
            cfg,
            welcome,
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
            standings: seasons::StandingsView::default(),
            insights: insights::Insights::default(),
            custom_search,
            room: RoomViewState::default(),
            community: Community::default(),
            overlays: overlay::OverlayManager::default(),
            report: None,
            last_report: None,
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
            enrollment_notice: None,
            cache_bytes,
            cache_files,
            search_input,
            add_display_name,
            add_note,
            add_riot_query,
            admin_riot_query,
            admin_edit_name,
            admin_edit_note,
            admin_v2: admin_v2::AdminV2::new(window, cx),
            cfg_server_url,
            cfg_api_token,
            cfg_admin_token,
            cfg_uploader_name,
            cfg_github_mirror_custom,
            _subscriptions: vec![
                search_sub,
                custom_sub,
                roster_query_sub,
                admin_query_sub,
                endpoint_sub,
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
                if app
                    .enrollment_notice
                    .as_ref()
                    .is_some_and(|(_, _, until)| Instant::now() >= *until)
                {
                    app.enrollment_notice = None;
                    changed = true;
                }
                if app
                    .room
                    .expire_registration(chrono::Utc::now().timestamp_millis())
                {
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
                    app.community.sync_board(&app.room, &app.roster);
                }
                if app.cfg.auto_balance
                    && app.server.connected
                    && app
                        .community
                        .should_compute(&app.room, &app.roster, Instant::now())
                {
                    app.compute_room_plans();
                    changed = true;
                }
                changed |= app.tick_overlays(window, cx);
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
            AppEvent::WelcomeVerified(result) => {
                let Some(form) = self.welcome.as_mut() else {
                    return;
                };
                let Some((url, token)) = form.pending.take() else {
                    return;
                };
                if let Err(error) = result {
                    form.error = Some(error);
                    return;
                }
                // 只使用刚才成功验证的快照，不能把编辑中的输入当成已验证的凭据。
                let mut next = self.cfg.clone();
                next.server_url = url;
                next.api_token = token;
                next.admin_token.clear();
                if let Err(err) = self.persist_connection(next, window, cx) {
                    if let Some(form) = self.welcome.as_mut() {
                        form.error = Some(format!("连接成功，但配置保存失败：{err}"));
                    }
                    return;
                }
                self.dismiss_welcome(window, cx);
            }
            AppEvent::CommunityUpdated {
                config_gen,
                puuid,
                update,
            } => {
                if config_gen == self.config_gen && self.community.me == puuid {
                    self.community.update(update);
                }
            }
            AppEvent::Postgame {
                config_gen,
                puuid,
                detail,
            } => {
                if config_gen != self.config_gen || self.community.me != puuid {
                    return;
                }
                let key = (
                    detail.match_data.platform_id.clone(),
                    detail.match_data.game_id,
                );
                if self.last_report.as_ref() == Some(&key) {
                    return;
                }
                self.last_report = Some(key);
                self.community.settled();
                if self.cfg.show_postgame && detail.roster_revision >= self.roster.roster_revision {
                    for p in &detail.match_data.participants {
                        if p.champion_id > 0 {
                            self.request_missing_icon(format!("champ:{}", p.champion_id));
                        }
                    }
                    self.report = Some(detail);
                }
            }
            AppEvent::SeatsObserved {
                config_gen,
                req_id,
                snapshot,
            } => {
                if config_gen != self.config_gen || req_id < self.room.resolve_req_id {
                    return;
                }
                let now = Instant::now();
                if self.community.observe(*snapshot, now) {
                    self.room.reset_live();
                }
                if let Some(s) = self.community.snapshot.as_ref() {
                    if self.room.observe_seats(s, now) {
                        self.community.forget_plan();
                    }
                }
            }
            AppEvent::LcuUpdated(status) => {
                let prev_puuid = self.lcu.summoner.as_ref().map(|s| s.puuid.clone());
                let next_puuid = status.summoner.as_ref().map(|s| s.puuid.clone());
                let account_or_conn_changed = self.lcu.connected != status.connected
                    || prev_puuid != next_puuid
                    || self.lcu.platform_id != status.platform_id;
                if account_or_conn_changed {
                    self.community = Community::default();
                    self.community.me = next_puuid.clone().unwrap_or_default();
                    self.report = None;
                    self.last_report = None;
                    self.friends.clear();
                    self.friends_loading = false;
                    self.friends_error = None;
                    self.friends_show_all = false;
                    self.roster_lookup.invalidate();
                    self.admin_lookup.invalidate();
                    self.clear_live_room();
                    self.room.reset_registration();
                    self.watch_registration();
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
                self.community.phase(&status.phase);
                if matches!(
                    status.phase.as_str(),
                    "GameStart" | "InProgress" | "Reconnect"
                ) {
                    self.report = None;
                }
                self.lcu = status;
                if account_or_conn_changed {
                    self.load_matchups();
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
                    if self.roster.publication().is_none() {
                        self.refresh_published_roster();
                    } else {
                        self.reload_insights();
                        if self.active_tab == NavTab::Roster {
                            self.load_standings();
                        }
                        self.reconcile_default_record_player(false);
                        if !self.record.loading_detail && self.record.selected_match.is_none() {
                            if let Some((plat, gid)) = self.record.detail_target.clone() {
                                self.trigger_match_detail_reload(plat, gid);
                            }
                        }
                    }
                    if self.roster.publication().is_some() {
                        self.reload_admin_reviews();
                    }
                } else if is_settled && !is_online {
                    self.use_offline_roster();
                }
            }
            AppEvent::AdminStatusUpdated {
                config_gen, status, ..
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                if !status.verified && self.admin_auth.verified {
                    self.reset_admin_v2(window, cx);
                }
                self.admin_auth = status;
                if !self.admin_auth.verified && self.active_tab == NavTab::Admin {
                    self.active_tab = NavTab::Record;
                }
            }
            AppEvent::AdminActionFeedback {
                config_gen,
                ok,
                message,
                ..
            } => {
                if config_gen == self.config_gen && self.admin_auth.verified {
                    self.apply_feedback(FeedbackScope::Admin, ok, message);
                    if ok {
                        self.runtime.send(AppCommand::RefreshRatingStatus);
                    }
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
            AppEvent::RatingStatus { config_gen, status } => {
                if config_gen == self.config_gen && self.server.connected {
                    self.apply_rating_task(status);
                }
            }
            AppEvent::RosterUpdated {
                config_gen,
                roster,
                from_offline_cache,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                let changed = self.roster.run_id != roster.run_id
                    || self.roster.rule_version != roster.rule_version
                    || self.roster.roster_revision != roster.roster_revision
                    || self.roster.season_id != roster.season_id;
                let season_changed = self.roster.season_id != roster.season_id;
                let recovered = self.roster.publication().is_none() && !from_offline_cache;
                let old_task = self.roster.rating_task().cloned();
                self.roster.apply_response(roster, from_offline_cache);
                let task_changed = old_task.as_ref() != self.roster.rating_task();
                let list = &self.roster.seasons;
                self.standings.season_id =
                    seasons::retain_season(list, self.standings.season_id, false);
                self.record.season_id = seasons::retain_season(list, self.record.season_id, false);
                self.insights.matchup_season_id =
                    seasons::retain_season(list, self.insights.matchup_season_id, false);
                self.insights.query.season_id =
                    seasons::retain_season(list, self.insights.query.season_id, true);
                if season_changed {
                    if self.record.season_id.is_none() {
                        self.record.page = 1;
                        self.record.close_personal_detail();
                    }
                    if self.insights.query.season_id.is_none() {
                        self.insights.query.page = 1;
                        if self.record.detail_source == Some(DetailSource::CustomMatches) {
                            self.close_match_detail();
                        }
                    }
                }
                if from_offline_cache {
                    self.use_offline_roster();
                }
                if changed {
                    // 先撤销旧批次的全部请求和展示，再按原查询条件加载新结果。
                    self.invalidate_publication_views();
                    self.room
                        .selected_offline_ids
                        .retain(|id| self.roster.players.iter().any(|p| p.id == *id));
                    if self.room.mode == RoomMode::Manual {
                        self.prune_room_constraints();
                    }
                }
                if (changed || recovered)
                    && self.lcu.phase == "Lobby"
                    && self.roster.publication().is_some()
                {
                    self.request_resolve_live_lobby();
                }
                if self.roster.publication().is_some() && self.server.connected {
                    self.reconcile_default_record_player(changed || recovered);
                    if changed || recovered {
                        self.reload_insights();
                        if self.active_tab == NavTab::Roster {
                            self.load_standings();
                        }
                        if let Some((plat, gid)) = self.record.detail_target.clone() {
                            self.trigger_match_detail_reload(plat, gid);
                        }
                        self.reload_admin_reviews();
                    } else if task_changed {
                        self.reload_rating_views();
                        self.reload_admin_reviews();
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
                self.use_offline_roster();
            }
            AppEvent::StandingsLoaded {
                config_gen,
                req_id,
                result,
            } => {
                if config_gen != self.config_gen || !self.standings.historical.accepts(req_id) {
                    return;
                }
                let result = result.and_then(|r| {
                    if !config::valid_roster_version(&r) || r.season_id != self.standings.season_id
                    {
                        return Err(api::ApiError::other("服务端返回的排行榜不属于所选赛季"));
                    }
                    Ok(r)
                });
                if result.as_ref().is_ok_and(|r| {
                    !self
                        .roster
                        .matches_publication(&r.run_id, &r.rule_version, r.roster_revision)
                }) {
                    self.standings
                        .historical
                        .finish(Err(api::ApiError::other("历史榜单批次已变化，请刷新")));
                    self.refresh_published_roster();
                    return;
                }
                self.standings.historical.finish(result.map(|r| {
                    let mut display = RosterState::default();
                    display.apply_response(r, false);
                    display
                }));
            }
            AppEvent::MatchupsLoaded {
                config_gen,
                req_id,
                season_id,
                result,
            } => {
                let load = if season_id.is_some() {
                    if self.insights.matchup_season_id != season_id {
                        return;
                    }
                    &mut self.insights.historical_matchups
                } else {
                    &mut self.insights.matchups
                };
                if config_gen != self.config_gen || !load.accepts(req_id) {
                    return;
                }
                if let Ok(r) = &result {
                    if !self.roster.matches_publication(
                        &r.run_id,
                        &r.rule_version,
                        r.roster_revision,
                    ) {
                        load.finish(Err(api::ApiError::other("敌友胜率批次已变化，请刷新")));
                        self.refresh_published_roster();
                        return;
                    }
                    if !seasons::matches_season(season_id, self.roster.season_id, r.season_id) {
                        load.finish(Err(api::ApiError::other(
                            "服务端返回的敌友胜率不属于所选赛季",
                        )));
                        return;
                    }
                }
                load.finish(result);
            }
            AppEvent::CustomMatchesLoaded {
                config_gen,
                req_id,
                result,
            } => {
                if config_gen != self.config_gen || !self.insights.history.accepts(req_id) {
                    return;
                }
                if let Ok(r) = &result {
                    if !self.roster.matches_publication(
                        &r.run_id,
                        &r.rule_version,
                        r.roster_revision,
                    ) {
                        self.insights
                            .history
                            .finish(Err(api::ApiError::other("总战绩批次已变化，请刷新")));
                        self.refresh_published_roster();
                        return;
                    }
                    if !seasons::matches_history_season(
                        self.insights.query.season_id,
                        self.roster.season_id,
                        r.season_id,
                    ) {
                        self.insights.history.finish(Err(api::ApiError::other(
                            "服务端返回的总战绩不属于所选赛季",
                        )));
                        return;
                    }
                    if r.page > 1 && r.matches.is_empty() {
                        self.load_custom_matches(1);
                        return;
                    }
                }
                self.insights.history.finish(result);
            }
            AppEvent::RecordLoaded {
                config_gen,
                req_id,
                query,
                result,
            } => {
                if config_gen != self.config_gen
                    || req_id != self.record.record_req_id
                    || self.record.pending_record_query.as_ref() != Some(&query)
                {
                    return;
                }
                self.record.loading_record = false;
                self.record.pending_record_query = None;
                if self.roster.from_offline_cache || !self.server.connected {
                    return;
                }
                match *result {
                    Ok(resp)
                        if !self.roster.matches_publication(
                            &resp.run_id,
                            &resp.rule_version,
                            resp.roster_revision,
                        ) =>
                    {
                        self.record.record = None;
                        self.record.loaded_record_query = None;
                        self.record.error = Some("战绩批次已变化，正在刷新名单".into());
                        self.refresh_published_roster();
                    }
                    Ok(resp)
                        if !seasons::matches_season(
                            query.season_id,
                            self.roster.season_id,
                            resp.season_id,
                        ) =>
                    {
                        self.record.error = Some("服务端返回的战绩不属于所选赛季".into());
                    }
                    Ok(resp) => {
                        if resp.page > 1 && resp.matches.is_empty() {
                            self.request_player_record(query.player_id, query.champion_id, 1, true);
                            return;
                        }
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
                if self.roster.from_offline_cache || !self.server.connected {
                    return;
                }
                match *result {
                    Ok(detail)
                        if !self.roster.matches_publication(
                            &detail.run_id,
                            &detail.rule_version,
                            detail.roster_revision,
                        ) =>
                    {
                        self.record.selected_match = None;
                        self.record.detail_error = Some("对局批次已变化，正在刷新名单".into());
                        self.refresh_published_roster();
                    }
                    Ok(detail)
                        if self.record.detail_season_id.is_some()
                            && self.record.detail_season_id != detail.season_id =>
                    {
                        self.record.selected_match = None;
                        self.record.detail_error =
                            Some("该对局已不属于所选赛季，请刷新战绩".into());
                    }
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
                    if self.server.connected && self.roster.publication().is_some() {
                        if let Some((plat, gid)) = self.record.detail_target.clone() {
                            self.trigger_match_detail_reload(plat, gid);
                        }
                    }
                }
            }
            AppEvent::AdminV2(resp) => self.on_admin_v2(resp, window, cx),
            AppEvent::LobbyObserved {
                config_gen,
                req_id,
                puuids,
            } => {
                if config_gen != self.config_gen || req_id < self.room.resolve_req_id {
                    return;
                }
                self.room.resolve_req_id = req_id;
                if !self.room.in_custom_lobby || puuids != self.room.live_puuids {
                    self.room.refresh_seats();
                    self.room.live_error = None;
                }
                self.room.live_puuids = puuids;
                self.room.in_custom_lobby = true;
                self.room.resolving =
                    self.roster.publication().is_some() && self.room.live_publication.is_none();
            }
            AppEvent::LobbyResolved {
                config_gen,
                req_id,
                publication,
                result,
            } => {
                if config_gen != self.config_gen || req_id < self.room.resolve_req_id {
                    return;
                }
                if publication.is_some()
                    && (req_id != self.room.resolve_req_id
                        || !self.room.in_custom_lobby
                        || publication != self.roster.publication())
                {
                    return;
                }
                self.room.resolve_req_id = req_id;
                self.room.resolving = false;
                match result {
                    Ok(Some(response))
                        if self.roster.matches_publication(
                            &response.run_id,
                            &response.rule_version,
                            response.roster_revision,
                        ) =>
                    {
                        let mut members = response.members;
                        members.sort_by(|a, b| a.puuid.cmp(&b.puuid));
                        self.room.live_members = members;
                        self.room.live_publication = publication;
                        self.room.live_error = None;
                        if self.room.mode == RoomMode::Live {
                            self.prune_room_constraints();
                        }
                    }
                    Ok(Some(_)) => {
                        self.room.live_error = Some("房间评分批次已变化，正在刷新名单".into());
                        self.use_offline_roster();
                        self.refresh_published_roster();
                    }
                    Ok(None) => self.clear_live_room(),
                    Err(err) => {
                        self.room.live_error = Some(err);
                        self.room.refresh_seats();
                    }
                }
                self.update_tray_tooltip();
            }
            AppEvent::BalanceFinished {
                config_gen,
                req_id,
                publication,
                result,
            } => {
                if config_gen != self.config_gen || !self.room.accepts_balance(req_id) {
                    return;
                }
                self.room.balancing = false;
                if !self.server.connected
                    || self.roster.publication().as_ref() != Some(&publication)
                {
                    return;
                }
                match result {
                    Ok(resp)
                        if !self.roster.matches_publication(
                            &resp.run_id,
                            &resp.rule_version,
                            resp.roster_revision,
                        ) =>
                    {
                        self.room.error = Some("评分批次已变化，请刷新后重新分组".into());
                        self.use_offline_roster();
                        self.refresh_published_roster();
                    }
                    Ok(resp) if resp.plans.is_empty() => {
                        self.room.error = Some("没有满足当前约束的分队方案".into())
                    }
                    Ok(resp) => {
                        self.room.current_plan_idx =
                            resp.plans.iter().position(|p| p.recommended).unwrap_or(0);
                        self.room.plans = resp.plans;
                        self.community.remember_plan(&self.room, &self.roster);
                        self.room.notice = Some(format!(
                            "服务端已生成 {} 套分队方案。",
                            self.room.plans.len()
                        ));
                    }
                    Err(err) => {
                        self.room.error = Some(err);
                        if self.room.mode == RoomMode::Live {
                            self.request_resolve_live_lobby();
                        }
                    }
                }
            }
            AppEvent::RegistrationFinished {
                config_gen,
                req_id,
                result,
            } => {
                if config_gen != self.config_gen
                    || req_id != self.room.registration_req_id
                    || !self.room.registration_pending
                {
                    return;
                }
                self.room.registration_pending = false;
                match result {
                    Ok(update) => {
                        if matches!(&update, RegistrationUpdate::Registered {
                            registration,
                            lineup_verified: false,
                        } if registration.platform_id.eq_ignore_ascii_case(&self.lcu.platform_id))
                        {
                            self.room.in_custom_lobby = false;
                            self.room.live_puuids.clear();
                            self.room.clear_live_scores();
                            self.request_resolve_live_lobby();
                        }
                        self.room.apply_registration(
                            update,
                            &self.lcu.platform_id,
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }
                    Err(err) => self.room.registration_feedback = Some(err),
                }
                self.watch_registration();
            }
            AppEvent::RegistrationStatusLoaded {
                config_gen,
                generation,
                id,
                result,
            } => {
                if config_gen != self.config_gen
                    || !self.room.in_custom_lobby
                    || !self.room.accepts_registration_status(generation, &id)
                {
                    return;
                }
                let tracked = self.room.registration_to_poll().is_some();
                self.room.apply_registration_status(
                    &id,
                    result,
                    chrono::Utc::now().timestamp_millis(),
                );
                if tracked && self.room.registration_to_poll().is_none() {
                    self.watch_registration();
                }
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
                pending_review,
                message,
            } => {
                if config_gen != self.config_gen {
                    return;
                }
                self.enrolling_puuids.remove(&puuid);
                if ok && pending_review && !puuid.is_empty() {
                    self.roster.pending_puuids.insert(puuid.clone());
                }
                if ok {
                    self.runtime.send(AppCommand::RefreshRatingStatus);
                }
                if ok
                    && (pending_review
                        || matches!(
                            scope,
                            FeedbackScope::Global | FeedbackScope::Roster | FeedbackScope::Friends
                        ))
                {
                    self.enrollment_notice = Some((
                        message.clone(),
                        pending_review,
                        Instant::now() + Duration::from_secs(TRANSIENT_ERROR_SECS),
                    ));
                }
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
                self.overlays.set_champion_names(&catalog);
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
            FeedbackScope::RecordDetail(session_id) => {
                self.record.apply_detail_feedback(session_id, ok, message);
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
                        NavTab::Settings | NavTab::Matchups | NavTab::CustomMatches => {}
                    }
                }
            }
        }
    }

    fn clear_record_selection(&mut self) {
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1).max(1);
        self.record.close_personal_detail();
        self.record.selected_player_id = None;
        self.record.record = None;
        self.record.pending_record_query = None;
        self.record.loaded_record_query = None;
        self.record.champion_filter = None;
        self.record.page = 1;
        self.record.loading_record = false;
        self.record.error = None;
        self.record.error_expires_at = None;
    }

    fn select_match(&mut self, source: DetailSource, platform: String, game_id: i64) {
        let same = self.record.detail_source == Some(source)
            && self
                .record
                .detail_target
                .as_ref()
                .is_some_and(|(p, g)| p == &platform && *g == game_id);
        if same && !self.record.loading_detail {
            self.close_match_detail();
            return;
        }
        if !same {
            self.record.reset_detail(Some(source));
            self.record.detail_season_id = match source {
                DetailSource::Personal => self.record.record.as_ref().and_then(|r| {
                    r.matches
                        .iter()
                        .find(|m| m.platform_id == platform && m.game_id == game_id)
                        .and_then(|m| m.season_id)
                }),
                DetailSource::CustomMatches => self.insights.history.data.as_ref().and_then(|r| {
                    r.matches
                        .iter()
                        .find(|m| m.platform_id == platform && m.game_id == game_id)
                        .and_then(|m| m.season_id)
                }),
                DetailSource::Postgame => None,
            };
        }
        self.record.detail_error = None;
        self.trigger_match_detail_reload(platform, game_id);
    }

    fn trigger_match_detail_reload(&mut self, platform_id: String, game_id: i64) {
        self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1).max(1);
        let req_id = self.record.detail_req_id;
        self.record.detail_dirty = false;
        self.record.detail_target = Some((platform_id.clone(), game_id));
        if self.roster.awaiting_rating_publication() {
            return;
        }
        self.record.loading_detail = true;
        self.runtime.send(AppCommand::LoadMatchDetail {
            config_gen: self.config_gen,
            req_id,
            platform_id,
            game_id,
        });
    }

    fn reconcile_default_record_player(&mut self, force_refresh: bool) {
        let allow_fetch = self.server.connected && self.roster.publication().is_some();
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
                self.record.close_personal_detail();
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
            self.record.close_personal_detail();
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
        let rated_only = self.record.rated_only
            && self.record.season_id.or(self.roster.season_id) != Some(seasons::PRESEASON);
        let query = RecordQueryKey {
            player_id: id.clone(),
            season_id: self.record.season_id,
            champion_id,
            page,
            page_size: self.record.page_size,
            rated_only,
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
            self.record.close_personal_detail();
        }
        self.record.selected_player_id = Some(id.clone());
        self.record.champion_filter = champion_id;
        self.record.page = page;
        if self.roster.awaiting_rating_publication() {
            return;
        }
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1).max(1);
        let req_id = self.record.record_req_id;
        self.record.pending_record_query = Some(query.clone());
        self.record.loading_record = true;
        self.record.error = None;
        self.record.error_expires_at = None;
        self.runtime.send(AppCommand::LoadPlayerRecord {
            config_gen: self.config_gen,
            req_id,
            query,
        });
    }

    fn prune_room_constraints(&mut self) {
        let mut valid_keys: std::collections::HashSet<String> = self
            .room
            .active_members(&self.roster.players)
            .into_iter()
            .map(|m| RoomViewState::member_key(&m))
            .collect();
        if self.room.mode == RoomMode::Live {
            valid_keys.extend(self.room.held_keys());
        }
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

    fn room_action(&mut self, action: RoomAction) {
        if let RoomAction::Expand(id) = action {
            self.community.expanded = (self.community.expanded.as_ref() != Some(&id)).then_some(id);
        } else {
            self.runtime.send(AppCommand::RoomAction(action));
        }
    }

    fn publish_draft(&mut self) {
        self.community.sync_board(&self.room, &self.roster);
        if !self.community.can_publish || self.room.plans.get(self.room.current_plan_idx).is_none()
        {
            self.room.error = Some("当前试算已过期，请按实际阵容重新试算".into());
            return;
        }
        if let (Some(room), Some(request)) =
            (self.community.current(), self.room.draft_request.clone())
        {
            let spec = zhenxin_core::RoomBalance {
                round: room.round,
                revision: room.revision,
                request,
                index: Some(self.room.current_plan_idx),
                waiting: false,
            };
            self.room_action(RoomAction::Publish(room.id.clone(), Box::new(spec)));
        }
    }

    fn change_room_setting(&mut self, key: &str, enabled: bool) {
        let mut cfg = self.cfg.clone();
        match key {
            "auto_publish_room" => cfg.auto_publish_room = enabled,
            "auto_balance" => cfg.auto_balance = enabled,
            "show_team_overlay" => cfg.show_team_overlay = enabled,
            "show_postgame" => cfg.show_postgame = enabled,
            "queue_notifications" => cfg.queue_notifications = enabled,
            _ => return,
        }
        if let Err(error) = save_config(&cfg) {
            self.settings_notice = Some(format!("保存房间偏好失败：{error}"));
            return;
        }
        self.cfg = cfg;
        if !self.cfg.show_postgame {
            self.report = None;
        }
        self.runtime.send(AppCommand::RoomPreferences {
            auto_publish: self.cfg.auto_publish_room,
            auto_balance: self.cfg.auto_balance,
        });
    }

    fn tick_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use overlay::{OverlayAction, OverlayInput};
        let offer = self
            .cfg
            .queue_notifications
            .then(|| self.community.offer())
            .flatten();
        let in_game = !self.lcu.connected
            || matches!(
                self.lcu.phase.as_str(),
                "ChampSelect" | "GameStart" | "InProgress" | "Reconnect"
            );
        let input = OverlayInput {
            roster: &self.roster,
            insights: &self.insights,
            team: self.community.board.as_ref().filter(|_| {
                self.cfg.show_team_overlay && self.lcu.phase == "Lobby" && self.room.in_custom_lobby
            }),
            report: self.report.as_deref().filter(|report| {
                self.roster.matches_publication(
                    &report.run_id,
                    &report.rule_version,
                    report.roster_revision,
                )
            }),
            offer: offer.as_ref(),
            me: &self.community.me,
            icons: &self.icon_cache,
            palette: theme::Palette::for_mode(
                self.cfg.theme.resolve_dark(window.appearance()),
                self.cfg.accent,
            ),
            is_admin: self.admin_auth.verified,
            in_game,
        };
        let actions = self.overlays.tick(cx, input);
        let changed = !actions.is_empty();
        for action in actions {
            match action {
                OverlayAction::CloseReport => self.report = None,
                OverlayAction::OpenDetail(platform, id) => {
                    self.report = None;
                    self.active_tab = NavTab::Record;
                    self.record.reset_detail(Some(DetailSource::Postgame));
                    self.trigger_match_detail_reload(platform, id);
                    tray::restore_window_from_tray(window);
                }
                OverlayAction::Reply(room, offer_id, accept) => {
                    if offer
                        .as_ref()
                        .is_some_and(|o| o.room_id == room && o.offer_id == offer_id)
                    {
                        self.room_action(RoomAction::Reply(
                            room,
                            zhenxin_core::RoomOfferReply { offer_id, accept },
                        ));
                    }
                }
            }
        }
        changed
    }

    fn refresh_published_roster(&mut self) {
        if !self.roster.loading {
            self.roster.loading = true;
            self.runtime.send(AppCommand::RefreshRoster);
        }
    }

    fn apply_rating_task(&mut self, status: RatingStatusResponse) {
        let previous = self.roster.rating_task().cloned();
        let was_waiting = self.roster.awaiting_rating_publication();
        if !self.roster.apply_rating_status(status) {
            return;
        }
        if self.roster.awaiting_rating_publication() {
            if !was_waiting {
                self.invalidate_publication_views();
            }
            // 工作线程收到不同批次的状态后会拉取对应名单。
        } else if previous.as_ref() != self.roster.rating_task() {
            self.reload_rating_views();
            self.reload_admin_reviews();
        }
    }

    fn reload_rating_views(&mut self) {
        self.reconcile_default_record_player(true);
        if self.active_tab == NavTab::CustomMatches {
            self.refresh_custom_matches(self.insights.query.page);
        }
        if let Some((platform, game)) = self.record.detail_target.clone() {
            if self.record.loading_detail {
                self.record.detail_dirty = true;
            } else {
                self.trigger_match_detail_reload(platform, game);
            }
        }
    }

    fn invalidate_publication_views(&mut self) {
        self.record.record_req_id = self.record.record_req_id.wrapping_add(1);
        self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1);
        self.record.record = None;
        self.record.loaded_record_query = None;
        self.record.pending_record_query = None;
        self.record.selected_match = None;
        self.record.loading_detail = false;
        self.record.loading_record = false;
        self.record.detail_dirty = false;
        self.record.detail_error = None;
        if !self.roster.awaiting_rating_publication()
            && self.report.as_ref().is_some_and(|report| {
                report.roster_revision < self.roster.roster_revision
                    || (report.roster_revision == self.roster.roster_revision
                        && report.run_id != self.roster.run_id)
            })
        {
            self.report = None;
        }
        self.standings.historical.clear();
        self.insights.matchups.clear();
        self.insights.historical_matchups.clear();
        self.insights.history.clear();
        self.invalidate_room_scores();
        self.invalidate_admin_match();
    }

    fn invalidate_room_scores(&mut self) {
        self.room.clear_live_scores();
        if self.room.mode == RoomMode::Manual {
            self.room.invalidate_plans();
        }
        self.community.forget_plan();
        self.community.board = None;
        self.community.can_publish = false;
    }

    fn use_offline_roster(&mut self) {
        self.insights.matchups.clear();
        self.insights.historical_matchups.clear();
        self.insights.history.clear();
        self.standings.historical.clear();
        if self.record.loading_record || self.record.loading_detail {
            // 已发出的请求不能在重连后冒充新会话的结果。
            self.record.record_req_id = self.record.record_req_id.wrapping_add(1);
            self.record.detail_req_id = self.record.detail_req_id.wrapping_add(1);
            self.record.pending_record_query = None;
            self.record.loading_record = false;
            self.record.loading_detail = false;
            self.record.detail_dirty = false;
        }
        self.roster.from_offline_cache = !self.roster.run_id.is_empty();
        self.roster.rating_status = None;
        self.invalidate_admin_match();
        self.room.resolving = false;
        self.invalidate_room_scores();
    }

    fn clear_live_room(&mut self) {
        self.community.clear_lobby();
        self.room.reset_live();
    }

    fn compute_room_plans(&mut self) {
        if self.room.balancing {
            return;
        }
        if !self.server.connected {
            self.room.error = Some("离线时只能查看快照，请先连接服务端".into());
            return;
        }
        let Some(publication) = self.roster.publication() else {
            self.room.error = Some("离线快照只供查看，请联网刷新名单后再分队".into());
            return;
        };
        let request = match self.room.balance_request(&self.roster) {
            Ok(request) => request,
            Err(err) => {
                self.room.error = Some(err);
                return;
            }
        };
        self.room.invalidate_plans();
        self.room.error = None;
        self.room.balancing = true;
        self.room.draft_request = Some(request.clone());
        self.runtime.send(AppCommand::BalanceLobby {
            req_id: self.room.balance_req_id,
            live: self.room.mode == RoomMode::Live,
            publication,
            request,
        });
    }

    fn toggle_registration(&mut self, cancel_id: Option<String>) {
        if self.room.registration_pending || self.room.mode != RoomMode::Live {
            return;
        }
        if !self.server.connected {
            self.room.registration_feedback = Some("请先连接服务端".into());
            return;
        }
        if !self.lcu.connected || self.lcu.phase != "Lobby" || !self.room.in_custom_lobby {
            self.room.registration_feedback = Some("请进入自定义房间并重新识别阵容".into());
            return;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        if self.room.expire_registration(now_ms) {
            return;
        }
        let req_id = self.room.registration_req_id.wrapping_add(1);
        let cmd = if let Some(id) = cancel_id {
            if !self
                .room
                .active_registration(now_ms)
                .is_some_and(|reg| reg.id == id)
            {
                return;
            }
            AppCommand::CancelRegistration { req_id, id }
        } else {
            if self.room.active_registration(now_ms).is_some() {
                return;
            }
            match self.room.registration_request(&self.lcu.platform_id) {
                Ok(request) => AppCommand::RegisterLobby { req_id, request },
                Err(err) => {
                    self.room.registration_feedback = Some(err);
                    return;
                }
            }
        };
        self.room.registration_req_id = req_id;
        self.room.registration_pending = true;
        self.room.registration_feedback = None;
        self.room.registration_status_error = None;
        self.watch_registration();
        self.runtime.send(cmd);
    }

    fn watch_registration(&self) {
        self.runtime.send(AppCommand::WatchRegistration {
            config_gen: self.config_gen,
            generation: self.room.registration_req_id,
            id: if self.room.registration_pending {
                None
            } else {
                self.room.registration_to_poll().map(str::to_owned)
            },
        });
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

    fn request_resolve_live_lobby(&mut self) {
        self.room.resolving = true;
        self.runtime.send(AppCommand::ResolveLiveLobby);
    }

    fn reset_admin_v2(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.admin_v2 = admin_v2::AdminV2::new(window, cx);
        self.admin_selected_player_id = None;
        self.admin_feedback = None;
        self.admin_lookup.invalidate();
        for input in [
            &self.admin_riot_query,
            &self.admin_edit_name,
            &self.admin_edit_note,
        ] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    fn begin_admin_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_admin_v2(window, cx);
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
                self.room.invalidate_plans();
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
        self.room.invalidate_plans();
    }

    fn connect_welcome(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.welcome.as_mut() else {
            return;
        };
        if form.pending.is_some() {
            return;
        }
        match welcome::validate(
            &self.cfg_server_url.read(cx).value(),
            &self.cfg_api_token.read(cx).value(),
        ) {
            Ok((server_url, token)) => {
                form.error = None;
                form.pending = Some((server_url.clone(), token.clone()));
                self.runtime
                    .send(AppCommand::VerifyWelcome { server_url, token });
            }
            Err(err) => form.error = Some(err),
        }
    }

    fn dismiss_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome = None;
        self.active_tab = NavTab::Record;
        self.cfg_server_url.update(cx, |s, cx| {
            s.set_value(self.cfg.server_url.clone(), window, cx)
        });
        self.cfg_api_token.update(cx, |s, cx| {
            s.set_masked(true, window, cx);
            s.set_value(self.cfg.api_token.clone(), window, cx);
        });
        self.cfg_admin_token.update(cx, |s, cx| {
            s.set_value(self.cfg.admin_token.clone(), window, cx)
        });
    }

    fn save_and_test_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.cfg_server_url.read(cx).value().to_string();
        let token = self.cfg_api_token.read(cx).value().to_string();
        let admin_token = self.cfg_admin_token.read(cx).value().to_string();
        let uploader = self.cfg_uploader_name.read(cx).value().to_string();
        let next_url = url.trim().trim_end_matches('/').to_string();
        let next_token = token.trim().to_string();
        let next_admin = admin_token.trim().to_string();
        let next_uploader = uploader.trim().to_string();
        let mut next_cfg = self.cfg.clone();
        next_cfg.server_url = next_url;
        next_cfg.api_token = next_token;
        next_cfg.admin_token = next_admin;
        next_cfg.uploader_name = next_uploader;
        if let Err(err) = self.persist_connection(next_cfg, window, cx) {
            self.settings_notice = Some(format!("保存配置失败: {err}"));
        }
    }

    fn persist_connection(
        &mut self,
        next_cfg: AppConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let endpoint_changed = self.cfg.server_url != next_cfg.server_url
            || self.cfg.api_token != next_cfg.api_token
            || self.cfg.admin_token != next_cfg.admin_token;
        save_config(&next_cfg)?;
        self.cfg = next_cfg;
        self.begin_admin_verification(window, cx);
        if endpoint_changed {
            self.server = ServerStatus::default();
            self.sync = SyncStatus::default();
            self.roster = RosterState::default();
            self.standings = seasons::StandingsView::default();
            self.record.season_id = None;
            self.insights = insights::Insights::default();
            self.custom_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            if let Some(resp) = load_roster_cache(&self.cfg.server_url) {
                self.roster.apply_response(resp, true);
            }
            self.clear_record_selection();
            self.close_match_detail();
            self.enrolling_puuids.clear();
            self.enrollment_notice = None;
            self.room = RoomViewState::default();
            self.community = Community::default();
            self.community.me = self
                .lcu
                .summoner
                .as_ref()
                .map(|m| m.puuid.clone())
                .unwrap_or_default();
            self.report = None;
            self.last_report = None;
            self.user_picked_player = false;
            self.expanded_player_id = None;
            self.last_server_probe_seq = 0;
            self.config_gen = self.config_gen.wrapping_add(1);
        }
        self.settings_notice = Some("配置已保存，正在校验连接与密钥...".to_string());
        self.runtime.send(AppCommand::ReloadConfig {
            config_gen: self.config_gen,
            server_url: self.cfg.server_url.clone(),
            token: self.cfg.api_token.clone(),
            admin_token: self.cfg.admin_token.clone(),
            auto_sync: self.cfg.auto_sync,
            uploader_name: self.cfg.uploader_name.clone(),
        });
        Ok(())
    }

    fn close_match_detail(&mut self) {
        self.record.reset_detail(None);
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
        if !release.can_install() {
            self.update.error = Some(
                "缺少可信的官方摘要或签名清单，请前往 GitHub Release 手动核验下载".to_string(),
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
        if let Some(work) = self.roster.enrollment_status(snap.puuid.trim()) {
            self.admin_lookup.error = Some(format!("此账号已提交变更：{}。", work.label()));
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
        self.runtime.send(AppCommand::CreatePlayer {
            note: None,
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
            scope: FeedbackScope::RecordDetail(self.record.detail_session_id),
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
        let e_update = entity.clone();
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
                    if this.active_tab != tab {
                        this.close_match_detail();
                    }
                    this.active_tab = tab;
                    if tab == NavTab::CustomMatches {
                        this.refresh_custom_matches(this.insights.query.page);
                    }
                    if tab == NavTab::Matchups {
                        this.load_matchups();
                    }
                    if tab == NavTab::Roster {
                        this.load_standings();
                    }
                    if tab == NavTab::Admin && this.roster.publication().is_some() {
                        this.reload_admin_reviews();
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
            &self.update,
            &self.install_kind,
            move |action, _w, cx| {
                e_update.update(cx, |this, cx| {
                    match action {
                        titlebar::UpdateAction::Check => this.trigger_check_update(),
                        titlebar::UpdateAction::Install => this.trigger_install_update(),
                        titlebar::UpdateAction::OpenRelease => this.open_update_release_page(),
                    }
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
            self.roster.season_id == Some(seasons::PRESEASON),
            &self.roster.client_puuids,
            self.lcu.summoner.as_ref(),
            self.record.selected_player_id.as_deref(),
            matches!(self.active_tab, NavTab::Record | NavTab::Roster),
            &self.search_input,
            &self.search_keyword,
            can_add_member,
            &self.enrolling_puuids,
            &self.roster,
            palette,
            density,
            move |pid, _w, cx| {
                e_rail_sel.update(cx, |this, cx| {
                    this.close_match_detail();
                    this.user_picked_player = true;
                    this.active_tab = NavTab::Record;
                    this.set_record_season(None);
                    this.request_player_record(pid, None, 1, false);
                    cx.notify();
                });
            },
            move |pid, _w, cx| {
                e_rail_self.update(cx, |this, cx| {
                    this.close_match_detail();
                    this.user_picked_player = false;
                    this.active_tab = NavTab::Record;
                    this.set_record_season(None);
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
        let e_d_action = entity.clone();
        let dock_panel = dock::render_dock(
            dock_width,
            self.dock_tab,
            &self.room,
            &self.insights,
            &self.roster,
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
            &self.community,
            dock::DockCallbacks {
                on_room_action: Rc::new(move |action, _w, cx| {
                    e_d_action.update(cx, |this, cx| {
                        this.room_action(action);
                        cx.notify();
                    })
                }),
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
                        this.room_action(RoomAction::Refresh);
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
            self.roster
                .rating_task()
                .filter(|task| task.is_pending() || task.status == "failed")
                .map(|task| RatingWork::automatic(Some(task))),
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
                    this.runtime.send(AppCommand::RefreshRatingStatus);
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
                let e11 = entity.clone();
                let picker =
                    self.season_picker(views::seasons::SeasonPage::Record, palette, density, cx);
                record::render_record_view(
                    &self.record,
                    picker,
                    &self.insights,
                    &self.icon_cache,
                    &self.asset_catalog,
                    &self.roster,
                    self.lcu.logged_in(),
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
                        on_toggle_rated_only: Rc::new(move |rated_only, _w, cx| {
                            e11.update(cx, |this, cx| {
                                this.record.rated_only = rated_only;
                                if let Some(id) = this.record.selected_player_id.clone() {
                                    let champ = this.record.champion_filter;
                                    this.request_player_record(id, champ, 1, false);
                                }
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
                                this.select_match(DetailSource::Personal, plat, gid);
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
                let mut page = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(density.gap))
                    .children(self.season_picker(
                        views::seasons::SeasonPage::Standings,
                        palette,
                        density,
                        cx,
                    ));
                let historical = self.standings.season_id.is_some();
                let shown = if historical {
                    self.standings.historical.data.as_ref()
                } else {
                    Some(&self.roster)
                };
                if views::seasons::is_preseason(&self.roster, self.standings.season_id) {
                    page.child(
                        views::card(palette, density)
                            .text_color(palette.text_secondary)
                            .child("预赛季仅保留战报，不设排行榜。请在个人战绩或总战绩中查看。"),
                    )
                } else if let Some(shown) = shown {
                    page.child(roster::render_roster_view(
                        shown,
                        historical,
                        self.expanded_player_id.as_deref(),
                        self.record.selected_player_id.as_deref(),
                        &self.search_keyword,
                        self.show_add_member_drawer && !historical,
                        &self.roster_lookup,
                        roster_query_matches,
                        self.lcu.summoner.as_ref(),
                        can_add_member && !historical,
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
                                    this.set_record_season(this.standings.season_id);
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
                                    this.runtime.send(AppCommand::RefreshRatingStatus);
                                    this.load_standings();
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
                    ))
                } else {
                    let load = &self.standings.historical;
                    let text = if let Some(err) = &load.error {
                        err.message.as_str()
                    } else if load.loading {
                        "正在加载历史排行榜…"
                    } else {
                        "历史排行榜需要连接服务端。"
                    };
                    page = page.child(
                        views::card(palette, density)
                            .text_color(palette.text_secondary)
                            .child(text.to_owned()),
                    );
                    if load.error.is_some() {
                        page = page.child(views::action_btn(
                            "season-retry",
                            "重试",
                            palette.bg_elevated,
                            palette.text_primary,
                            palette.bg_hover,
                            palette.border,
                            density,
                            move |_, cx| {
                                e4.update(cx, |this, cx| {
                                    this.load_standings();
                                    cx.notify();
                                });
                            },
                        ));
                    }
                    page
                }
            }
            NavTab::Matchups => self.render_matchups(palette, density, cx),
            NavTab::CustomMatches => self.render_custom_matches(palette, density, cx),
            NavTab::Admin => self.render_admin_v2(palette, density, cx),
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
                let e_register = entity.clone();
                let e_publish = entity.clone();
                room::render_room_view(
                    &self.insights,
                    &self.room,
                    &self.roster,
                    can_add_member,
                    &self.enrolling_puuids,
                    palette,
                    density,
                    &self.community,
                    room::RoomCallbacks {
                        on_publish_plan: Rc::new(move |_w, cx| {
                            e_publish.update(cx, |this, cx| {
                                this.publish_draft();
                                cx.notify();
                            })
                        }),
                        on_registration: Rc::new(move |cancel_id, _w, cx| {
                            e_register.update(cx, |this, cx| {
                                this.toggle_registration(cancel_id);
                                cx.notify();
                            });
                        }),
                        on_switch_mode: Rc::new(move |mode, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.room.switch_mode(mode);
                                this.prune_room_constraints();
                                if mode == RoomMode::Live {
                                    this.request_resolve_live_lobby();
                                }
                                cx.notify();
                            });
                        }),
                        on_refresh_live: Rc::new(move |_w, cx| {
                            e2.update(cx, |this, cx| {
                                if this.server.connected && this.roster.publication().is_none() {
                                    this.refresh_published_roster();
                                }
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
                                this.room.invalidate_plans();
                                this.prune_room_constraints();
                                cx.notify();
                            });
                        }),
                        on_clear_offline: Rc::new(move |_w, cx| {
                            e4.update(cx, |this, cx| {
                                this.room.selected_offline_ids.clear();
                                this.room.invalidate_plans();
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
                                        this.room.invalidate_plans();
                                    }
                                } else if idx < this.room.constraints.split_pairs.len() {
                                    this.room.constraints.split_pairs.remove(idx);
                                    this.room.invalidate_plans();
                                }
                                cx.notify();
                            });
                        }),
                        on_clear_constraints: Rc::new(move |_w, cx| {
                            e8.update(cx, |this, cx| {
                                this.room.constraints = Default::default();
                                this.room.pending_pair_member = None;
                                this.room.invalidate_plans();
                                this.room.notice = Some("已清空所有分队约束。".to_string());
                                cx.notify();
                            });
                        }),
                        on_nudge_score: Rc::new(move |key, delta, _w, cx| {
                            e9.update(cx, |this, cx| {
                                if this.room.nudge(key, delta) {
                                    this.room.invalidate_plans();
                                    cx.notify();
                                }
                            });
                        }),
                        on_reset_score: Rc::new(move |key, _w, cx| {
                            e10.update(cx, |this, cx| {
                                this.room.score_overrides.remove(&key);
                                this.room.invalidate_plans();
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
                                    this.community.remember_plan(&this.room, &this.roster);
                                    this.community.sync_board(&this.room, &this.roster);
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
                                    this.community.remember_plan(&this.room, &this.roster);
                                    this.community.sync_board(&this.room, &this.roster);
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
                let e9 = entity.clone();
                let e10 = entity.clone();
                let e11 = entity.clone();
                let e12 = entity.clone();
                let e13 = entity.clone();
                let e14 = entity.clone();
                let e15 = entity.clone();
                let e16 = entity.clone();
                let e17 = entity.clone();
                let e_room_setting = entity.clone();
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
                        on_room_setting: Rc::new(move |key, enabled, _w, cx| {
                            e_room_setting.update(cx, |this, cx| {
                                this.change_room_setting(key, enabled);
                                cx.notify();
                            })
                        }),
                        on_save_and_test: Rc::new(move |w, cx| {
                            e1.update(cx, |this, cx| {
                                this.save_and_test_settings(w, cx);
                                cx.notify();
                            });
                        }),
                        on_test_only: Rc::new(move |w, cx| {
                            e2.update(cx, |this, cx| {
                                this.begin_admin_verification(w, cx);
                                this.runtime.send(AppCommand::TestServerConnection);
                                cx.notify();
                            });
                        }),
                        on_verify_admin: Rc::new(move |w, cx| {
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
                                    this.save_and_test_settings(w, cx);
                                } else {
                                    this.begin_admin_verification(w, cx);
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

        let detail_open = matches!(self.active_tab, NavTab::Record | NavTab::CustomMatches)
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
            let anim_seq = self.record.detail_session_id as usize;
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
                &self.roster,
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
                        let season_id = this
                            .record
                            .selected_match
                            .as_ref()
                            .and_then(|detail| detail.season_id);
                        this.user_picked_player = true;
                        this.active_tab = NavTab::Record;
                        this.close_match_detail();
                        this.set_record_season(
                            season_id.filter(|id| Some(*id) != this.roster.season_id),
                        );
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
                Rc::new(move |plat, gid, _ov, w, cx| {
                    e_override.update(cx, |this, cx| {
                        this.close_match_detail();
                        this.open_admin_match(plat, gid, w, cx);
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
            .when_some(
                self.enrollment_notice.as_ref(),
                |el, (message, pending, _)| {
                    el.child(
                        div()
                            .px_3()
                            .py_1()
                            .text_size(px(density.fs_sm))
                            .text_color(if *pending {
                                palette.amber
                            } else {
                                palette.green
                            })
                            .bg(if *pending {
                                palette.amber_soft
                            } else {
                                palette.green_soft
                            })
                            .child(message.clone()),
                    )
                },
            )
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
            .when_some(self.welcome.as_ref(), |root, form| {
                let connect = entity.clone();
                let skip = entity.clone();
                root.child(welcome::render(
                    &self.cfg_server_url,
                    &self.cfg_api_token,
                    form.pending.is_some(),
                    form.error.as_deref(),
                    palette,
                    density,
                    Rc::new(move |_, cx| {
                        connect.update(cx, |this, cx| {
                            this.connect_welcome(cx);
                            cx.notify();
                        })
                    }),
                    Rc::new(move |w, cx| {
                        skip.update(cx, |this, cx| {
                            this.dismiss_welcome(w, cx);
                            cx.notify();
                        })
                    }),
                ))
            })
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
    fn welcome_is_only_for_unconfigured_connections() {
        let mut cfg = AppConfig::default();
        assert!(WelcomeState::for_config(&cfg).is_some());
        cfg.api_token = "member".into();
        assert!(WelcomeState::for_config(&cfg).is_none());
        cfg.api_token.clear();
        cfg.admin_token = "admin".into();
        assert!(WelcomeState::for_config(&cfg).is_none());
        cfg.server_url.clear();
        assert!(WelcomeState::for_config(&cfg).is_some());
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

        // 旧配置默认开启检查提醒，自动模式优先直连 GitHub。
        assert!(legacy.auto_check_update);
        assert_eq!(legacy.github_mirror, GithubMirrorPreset::Auto);
        assert_eq!(legacy.github_mirror_custom_url, "");

        // 浅色主题下海克斯图标槽位仍须使用不透明深色兜底背景与亮色占位前景色
        assert!(light_default.aug_bg_prismatic.l < 0.30);
        assert!(light_default.aug_bg_gold.l < 0.30);
        assert!(light_default.aug_bg_silver.l < 0.30);
        assert!(light_default.aug_bg_default.l < 0.30);
        assert!(light_default.aug_fallback_fg.l > 0.85);
    }
}
