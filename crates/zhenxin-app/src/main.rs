#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ZhenxinHex 桌面客户端主入口与 GPUI 根视图壳层。
//!
//! 布局结构：38px 自定义无边框标题栏 + 68px 左侧导航栏 + 可滚动主内容区 + 28px 底部状态栏。
//! 同时集成 Windows 系统托盘（`tray-icon`）、本地配置与离线名单缓存持久化、
//! 后台 Tokio 通道事件轮询以及 `zhenxin-core` 均衡分组引擎。

mod api;
mod config;
mod runtime;
mod state;
mod theme;
mod tray;
mod ui;
mod views;

use config::{
    asset_cache_stats, clear_asset_cache, load_config, save_config, save_roster_cache, AppConfig,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    div, px, size, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, IntoElement,
    ParentElement as _, Render, RenderImage, Styled as _, Subscription, TaskExt as _, Window,
    WindowBounds, WindowOptions,
};
use runtime::RuntimeHandle;
use state::{
    AppCommand, AppEvent, LcuStatus, NavTab, RecordViewState, RoomMode, RoomViewState, RosterState,
    ServerStatus, SummonerSnapshot, SyncStatus,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tray::{AppTray, TrayAction};
use ui::{sidebar, statusbar, titlebar};
use views::{decode_png_render_image, record, room, roster, settings};
use zhenxin_core::{balance_teams, BalanceMember, ScoringConfig, DEFAULT_MU};

const DEFAULT_WIDTH: f32 = 1280.0;
const DEFAULT_HEIGHT: f32 = 800.0;
const MIN_WIDTH: f32 = 980.0;
const MIN_HEIGHT: f32 = 640.0;
const POLL_INTERVAL_MS: u64 = 120;

struct ZhenxinApp {
    cfg: AppConfig,
    active_tab: NavTab,
    runtime: RuntimeHandle,
    tray: Option<AppTray>,
    allow_close: Rc<Cell<bool>>,
    min_to_tray_flag: Rc<Cell<bool>>,
    lcu: LcuStatus,
    server: ServerStatus,
    sync: SyncStatus,
    roster: RosterState,
    record: RecordViewState,
    room: RoomViewState,
    icon_cache: HashMap<String, Arc<RenderImage>>,
    expanded_player_id: Option<String>,
    search_keyword: String,
    lookup_result: Option<SummonerSnapshot>,
    lookup_error: Option<String>,
    settings_notice: Option<String>,
    cache_bytes: u64,
    cache_files: usize,
    search_input: Entity<InputState>,
    add_display_name: Entity<InputState>,
    add_note: Entity<InputState>,
    add_riot_query: Entity<InputState>,
    cfg_min_matches: Entity<InputState>,
    cfg_min_duration: Entity<InputState>,
    cfg_perf_weight: Entity<InputState>,
    cfg_display_base: Entity<InputState>,
    cfg_display_scale: Entity<InputState>,
    cfg_server_url: Entity<InputState>,
    cfg_api_token: Entity<InputState>,
    cfg_uploader_name: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl ZhenxinApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cfg = load_config();
        let cached_roster = config::load_roster_cache();
        let mut roster_state = RosterState::default();
        if let Some(resp) = cached_roster {
            roster_state.apply_response(resp, true);
        }
        let (cache_bytes, cache_files) = asset_cache_stats();

        let allow_close = Rc::new(Cell::new(false));
        let min_to_tray_flag = Rc::new(Cell::new(cfg.minimize_to_tray));
        let allow_close_cb = allow_close.clone();
        let min_to_tray_cb = min_to_tray_flag.clone();
        window.on_window_should_close(cx, move |window, _| {
            if allow_close_cb.get() || !min_to_tray_cb.get() {
                true
            } else {
                window.minimize_window();
                false
            }
        });

        let tray = match AppTray::create("ZhenxinHex") {
            Ok(t) => Some(t),
            Err(err) => {
                tracing::warn!("初始化系统托盘失败: {err}");
                None
            }
        };

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索玩家昵称 / Riot ID..."));
        let add_display_name =
            cx.new(|cx| InputState::new(window, cx).placeholder("显示名（如 小明）"));
        let add_note = cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选）"));
        let add_riot_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("name#tag（LCU 查找）"));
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
                .placeholder("MEMBER_TOKEN 或 ADMIN_TOKEN")
                .default_value(cfg.api_token.clone())
        });
        let cfg_uploader_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空则自动使用当前召唤师名")
                .default_value(cfg.uploader_name.clone())
        });
        cfg_api_token.update(cx, |s, cx| s.set_masked(true, window, cx));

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

        let runtime = RuntimeHandle::start(cfg.clone());
        let app = Self {
            cfg,
            active_tab: NavTab::Record,
            runtime,
            tray,
            allow_close,
            min_to_tray_flag,
            lcu: LcuStatus::default(),
            server: ServerStatus::default(),
            sync: SyncStatus::default(),
            roster: roster_state,
            record: RecordViewState::default(),
            room: RoomViewState::default(),
            icon_cache: HashMap::new(),
            expanded_player_id: None,
            search_keyword: String::new(),
            lookup_result: None,
            lookup_error: None,
            settings_notice: None,
            cache_bytes,
            cache_files,
            search_input,
            add_display_name,
            add_note,
            add_riot_query,
            cfg_min_matches,
            cfg_min_duration,
            cfg_perf_weight,
            cfg_display_base,
            cfg_display_scale,
            cfg_server_url,
            cfg_api_token,
            cfg_uploader_name,
            _subscriptions: vec![search_sub],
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
                self.lcu = status;
                self.update_tray_tooltip();
            }
            AppEvent::ServerStatusUpdated(status) => {
                self.server = status;
            }
            AppEvent::SyncUpdated(status) => {
                self.sync = status;
                self.update_tray_tooltip();
            }
            AppEvent::RosterUpdated {
                roster,
                from_offline_cache,
            } => {
                if !from_offline_cache {
                    if let Err(err) = save_roster_cache(&roster) {
                        tracing::warn!("写入离线名单快照失败: {err}");
                    }
                }
                self.roster.apply_response(roster, from_offline_cache);
                self.sync_scoring_inputs(window, cx);
                if self.record.selected_player_id.is_none() {
                    if let Some(first) = self.roster.players.first() {
                        let id = first.id.clone();
                        self.record.selected_player_id = Some(id.clone());
                        if !from_offline_cache && self.server.connected {
                            self.request_player_record(id, None, 1);
                        }
                    }
                }
                self.update_tray_tooltip();
            }
            AppEvent::RosterError(err) => {
                self.roster.loading = false;
                self.roster.error = Some(err);
            }
            AppEvent::RecordLoaded(res) => {
                self.record.loading_record = false;
                match *res {
                    Ok(resp) => {
                        let keys: Vec<String> = resp
                            .matches
                            .iter()
                            .map(|m| format!("champ:{}", m.my_participant.champion_id))
                            .collect();
                        self.record.selected_player_id = Some(resp.player.id.clone());
                        self.record.page = resp.page.max(1);
                        self.record.error = None;
                        self.record.record = Some(resp);
                        for key in keys {
                            self.request_missing_icon(key);
                        }
                    }
                    Err(err) => {
                        self.record.error = Some(err);
                    }
                }
            }
            AppEvent::MatchDetailLoaded(res) => {
                self.record.loading_detail = false;
                match res {
                    Ok(detail) => {
                        let mut keys = Vec::new();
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
                        }
                        self.record.error = None;
                        self.record.selected_match = Some(detail);
                        for key in keys {
                            self.request_missing_icon(key);
                        }
                    }
                    Err(err) => {
                        self.record.error = Some(err);
                    }
                }
            }
            AppEvent::LobbyResolved {
                in_custom_lobby,
                members,
                display_base,
                error,
            } => {
                self.room.resolving = false;
                self.room.in_custom_lobby = in_custom_lobby;
                if display_base > 0 {
                    self.roster.config.display_base = display_base;
                }
                self.room.live_members = members;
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
            AppEvent::ActionFeedback { ok, message } => {
                self.settings_notice = Some(message.clone());
                if self.active_tab == NavTab::Room {
                    if ok {
                        self.room.notice = Some(message);
                        self.room.error = None;
                    } else {
                        self.room.error = Some(message);
                    }
                } else if !ok && self.active_tab == NavTab::Record {
                    self.record.error = Some(message);
                } else if !ok && self.active_tab == NavTab::Roster {
                    self.roster.error = Some(message);
                }
            }
            AppEvent::SummonerLookedUp(res) => match res {
                Ok(snap) => {
                    self.lookup_error = None;
                    self.lookup_result = Some(snap);
                }
                Err(err) => {
                    self.lookup_result = None;
                    self.lookup_error = Some(err);
                }
            },
            AppEvent::IconLoaded { key, bytes } => {
                if let Some(rendered) = decode_png_render_image(&bytes) {
                    self.icon_cache.insert(key, rendered);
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
                window.activate_window();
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

    fn request_missing_icon(&self, key: String) {
        if !self.icon_cache.contains_key(&key) {
            self.runtime.send(AppCommand::RequestIcon { key });
        }
    }

    fn request_player_record(&mut self, id: String, champion_id: Option<i32>, page: usize) {
        self.record.selected_player_id = Some(id.clone());
        self.record.champion_filter = champion_id;
        self.record.page = page.max(1);
        self.record.loading_record = true;
        self.record.error = None;
        self.runtime.send(AppCommand::LoadPlayerRecord {
            id,
            champion_id,
            page: page.max(1),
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
                self.room.notice = Some(format!("已生成 {} 套均衡分组方案。", plans.len()));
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
            self.room.notice = Some("已复制当前分组方案到剪贴板。".to_string());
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
    }

    fn save_and_test_settings(&mut self, cx: &mut Context<Self>) {
        let url = self.cfg_server_url.read(cx).value().to_string();
        let token = self.cfg_api_token.read(cx).value().to_string();
        let uploader = self.cfg_uploader_name.read(cx).value().to_string();
        self.cfg.server_url = url.trim().trim_end_matches('/').to_string();
        self.cfg.api_token = token.trim().to_string();
        self.cfg.uploader_name = uploader.trim().to_string();
        match save_config(&self.cfg) {
            Ok(()) => {
                self.settings_notice = Some("配置已保存，正在测试连接...".to_string());
                self.runtime.send(AppCommand::ReloadConfig {
                    server_url: self.cfg.server_url.clone(),
                    token: self.cfg.api_token.clone(),
                    auto_sync: self.cfg.auto_sync,
                    uploader_name: self.cfg.uploader_name.clone(),
                });
            }
            Err(err) => {
                self.settings_notice = Some(format!("保存配置失败: {err}"));
            }
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.cfg.theme = self.cfg.theme.toggled();
        theme::apply_theme(self.cfg.theme, cx);
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存主题偏好失败: {err}"));
        }
    }

    fn toggle_auto_sync(&mut self, enabled: bool) {
        self.cfg.auto_sync = enabled;
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存自动同步偏好失败: {err}"));
            return;
        }
        self.runtime.send(AppCommand::ReloadConfig {
            server_url: self.cfg.server_url.clone(),
            token: self.cfg.api_token.clone(),
            auto_sync: enabled,
            uploader_name: self.cfg.uploader_name.clone(),
        });
    }

    fn toggle_min_to_tray(&mut self, enabled: bool) {
        self.cfg.minimize_to_tray = enabled;
        self.min_to_tray_flag.set(enabled);
        if let Err(err) = save_config(&self.cfg) {
            self.settings_notice = Some(format!("保存托盘偏好失败: {err}"));
        }
    }

    fn clear_cache(&mut self) {
        match clear_asset_cache() {
            Ok((bytes, count)) => {
                self.icon_cache.clear();
                self.cache_bytes = 0;
                self.cache_files = 0;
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
                self.roster.error = Some(parse_err("最少名单人数"));
                return;
            }
        };
        let min_duration_secs = match self.cfg_min_duration.read(cx).value().trim().parse::<i32>() {
            Ok(v) => v,
            Err(_) => {
                self.roster.error = Some(parse_err("最短时长(秒)"));
                return;
            }
        };
        let perf_weight = match self.cfg_perf_weight.read(cx).value().trim().parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                self.roster.error = Some(parse_err("表现权重"));
                return;
            }
        };
        let display_base = match self.cfg_display_base.read(cx).value().trim().parse::<i32>() {
            Ok(v) => v,
            Err(_) => {
                self.roster.error = Some(parse_err("展示基准分"));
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
                self.roster.error = Some(parse_err("展示比例"));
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
            self.roster.error = Some(err);
            return;
        }
        self.roster.error = None;
        self.runtime
            .send(AppCommand::UpdateScoringConfig { config });
    }

    fn lookup_summoner(&mut self, cx: &mut Context<Self>) {
        let query = self.add_riot_query.read(cx).value().trim().to_string();
        if query.is_empty() {
            self.lookup_error = Some("请输入 name#tag 后再查找。".to_string());
            return;
        }
        self.lookup_error = None;
        self.runtime
            .send(AppCommand::LookupSummonerByName { query });
    }

    fn create_player_from_lookup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snap) = self.lookup_result.clone() else {
            self.lookup_error = Some("请先点击「LCU 查找」定位账号。".to_string());
            return;
        };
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
        let platform_id = if self.lcu.platform_id.is_empty() {
            "CN".to_string()
        } else {
            self.lcu.platform_id.clone()
        };
        self.runtime.send(AppCommand::CreatePlayer {
            display_name: final_name,
            note,
            puuid: snap.puuid,
            platform_id,
            game_name: snap.game_name,
            tag_line: snap.tag_line,
        });
        self.add_display_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.add_note
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn bind_lookup_to_player(
        &mut self,
        player_id: String,
        is_primary: bool,
        _cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.lookup_result.clone() else {
            self.lookup_error = Some("请先点击「LCU 查找」定位账号。".to_string());
            return;
        };
        let platform_id = if self.lcu.platform_id.is_empty() {
            "CN".to_string()
        } else {
            self.lcu.platform_id.clone()
        };
        self.runtime.send(AppCommand::BindAccount {
            player_id,
            puuid: snap.puuid,
            platform_id,
            game_name: snap.game_name,
            tag_line: snap.tag_line,
            is_primary,
        });
    }

    fn quick_add_lobby_member(&mut self, member: zhenxin_core::ResolvedLobbyMember) {
        let (game_name, tag_line) = member
            .account_label
            .rsplit_once('#')
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .unwrap_or_else(|| (member.account_label.clone(), String::new()));
        let platform_id = if self.lcu.platform_id.is_empty() {
            "CN".to_string()
        } else {
            self.lcu.platform_id.clone()
        };
        self.runtime.send(AppCommand::CreatePlayer {
            display_name: member.display_name,
            note: None,
            puuid: member.puuid,
            platform_id,
            game_name,
            tag_line,
        });
    }
}

impl Render for ZhenxinApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::Palette::for_pref(self.cfg.theme);
        let is_dark = self.cfg.theme.is_dark();
        let is_admin = self.server.is_admin();
        let entity = cx.entity();

        let e_theme = entity.clone();
        let tb = titlebar::render_titlebar(
            &self.search_input,
            palette,
            is_dark,
            self.roster.from_offline_cache,
            move |_w, cx| {
                e_theme.update(cx, |this, cx| {
                    this.toggle_theme(cx);
                    cx.notify();
                });
            },
        );

        let e_nav = entity.clone();
        let sb = sidebar::render_sidebar(
            self.active_tab,
            palette,
            self.room.in_custom_lobby,
            move |tab, _w, cx| {
                e_nav.update(cx, |this, cx| {
                    this.active_tab = tab;
                    if tab == NavTab::Room && this.room.mode == RoomMode::Live {
                        this.room.resolving = true;
                        this.runtime.send(AppCommand::ResolveLiveLobby);
                    }
                    cx.notify();
                });
            },
        );

        let e_sb_sync = entity.clone();
        let e_sb_ref = entity.clone();
        let status_bar = statusbar::render_statusbar(
            &self.lcu,
            &self.server,
            &self.sync,
            palette,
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
        );

        let content = match self.active_tab {
            NavTab::Record => {
                let e1 = entity.clone();
                let e2 = entity.clone();
                let e3 = entity.clone();
                let e4 = entity.clone();
                let e5 = entity.clone();
                let e6 = entity.clone();
                let e7 = entity.clone();
                let e8 = entity.clone();
                let e9 = entity.clone();
                record::render_record_view(
                    &self.record,
                    &self.roster.players,
                    &self.icon_cache,
                    is_admin,
                    palette,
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
                                    this.request_player_record(id, champ, 1);
                                    cx.notify();
                                }
                            });
                        }),
                        on_change_page: Rc::new(move |page, _w, cx| {
                            e3.update(cx, |this, cx| {
                                if let Some(id) = this.record.selected_player_id.clone() {
                                    let champ = this.record.champion_filter;
                                    this.request_player_record(id, champ, page);
                                    cx.notify();
                                }
                            });
                        }),
                        on_select_match: Rc::new(move |plat, gid, _w, cx| {
                            e4.update(cx, |this, cx| {
                                this.record.loading_detail = true;
                                this.runtime.send(AppCommand::LoadMatchDetail {
                                    platform_id: plat,
                                    game_id: gid,
                                });
                                cx.notify();
                            });
                        }),
                        on_close_match: Rc::new(move |_w, cx| {
                            e5.update(cx, |this, cx| {
                                this.record.selected_match = None;
                                cx.notify();
                            });
                        }),
                        on_open_player: Rc::new(move |pid, _w, cx| {
                            e6.update(cx, |this, cx| {
                                this.request_player_record(pid, None, 1);
                                cx.notify();
                            });
                        }),
                        on_override_match: Rc::new(move |plat, gid, ov, _w, cx| {
                            e7.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::OverrideMatch {
                                    platform_id: plat,
                                    game_id: gid,
                                    manual_override: ov,
                                });
                                cx.notify();
                            });
                        }),
                        on_sync_self: Rc::new(move |_w, cx| {
                            e8.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::SyncSelfMatches);
                                cx.notify();
                            });
                        }),
                        on_select_roster_player: Rc::new(move |pid, _w, cx| {
                            e9.update(cx, |this, cx| {
                                this.request_player_record(pid, None, 1);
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
                let e10 = entity.clone();
                let e11 = entity.clone();
                roster::render_roster_view(
                    &self.roster,
                    self.expanded_player_id.as_deref(),
                    &self.search_keyword,
                    self.lookup_result.as_ref(),
                    self.lookup_error.as_deref(),
                    is_admin,
                    self.sync.running,
                    roster::RosterInputs {
                        add_display_name: &self.add_display_name,
                        add_note: &self.add_note,
                        add_riot_query: &self.add_riot_query,
                        cfg_min_matches: &self.cfg_min_matches,
                        cfg_min_duration: &self.cfg_min_duration,
                        cfg_perf_weight: &self.cfg_perf_weight,
                        cfg_display_base: &self.cfg_display_base,
                        cfg_display_scale: &self.cfg_display_scale,
                    },
                    palette,
                    roster::RosterCallbacks {
                        on_open_record: Rc::new(move |pid, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.active_tab = NavTab::Record;
                                this.request_player_record(pid, None, 1);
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
                        on_lookup_riot: Rc::new(move |_w, cx| {
                            e5.update(cx, |this, cx| {
                                this.lookup_summoner(cx);
                                cx.notify();
                            });
                        }),
                        on_create_player: Rc::new(move |w, cx| {
                            e6.update(cx, |this, cx| {
                                this.create_player_from_lookup(w, cx);
                                cx.notify();
                            });
                        }),
                        on_bind_to_selected: Rc::new(move |pid, is_primary, _w, cx| {
                            e7.update(cx, |this, cx| {
                                this.bind_lookup_to_player(pid, is_primary, cx);
                                cx.notify();
                            });
                        }),
                        on_unbind_account: Rc::new(move |puuid, pid, _w, cx| {
                            e8.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::UnbindAccount {
                                    puuid,
                                    player_id: pid,
                                });
                                cx.notify();
                            });
                        }),
                        on_delete_player: Rc::new(move |pid, name, _w, cx| {
                            e9.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::DeletePlayer {
                                    player_id: pid,
                                    display_name: name,
                                });
                                cx.notify();
                            });
                        }),
                        on_save_config: Rc::new(move |_w, cx| {
                            e10.update(cx, |this, cx| {
                                this.save_scoring_config(cx);
                                cx.notify();
                            });
                        }),
                        on_recompute: Rc::new(move |_w, cx| {
                            e11.update(cx, |this, cx| {
                                this.runtime.send(AppCommand::RecomputeRatings);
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
                room::render_room_view(
                    &self.room,
                    &self.roster.players,
                    self.roster.config.display_base,
                    is_admin,
                    palette,
                    room::RoomCallbacks {
                        on_switch_mode: Rc::new(move |mode, _w, cx| {
                            e1.update(cx, |this, cx| {
                                this.room.mode = mode;
                                this.room.plans.clear();
                                this.room.current_plan_idx = 0;
                                this.room.error = None;
                                this.room.notice = None;
                                this.room.pending_pair_member = None;
                                this.prune_room_constraints();
                                if mode == RoomMode::Live {
                                    this.room.resolving = true;
                                    this.runtime.send(AppCommand::ResolveLiveLobby);
                                }
                                cx.notify();
                            });
                        }),
                        on_refresh_live: Rc::new(move |_w, cx| {
                            e2.update(cx, |this, cx| {
                                this.room.resolving = true;
                                this.runtime.send(AppCommand::ResolveLiveLobby);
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
                                this.prune_room_constraints();
                                cx.notify();
                            });
                        }),
                        on_clear_offline: Rc::new(move |_w, cx| {
                            e4.update(cx, |this, cx| {
                                this.room.selected_offline_ids.clear();
                                this.room.plans.clear();
                                this.room.current_plan_idx = 0;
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
                                    }
                                } else if idx < this.room.constraints.split_pairs.len() {
                                    this.room.constraints.split_pairs.remove(idx);
                                }
                                cx.notify();
                            });
                        }),
                        on_clear_constraints: Rc::new(move |_w, cx| {
                            e8.update(cx, |this, cx| {
                                this.room.constraints = Default::default();
                                this.room.pending_pair_member = None;
                                this.room.notice = Some("已清空所有分组约束。".to_string());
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
                                cx.notify();
                            });
                        }),
                        on_reset_score: Rc::new(move |key, _w, cx| {
                            e10.update(cx, |this, cx| {
                                this.room.score_overrides.remove(&key);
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
                settings::render_settings_view(
                    &self.cfg,
                    &self.server,
                    self.cache_bytes,
                    self.cache_files,
                    self.settings_notice.as_deref(),
                    settings::SettingsInputs {
                        server_url: &self.cfg_server_url,
                        api_token: &self.cfg_api_token,
                        uploader_name: &self.cfg_uploader_name,
                    },
                    palette,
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
                        on_toggle_theme: Rc::new(move |_w, cx| {
                            e3.update(cx, |this, cx| {
                                this.toggle_theme(cx);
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
                    },
                )
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .text_color(palette.text_primary)
            .child(tb)
            .child(
                div().flex_1().min_h_0().flex().flex_row().child(sb).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .p_4()
                        .child(content),
                ),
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

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            let cfg = load_config();
            theme::apply_theme(cfg.theme, cx);

            let bounds = Bounds::centered(None, size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ZhenxinApp::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
