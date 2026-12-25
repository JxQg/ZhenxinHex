//! 主舞台右侧抽屉式详尽对局详情组件（WeGame 海克斯乱斗 7 列战报风格，一屏等比自适应）。
//!
//! 遵循胜方在上、败方在下的阵营顺序，严格对齐 7 列展示，并根据抽屉实际可用宽高
//! 自动计算统一等比缩放系数，让常规 10 人对局在不出现横向与纵向滚动条的前提下完整呈现：
//! 1. 英雄头像（含英雄等级角标）+ 竖排双召 + 玩家名/MVP/SVP/路人入名单
//! 2. 单局评分
//! 3. KDA 与参团率
//! 4. 海克斯强化（纯图标单行排布，按白银/黄金/棱彩边框区分 + 悬停 Tooltip；非海克斯模式自动隐藏）
//! 5. 6+1 出装（前 6 格圆角方块 + 第 7 格圆形饰品，悬停 Tooltip 显示装备中文名）
//! 6. 输出 / 承伤 / 治疗占比进度条
//! 7. OpenSkill 分差与变动轨迹（before → after）

use crate::state::ParticipantAddTarget;
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, format_duration, format_timestamp};
use crate::views::{action_btn, asset_icon_slot, ActionCb, OverrideCb, StrCb};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::tooltip::Tooltip;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, px, relative, App, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, RenderImage, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use zhenxin_core::{
    score_match_participants, IngestParticipant, MatchDetailResponse, MatchParticipantScore,
    ParticipantRatingDelta, PlayerProfile,
};
use zhenxin_lcu::{normalize_augment_mode, AugmentRarity, GameAssetCatalog};

pub type ParticipantAddCb = Rc<dyn Fn(ParticipantAddTarget, &mut Window, &mut App)>;

/// 根据抽屉宽高与对局人数推算的一屏等比缩放度量。
#[derive(Clone, Copy, Debug)]
struct FitMetrics {
    scale: f32,
    needs_v_scroll: bool,
    needs_h_scroll: bool,
    aug_slots: usize,
    aug_gap: f32,
    item_gap: f32,
    header_px: f32,
    header_py: f32,
    body_px: f32,
    body_py: f32,
    section_gap: f32,
    row_pl: f32,
    row_pr: f32,
    row_py: f32,
    team_header_py: f32,
    col_header_py: f32,
    col_gap: f32,
    fs_title: f32,
    fs_base: f32,
    fs_sm: f32,
    fs_xs: f32,
    fs_sub: f32,
    fs_badge: f32,
    radius: f32,
    radius_lg: f32,
    icon_champ: f32,
    icon_spell: f32,
    icon_aug: f32,
    icon_item: f32,
    bar_h: f32,
    bar_label_w: f32,
    bar_val_w: f32,
    col_player_min: f32,
    col_score: f32,
    col_kda: f32,
    col_aug: f32,
    col_items: f32,
    col_bars: f32,
    col_delta: f32,
    total_table_min_w: f32,
}

impl FitMetrics {
    #[allow(clippy::too_many_arguments)]
    fn compute(
        drawer_w: f32,
        drawer_h: f32,
        has_augments: bool,
        max_aug_slots: usize,
        team_count: usize,
        participant_count: usize,
        banner_count: usize,
        density: DensityMetrics,
    ) -> Self {
        let safe_w = drawer_w.max(360.0);
        let safe_h = drawer_h.max(320.0);
        let teams = team_count.max(1) as f32;
        let players = participant_count.max(2) as f32;
        let banners = banner_count as f32;
        let aug_slots = if has_augments {
            max_aug_slots.clamp(4, 6)
        } else {
            0
        };

        // 1.0x 基准尺寸：由实际槽位数精确推导海克斯与出装列宽，避免多槽位溢出裁剪
        let base_body_px = 12.0;
        let base_body_py = 10.0;
        let base_row_pl = 12.0;
        let base_row_pr = 10.0;
        let base_col_gap = 8.0;
        let base_player = 186.0;
        let base_score = 48.0;
        let base_kda = 78.0;
        let base_aug_icon = 24.0;
        let base_aug_gap = 3.0;
        let base_aug = if has_augments {
            aug_slots as f32 * base_aug_icon
                + aug_slots.saturating_sub(1) as f32 * base_aug_gap
                + 2.0
        } else {
            0.0
        };
        let base_item_icon = 22.0;
        let base_item_gap = 2.5;
        let base_items = 7.0 * base_item_icon + 6.0 * base_item_gap + 2.0;
        let base_bars = 158.0;
        let base_delta = 68.0;
        let gap_count = if has_augments { 6.0 } else { 5.0 };
        let base_total_w = base_body_px * 2.0
            + base_row_pl
            + base_row_pr
            + gap_count * base_col_gap
            + base_player
            + base_score
            + base_kda
            + base_aug
            + base_items
            + base_bars
            + base_delta
            + 6.0;

        let base_header_h = 54.0;
        let base_banner_h = 34.0;
        let base_section_gap = 10.0;
        let base_team_header_h = 30.0;
        let base_col_header_h = 24.0;
        let base_row_h = 46.0;
        let blocks = banners + teams;
        let base_total_h = base_header_h
            + base_body_py * 2.0
            + banners * base_banner_h
            + (blocks - 1.0).max(0.0) * base_section_gap
            + teams * (base_team_header_h + base_col_header_h + 2.0)
            + players * base_row_h
            + 8.0;

        let w_scale = (safe_w - 4.0) / base_total_w;
        let h_scale = (safe_h - 4.0) / base_total_h;
        let max_scale = if density.is_compact { 1.06 } else { 1.24 };
        let min_scale = 0.56;
        let raw_scale = w_scale.min(h_scale);
        let scale = raw_scale.clamp(min_scale, max_scale);
        let needs_v_scroll = h_scale < min_scale;

        // 若抽屉宽度极端收窄导致 w_scale < scale，优先按可读下限收敛；再不够才启用横向滚动避免裁剪
        let x_fit = (w_scale / scale).clamp(0.75, 1.0);
        let sx = scale * x_fit;

        let icon_champ = (34.0 * scale).clamp(22.0, 44.0);
        let icon_spell = ((icon_champ - 2.0) / 2.0).max(10.0);
        let aug_gap = (base_aug_gap * sx).clamp(2.0, 4.0);
        let icon_aug = (base_aug_icon * sx).clamp(15.0, 32.0);
        let col_aug = if has_augments {
            (aug_slots as f32 * icon_aug + aug_slots.saturating_sub(1) as f32 * aug_gap + 2.0)
                .ceil()
        } else {
            0.0
        };
        let item_gap = (base_item_gap * sx).clamp(1.5, 3.5);
        let icon_item = (base_item_icon * sx).clamp(14.0, 29.0);
        let col_items = (7.0 * icon_item + 6.0 * item_gap + 2.0).ceil();

        let body_px = (base_body_px * sx).clamp(6.0, 18.0);
        let row_pl = (base_row_pl * sx).clamp(8.0, 16.0);
        let row_pr = (base_row_pr * sx).clamp(6.0, 14.0);
        let col_gap = (base_col_gap * sx).clamp(4.0, 12.0);
        let col_player_min = (base_player * sx).clamp(124.0, 260.0);
        let col_score = (base_score * sx).clamp(34.0, 66.0);
        let col_kda = (base_kda * sx).clamp(56.0, 108.0);
        let col_bars = (base_bars * sx).clamp(108.0, 224.0);
        let col_delta = (base_delta * sx).clamp(48.0, 96.0);
        let total_table_min_w = row_pl
            + row_pr
            + gap_count * col_gap
            + col_player_min
            + col_score
            + col_kda
            + col_aug
            + col_items
            + col_bars
            + col_delta
            + 2.0;
        let needs_h_scroll = total_table_min_w + body_px * 2.0 > safe_w - 2.0;

        Self {
            scale,
            needs_v_scroll,
            needs_h_scroll,
            aug_slots,
            aug_gap,
            item_gap,
            header_px: (14.0 * sx).clamp(8.0, 20.0),
            header_py: (9.0 * scale).clamp(5.0, 14.0),
            body_px,
            body_py: (base_body_py * scale).clamp(5.0, 14.0),
            section_gap: (base_section_gap * scale).clamp(5.0, 14.0),
            row_pl,
            row_pr,
            row_py: (5.5 * scale).clamp(2.5, 9.0),
            team_header_py: (5.5 * scale).clamp(3.0, 9.0),
            col_header_py: (4.0 * scale).clamp(2.0, 7.0),
            col_gap,
            fs_title: (15.0 * scale).clamp(11.5, 19.0),
            fs_base: (13.5 * scale).clamp(10.5, 17.0),
            fs_sm: (12.0 * scale).clamp(9.5, 15.0),
            fs_xs: (11.0 * scale).clamp(9.0, 13.5),
            fs_sub: (10.0 * scale).clamp(8.5, 12.5),
            fs_badge: (10.5 * scale).clamp(8.5, 13.0),
            radius: (5.0 * scale).clamp(3.0, 7.0),
            radius_lg: (7.0 * scale).clamp(4.0, 10.0),
            icon_champ,
            icon_spell,
            icon_aug,
            icon_item,
            bar_h: (5.0 * scale).clamp(3.5, 7.0),
            bar_label_w: (22.0 * sx).clamp(17.0, 30.0),
            bar_val_w: (66.0 * sx).clamp(50.0, 86.0),
            col_player_min,
            col_score,
            col_kda,
            col_aug,
            col_items,
            col_bars,
            col_delta,
            total_table_min_w,
        }
    }

    fn scaled_density(self, base: DensityMetrics) -> DensityMetrics {
        let s = self.scale;
        DensityMetrics {
            is_compact: base.is_compact || s < 0.88,
            fs_base: self.fs_base,
            fs_sm: self.fs_sm,
            fs_xs: self.fs_xs,
            fs_title: self.fs_title,
            fs_hero: (base.fs_hero * s).clamp(16.0, 34.0),
            pad_card: self.body_px,
            pad_page: self.body_px,
            gap: self.section_gap,
            gap_sm: (6.0 * s).clamp(3.0, 9.0),
            row_py: self.row_py,
            titlebar_h: base.titlebar_h,
            statusbar_h: base.statusbar_h,
            btn_py: (4.5 * s).clamp(2.5, 7.0),
            btn_px: (9.5 * s).clamp(6.0, 14.0),
            input_h: (28.0 * s).clamp(22.0, 34.0),
            radius: self.radius,
            radius_lg: self.radius_lg,
            icon_champ: self.icon_champ,
            icon_aug: self.icon_aug,
            icon_item: self.icon_item,
        }
    }
}

/// 渲染主舞台右侧弹出抽屉内的详尽对局详情面板。
#[allow(clippy::too_many_arguments)]
pub fn render_match_detail_stage(
    detail: Option<&MatchDetailResponse>,
    loading: bool,
    detail_error: Option<&str>,
    detail_feedback: Option<(bool, &str)>,
    drawer_w: f32,
    drawer_h: f32,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    roster_players: &[PlayerProfile],
    is_admin: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    on_close: ActionCb,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
    on_override: OverrideCb,
) -> Div {
    let Some(detail) = detail else {
        let close_btn = action_btn(
            "mds-close",
            "关闭",
            palette.bg_elevated,
            palette.text_secondary,
            palette.bg_hover,
            palette.border,
            density,
            move |w, cx| on_close(w, cx),
        );
        let status_text = if loading {
            "正在加载对局详情..."
        } else {
            "未获取到对局详情"
        };
        return div()
            .size_full()
            .bg(palette.bg_card)
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(density.pad_card))
                    .py(px(if density.is_compact { 10.0 } else { 14.0 }))
                    .border_b_1()
                    .border_color(palette.border)
                    .bg(palette.bg_elevated)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(density.fs_title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("对局详情"),
                    )
                    .child(close_btn),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(density.pad_card))
                    .flex()
                    .flex_col()
                    .gap(px(density.gap))
                    .when_some(detail_error, |el, err| {
                        el.child(error_banner(err, palette, density))
                    })
                    .when_some(detail_feedback, |el, (ok, msg)| {
                        el.child(feedback_banner(ok, msg, palette, density))
                    })
                    .when(detail_error.is_none(), |el| {
                        el.child(
                            div()
                                .py_8()
                                .flex()
                                .justify_center()
                                .text_size(px(density.fs_sm))
                                .text_color(palette.text_muted)
                                .child(status_text),
                        )
                    }),
            );
    };

    let m = &detail.match_data;
    let scores = score_match_participants(m);
    let delta_map: HashMap<&str, &ParticipantRatingDelta> = detail
        .deltas
        .iter()
        .map(|d| (d.puuid.as_str(), d))
        .collect();
    let mut roster_by_puuid: HashMap<&str, &PlayerProfile> = HashMap::new();
    for player in roster_players {
        for acc in &player.accounts {
            if !acc.puuid.is_empty() {
                roster_by_puuid.insert(acc.puuid.as_str(), player);
            }
        }
    }

    let mut groups_map: BTreeMap<i32, Vec<&IngestParticipant>> = BTreeMap::new();
    for p in &m.participants {
        groups_map.entry(p.team_id).or_default().push(p);
    }
    // 胜方固定在上、败方固定在下；同胜负按 team_id 升序
    let mut groups: Vec<(i32, Vec<&IngestParticipant>)> = groups_map.into_iter().collect();
    groups.sort_by(|(tid_a, mem_a), (tid_b, mem_b)| {
        let won_a = mem_a.first().is_some_and(|p| p.win);
        let won_b = mem_b.first().is_some_and(|p| p.win);
        won_b.cmp(&won_a).then_with(|| tid_a.cmp(tid_b))
    });

    let has_augments = m
        .participants
        .iter()
        .any(|p| p.augments.iter().any(|&id| id > 0));
    let is_augment_mode = m.game_mode.eq_ignore_ascii_case("KIWI")
        || m.game_mode.eq_ignore_ascii_case("CHERRY")
        || matches!(m.queue_id, 1700 | 3270);
    let max_aug_slots = m
        .participants
        .iter()
        .map(|p| p.augments.iter().filter(|&&id| id > 0).count())
        .max()
        .unwrap_or(0);
    let show_augments_col = has_augments || is_augment_mode;
    let show_backfill_tip = is_augment_mode && !has_augments;
    let banner_count = usize::from(detail_error.is_some())
        + usize::from(detail_feedback.is_some())
        + usize::from(show_backfill_tip);

    let fit = FitMetrics::compute(
        drawer_w,
        drawer_h,
        show_augments_col,
        max_aug_slots,
        groups.len(),
        m.participants.len(),
        banner_count,
        density,
    );
    let scaled_density = fit.scaled_density(density);

    let close_btn = action_btn(
        "mds-close",
        "关闭",
        palette.bg_elevated,
        palette.text_secondary,
        palette.bg_hover,
        palette.border,
        scaled_density,
        move |w, cx| on_close(w, cx),
    );

    let badge_fs = fit.fs_badge;
    let validity_badge = match (detail.is_valid_custom, detail.manual_override) {
        (true, Some(true)) => {
            badge_pill_sized("手动计入", palette.green_soft, palette.green, badge_fs)
        }
        (true, _) => badge_pill_sized("有效内战", palette.green_soft, palette.green, badge_fs),
        (false, Some(false)) => {
            badge_pill_sized("手动排除", palette.red_soft, palette.red, badge_fs)
        }
        (false, _) => badge_pill_sized("未计入", palette.amber_soft, palette.amber, badge_fs),
    };

    let admin_controls = if is_admin && !loading {
        let plat_t = m.platform_id.clone();
        let plat_f = m.platform_id.clone();
        let plat_r = m.platform_id.clone();
        let gid = m.game_id;
        let cb_t = on_override.clone();
        let cb_f = on_override.clone();
        let cb_r = on_override;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px((5.0 * fit.scale).clamp(3.0, 6.0)))
                .child(action_btn(
                    "mds-ov-include",
                    "强制计入",
                    palette.green_soft,
                    palette.green,
                    palette.bg_hover,
                    palette.green,
                    scaled_density,
                    move |w, cx| cb_t(plat_t.clone(), gid, Some(true), w, cx),
                ))
                .child(action_btn(
                    "mds-ov-exclude",
                    "强制排除",
                    palette.red_soft,
                    palette.red,
                    palette.bg_hover,
                    palette.red,
                    scaled_density,
                    move |w, cx| cb_f(plat_f.clone(), gid, Some(false), w, cx),
                ))
                .when(detail.manual_override.is_some(), |el| {
                    el.child(action_btn(
                        "mds-ov-auto",
                        "恢复自动",
                        palette.bg_elevated,
                        palette.text_secondary,
                        palette.bg_hover,
                        palette.border,
                        scaled_density,
                        move |w, cx| cb_r(plat_r.clone(), gid, None, w, cx),
                    ))
                }),
        )
    } else {
        None
    };

    let header = div()
        .px(px(fit.header_px))
        .py(px(fit.header_py))
        .border_b_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px((2.5 * fit.scale).clamp(1.5, 4.0)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px((6.0 * fit.scale).clamp(4.0, 8.0)))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(fit.fs_title))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child(format!("对局 #{} · {}", m.game_id, m.platform_id)),
                        )
                        .child(badge_pill_sized(
                            mode_label(&m.game_mode, m.queue_id, m.map_id),
                            palette.accent_soft,
                            palette.accent,
                            badge_fs,
                        ))
                        .child(validity_badge)
                        .when(loading, |el| {
                            el.child(badge_pill_sized(
                                "更新中",
                                palette.accent_soft,
                                palette.accent,
                                badge_fs,
                            ))
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(fit.fs_xs))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "{} · 时长 {} · 命中名单 {} 人",
                            format_timestamp(m.game_creation_ms),
                            format_duration(m.game_duration),
                            detail.matched_roster_count
                        )),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px((5.0 * fit.scale).clamp(3.0, 7.0)))
                .when_some(admin_controls, |el, c| el.child(c))
                .child(close_btn),
        );

    let match_key = format!("{}:{}", m.platform_id, m.game_id);
    let mut body = div()
        .w_full()
        .px(px(fit.body_px))
        .py(px(fit.body_py))
        .flex()
        .flex_col()
        .gap(px(fit.section_gap));
    if let Some(err) = detail_error {
        body = body.child(error_banner(err, palette, scaled_density));
    }
    if let Some((ok, msg)) = detail_feedback {
        body = body.child(feedback_banner(ok, msg, palette, scaled_density));
    }
    if show_backfill_tip {
        body = body.child(info_banner(
            "该场为早期入库的海克斯对局，尚未采集强化数据；运行 LOL 客户端并点击「同步」后会自动回填已选海克斯。",
            palette,
            scaled_density,
        ));
    }
    for (team_id, members) in groups {
        body = body.child(render_team_block(
            &match_key,
            &m.game_mode,
            team_id,
            &members,
            &m.platform_id,
            show_augments_col,
            fit,
            &scores,
            &delta_map,
            &roster_by_puuid,
            icon_cache,
            catalog,
            can_add_member,
            enrolling_puuids,
            palette,
            on_open_player.clone(),
            on_add_participant.clone(),
        ));
    }

    let body_wrap = if fit.needs_v_scroll {
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(body)
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .child(body)
            .into_any_element()
    };

    div()
        .size_full()
        .bg(palette.bg_card)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(body_wrap)
}

#[allow(clippy::too_many_arguments)]
fn render_team_block(
    match_key: &str,
    game_mode: &str,
    team_id: i32,
    team: &[&IngestParticipant],
    match_platform_id: &str,
    has_augments: bool,
    fit: FitMetrics,
    scores: &HashMap<i32, MatchParticipantScore>,
    delta_map: &HashMap<&str, &ParticipantRatingDelta>,
    roster_by_puuid: &HashMap<&str, &PlayerProfile>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let won = team.first().is_some_and(|p| p.win);
    let (title, accent, tint_bg) = match team_id {
        100 => ("蓝方 BLUE".to_string(), palette.blue, palette.blue_team_bg),
        200 => ("红方 RED".to_string(), palette.red, palette.red_team_bg),
        other => (
            format!("阵营 #{other}"),
            palette.accent,
            palette.bg_elevated,
        ),
    };
    let total_k: i64 = team.iter().map(|p| i64::from(p.kills)).sum();
    let total_d: i64 = team.iter().map(|p| i64::from(p.deaths)).sum();
    let total_a: i64 = team.iter().map(|p| i64::from(p.assists)).sum();
    let total_dmg: i64 = team
        .iter()
        .map(|p| i64::from(p.total_damage_to_champions))
        .sum();
    let total_gold: i64 = team.iter().map(|p| i64::from(p.gold_earned)).sum();

    let team_header = div()
        .relative()
        .pl(px(fit.row_pl))
        .pr(px(fit.row_pr))
        .py(px(fit.team_header_py))
        .bg(tint_bg)
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(3.0))
                .bg(accent),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px((6.0 * fit.scale).clamp(4.0, 8.0)))
                .child(badge_pill_sized(
                    if won { "胜利" } else { "失败" },
                    if won {
                        palette.green_soft
                    } else {
                        palette.red_soft
                    },
                    if won { palette.green } else { palette.red },
                    fit.fs_badge,
                ))
                .child(
                    div()
                        .text_size(px(fit.fs_sm))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(title),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px((10.0 * fit.scale).clamp(6.0, 14.0)))
                .text_size(px(fit.fs_xs))
                .text_color(palette.text_secondary)
                .child(format!("总击杀 {total_k}/{total_d}/{total_a}"))
                .child(format!("总输出 {}", format_k(total_dmg)))
                .child(format!("总经济 {}", format_k(total_gold))),
        );

    let col_header = div()
        .pl(px(fit.row_pl))
        .pr(px(fit.row_pr))
        .py(px(fit.col_header_py))
        .bg(palette.bg_elevated)
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .gap(px(fit.col_gap))
        .text_size(px(fit.fs_sub))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_muted)
        .child(
            div()
                .flex_1()
                .min_w(px(fit.col_player_min))
                .child("玩家 / 英雄"),
        )
        .child(
            div()
                .w(px(fit.col_score))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child("评分"),
        )
        .child(
            div()
                .w(px(fit.col_kda))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child("KDA / 参团"),
        )
        .when(has_augments, |el| {
            el.child(div().w(px(fit.col_aug)).flex_shrink_0().child("海克斯强化"))
        })
        .child(
            div()
                .w(px(fit.col_items))
                .flex_shrink_0()
                .child("出装 (6+1)"),
        )
        .child(
            div()
                .w(px(fit.col_bars))
                .flex_shrink_0()
                .child("输出 / 承伤 / 治疗"),
        )
        .child(
            div()
                .w(px(fit.col_delta))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .child("OpenSkill"),
        );

    let table_inner = div()
        .w_full()
        .when(fit.needs_h_scroll, |el| el.min_w(px(fit.total_table_min_w)))
        .flex()
        .flex_col()
        .child(col_header)
        .children(team.iter().map(|p| {
            let delta = delta_map.get(p.puuid.as_str()).copied();
            let p_score = scores.get(&p.participant_id);
            render_participant_row(
                match_key,
                game_mode,
                p,
                match_platform_id,
                accent,
                has_augments,
                fit,
                p_score,
                delta,
                roster_by_puuid,
                icon_cache,
                catalog,
                can_add_member,
                enrolling_puuids,
                palette,
                on_open_player.clone(),
                on_add_participant.clone(),
            )
        }));

    let table_wrap = if fit.needs_h_scroll {
        div()
            .w_full()
            .overflow_x_scrollbar()
            .child(table_inner)
            .into_any_element()
    } else {
        table_inner.into_any_element()
    };

    div()
        .w_full()
        .rounded(px(fit.radius_lg))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_card)
        .overflow_hidden()
        .child(team_header)
        .child(table_wrap)
}

#[allow(clippy::too_many_arguments)]
fn render_participant_row(
    match_key: &str,
    game_mode: &str,
    p: &IngestParticipant,
    match_platform_id: &str,
    team_accent: Hsla,
    has_augments: bool,
    fit: FitMetrics,
    p_score: Option<&MatchParticipantScore>,
    delta: Option<&ParticipantRatingDelta>,
    roster_by_puuid: &HashMap<&str, &PlayerProfile>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let champ_name = catalog.champion_name(p.champion_id);
    let (is_roster, roster_id, live_name) = if !roster_by_puuid.is_empty() {
        let live = (!p.puuid.is_empty())
            .then(|| roster_by_puuid.get(p.puuid.as_str()).copied())
            .flatten();
        (
            live.is_some(),
            live.map(|rp| rp.id.clone()),
            live.map(|rp| rp.display_name.clone()),
        )
    } else {
        (
            delta.is_some_and(|d| d.is_roster_member),
            delta.and_then(|d| d.player_id.clone()),
            delta.and_then(|d| d.display_name.clone()),
        )
    };
    let player_label = live_name
        .filter(|s| !s.is_empty())
        .or_else(|| {
            delta
                .and_then(|d| d.display_name.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if !p.game_name.is_empty() && !p.tag_line.is_empty() {
                format!("{}#{}", p.game_name, p.tag_line)
            } else if !p.game_name.is_empty() {
                p.game_name.clone()
            } else {
                champ_name.clone()
            }
        });

    let kda_ratio =
        (i64::from(p.kills) + i64::from(p.assists)) as f64 / i64::from(p.deaths).max(1) as f64;
    let cs = i64::from(p.total_minions_killed) + i64::from(p.neutral_minions_killed);
    let score_val = p_score.map(|s| s.score).unwrap_or(0.0);
    let kp_pct = p_score
        .map(|s| s.kill_participation.clamp(0.0, 1.0) * 100.0)
        .unwrap_or(0.0);
    let dmg_share = p_score.map(|s| s.damage_share).unwrap_or(0.0);
    let taken_share = p_score.map(|s| s.damage_taken_share).unwrap_or(0.0);
    let heal_share = p_score.map(|s| s.heal_share).unwrap_or(0.0);
    let is_mvp = p_score.is_some_and(|s| s.is_mvp);
    let is_svp = p_score.is_some_and(|s| s.is_svp);

    let (delta_text, delta_color) = match delta.and_then(|d| d.delta) {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (format!("{d}"), palette.red),
        Some(_) => ("0".to_string(), palette.text_muted),
        None if is_roster => ("未计".to_string(), palette.text_muted),
        None => ("路人".to_string(), palette.text_muted),
    };
    let score_traj = match (
        delta.and_then(|d| d.score_before),
        delta.and_then(|d| d.score_after),
    ) {
        (Some(before), Some(after)) => Some(format!("{before}→{after}")),
        (None, Some(after)) => Some(format!("{after} 分")),
        _ => None,
    };

    let sub_fs = fit.fs_sub;
    let player_el_id = SharedString::from(format!("mds-player-{match_key}-{}", p.participant_id));
    let add_el_id = SharedString::from(format!("mds-add-{match_key}-{}", p.participant_id));
    let can_show_add = !is_roster && !p.puuid.is_empty() && can_add_member;
    let is_enrolling = enrolling_puuids.contains(p.puuid.as_str());
    let target_plat = if !p.platform_id.trim().is_empty() {
        p.platform_id.trim().to_string()
    } else {
        match_platform_id.trim().to_string()
    };
    let add_btn = if can_show_add {
        if is_enrolling {
            Some(
                badge_pill_sized("加入中", palette.accent_soft, palette.accent, sub_fs)
                    .into_any_element(),
            )
        } else {
            let target = ParticipantAddTarget {
                puuid: p.puuid.clone(),
                platform_id: target_plat,
                game_name: p.game_name.clone(),
                tag_line: p.tag_line.clone(),
                display_name: player_label.clone(),
            };
            Some(
                div()
                    .id(add_el_id)
                    .px(px((5.0 * fit.scale).clamp(3.0, 6.0)))
                    .py(px((1.0 * fit.scale).clamp(0.5, 2.0)))
                    .rounded(px(3.5))
                    .bg(palette.accent_soft)
                    .border_1()
                    .border_color(palette.accent)
                    .text_size(px(sub_fs))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .hover(|s| s.bg(palette.bg_hover))
                    .on_click(move |_, w, cx| on_add_participant(target.clone(), w, cx))
                    .child("+入名单")
                    .into_any_element(),
            )
        }
    } else {
        None
    };

    // 列 1：英雄头像（带等级角标）+ 竖排双召 + 玩家名与次信息
    let champ_sz = fit.icon_champ;
    let spell_sz = fit.icon_spell;
    let lvl_fs = (8.5 * fit.scale).clamp(7.5, 10.5);
    let champ_avatar = div()
        .relative()
        .w(px(champ_sz))
        .h(px(champ_sz))
        .flex_shrink_0()
        .child(asset_icon_slot(
            icon_cache.get(&format!("champ:{}", p.champion_id)),
            champ_sz,
            fit.radius,
            p.champion_id.to_string(),
            palette,
        ))
        .when(p.champ_level > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(-2.0))
                    .bottom(px(-2.0))
                    .px(px((3.0 * fit.scale).clamp(2.0, 4.0)))
                    .py(px(0.5))
                    .rounded(px(3.0))
                    .bg(crate::theme::hexa(0x090D16, 0.90))
                    .border_1()
                    .border_color(palette.border_strong)
                    .text_size(px(lvl_fs))
                    .font_weight(FontWeight::BOLD)
                    .text_color(crate::theme::hex(0xF8FAFC))
                    .child(p.champ_level.to_string()),
            )
        });

    let spells_col = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(spell_icon_with_tooltip(
            format!("mds-sp1-{match_key}-{}", p.participant_id),
            p.spell1_id,
            spell_sz,
            icon_cache,
            catalog,
            palette,
        ))
        .child(spell_icon_with_tooltip(
            format!("mds-sp2-{match_key}-{}", p.participant_id),
            p.spell2_id,
            spell_sz,
            icon_cache,
            catalog,
            palette,
        ));

    let col_player = div()
        .flex_1()
        .min_w(px(fit.col_player_min))
        .flex()
        .items_center()
        .gap(px((6.0 * fit.scale).clamp(4.0, 8.0)))
        .child(champ_avatar)
        .child(spells_col)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px((1.5 * fit.scale).clamp(1.0, 2.5)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px((4.0 * fit.scale).clamp(2.5, 5.0)))
                        .min_w_0()
                        .child(
                            div()
                                .id(player_el_id)
                                .min_w_0()
                                .truncate()
                                .text_size(px(fit.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_roster {
                                    palette.text_primary
                                } else {
                                    palette.text_secondary
                                })
                                .when_some(roster_id, |el, pid| {
                                    el.cursor_pointer()
                                        .hover(|s| s.text_color(palette.accent))
                                        .on_click(move |_, w, cx| {
                                            on_open_player(pid.clone(), w, cx);
                                        })
                                })
                                .child(player_label),
                        )
                        .when(is_mvp, |el| {
                            el.child(badge_pill_sized(
                                "MVP",
                                palette.amber_soft,
                                palette.amber,
                                sub_fs,
                            ))
                        })
                        .when(is_svp, |el| {
                            el.child(badge_pill_sized(
                                "SVP",
                                palette.blue_soft,
                                palette.blue,
                                sub_fs,
                            ))
                        })
                        .when_some(add_btn, |el, btn| el.child(btn)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(sub_fs))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "{champ_name} · {} · {cs}刀",
                            format_k(i64::from(p.gold_earned))
                        )),
                ),
        );

    // 列 2：单局评分
    let score_color = if is_mvp {
        palette.amber
    } else if is_svp {
        palette.blue
    } else if score_val >= 8.0 {
        palette.accent
    } else {
        palette.text_primary
    };
    let col_score = div()
        .w(px(fit.col_score))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.0))
        .child(
            div()
                .text_size(px(fit.fs_base))
                .font_weight(FontWeight::BOLD)
                .text_color(score_color)
                .child(format!("{score_val:.1}")),
        )
        .child(
            div()
                .text_size(px((sub_fs - 0.5).max(8.0)))
                .text_color(palette.text_muted)
                .child(if is_mvp {
                    "MVP"
                } else if is_svp {
                    "SVP"
                } else {
                    "评分"
                }),
        );

    // 列 3：KDA 与参团率
    let col_kda = div()
        .w(px(fit.col_kda))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.5))
        .child(
            div()
                .text_size(px(fit.fs_sm))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(format!("{}/{}/{}", p.kills, p.deaths, p.assists)),
        )
        .child(
            div()
                .text_size(px(sub_fs))
                .text_color(palette.text_muted)
                .child(format!("{kda_ratio:.2} · {kp_pct:.0}%")),
        );

    // 列 4：海克斯强化（纯图标单行排布，槽数与列宽由 FitMetrics 统一推导确保不溢出裁剪）
    let aug_mode = normalize_augment_mode(game_mode);
    let non_zero_augs: Vec<i32> = p.augments.into_iter().filter(|&id| id > 0).collect();
    let aug_slots = fit.aug_slots;
    let col_aug = if has_augments && aug_slots > 0 {
        Some(
            div()
                .w(px(fit.col_aug))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(fit.aug_gap))
                .children((0..aug_slots).map(|slot_i| {
                    let aid = non_zero_augs.get(slot_i).copied().unwrap_or(0);
                    augment_icon_slot(
                        format!("mds-aug-{match_key}-{}-{slot_i}", p.participant_id),
                        aid,
                        game_mode,
                        aug_mode,
                        fit.icon_aug,
                        icon_cache,
                        catalog,
                        palette,
                    )
                })),
        )
    } else {
        None
    };

    // 列 5：6+1 出装（前 6 格圆角方框 + 第 7 格饰品圆形 + Tooltip）
    let col_items = div()
        .w(px(fit.col_items))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(fit.item_gap))
        .children((0..7).map(|slot_i| {
            let iid = p.items[slot_i];
            let is_trinket = slot_i == 6;
            item_icon_slot(
                format!("mds-item-{match_key}-{}-{slot_i}", p.participant_id),
                iid,
                is_trinket,
                fit.icon_item,
                icon_cache,
                catalog,
                palette,
            )
        }));

    // 列 6：输出 / 承伤 / 治疗进度条
    let col_bars = div()
        .w(px(fit.col_bars))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px((2.5 * fit.scale).clamp(1.5, 3.5)))
        .child(stat_bar(
            "输出",
            i64::from(p.total_damage_to_champions),
            dmg_share,
            team_accent,
            palette,
            fit,
        ))
        .child(stat_bar(
            "承伤",
            i64::from(p.total_damage_taken),
            taken_share,
            palette.amber,
            palette,
            fit,
        ))
        .child(stat_bar(
            "治疗",
            i64::from(p.total_heal),
            heal_share,
            palette.green,
            palette,
            fit,
        ));

    // 列 7：OpenSkill 分差及变动轨迹
    let col_delta = div()
        .w(px(fit.col_delta))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(1.5))
        .child(
            div()
                .text_size(px(fit.fs_sm))
                .font_weight(FontWeight::BOLD)
                .text_color(delta_color)
                .child(delta_text),
        )
        .when_some(score_traj, |el, traj| {
            el.child(
                div()
                    .text_size(px(sub_fs))
                    .text_color(palette.text_muted)
                    .child(traj),
            )
        });

    div()
        .relative()
        .pl(px(fit.row_pl))
        .pr(px(fit.row_pr))
        .py(px(fit.row_py))
        .border_t_1()
        .border_color(palette.border)
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .items_center()
        .gap(px(fit.col_gap))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(3.0))
                .bg(team_accent),
        )
        .child(col_player)
        .child(col_score)
        .child(col_kda)
        .when_some(col_aug, |el, c| el.child(c))
        .child(col_items)
        .child(col_bars)
        .child(col_delta)
}

fn spell_icon_with_tooltip(
    el_id: String,
    spell_id: i32,
    size_px: f32,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
) -> Div {
    if spell_id <= 0 {
        return div()
            .w(px(size_px))
            .h(px(size_px))
            .rounded(px(3.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated);
    }
    let name = catalog.spell_name(spell_id);
    let rendered = icon_cache.get(&format!("spell:{spell_id}"));
    let inner = div()
        .id(SharedString::from(el_id))
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(3.0))
        .overflow_hidden()
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));
    let inner = if let Some(image) = rendered {
        inner.child(img(image.clone()).w(px(size_px)).h(px(size_px)))
    } else {
        inner
            .text_size(px(8.0))
            .text_color(palette.text_muted)
            .child(spell_id.to_string())
    };
    div().flex_shrink_0().child(inner)
}

#[allow(clippy::too_many_arguments)]
fn augment_icon_slot(
    el_id: String,
    aid: i32,
    game_mode: &str,
    aug_mode: &str,
    size_px: f32,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
) -> Div {
    if aid <= 0 {
        return div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(4.5))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated);
    }
    let rarity = catalog.augment_rarity_for_mode(game_mode, aid);
    let (border_c, bg_c, rarity_tag) = match rarity {
        AugmentRarity::Prismatic => (palette.prismatic, palette.aug_bg_prismatic, "棱彩"),
        AugmentRarity::Gold => (palette.amber, palette.aug_bg_gold, "黄金"),
        AugmentRarity::Silver => (palette.silver, palette.aug_bg_silver, "白银"),
        AugmentRarity::Unknown => (palette.accent, palette.aug_bg_default, "海克斯"),
    };
    let name = catalog.augment_name_for_mode(game_mode, aid);
    let desc = catalog.augment_desc_for_mode(game_mode, aid).unwrap_or("");
    let tip_text = if desc.is_empty() {
        format!("{name} [{rarity_tag}]")
    } else {
        format!("{name} [{rarity_tag}]\n{desc}")
    };
    let mode_key = if aug_mode.is_empty() {
        format!("aug:{aid}")
    } else {
        format!("aug:{aug_mode}:{aid}")
    };
    let rendered = icon_cache
        .get(&mode_key)
        .or_else(|| icon_cache.get(&format!("aug:{aid}")));

    let slot = div()
        .id(SharedString::from(el_id))
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(4.5))
        .overflow_hidden()
        .border_2()
        .border_color(border_c)
        .bg(bg_c)
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx));

    let slot = if let Some(image) = rendered {
        slot.child(img(image.clone()).w(px(size_px)).h(px(size_px)))
    } else {
        slot.text_size(px((size_px * 0.42).max(8.0)))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.aug_fallback_fg)
            .child(rarity_tag.chars().next().unwrap_or('H').to_string())
    };
    div().flex_shrink_0().child(slot)
}

fn item_icon_slot(
    el_id: String,
    iid: i32,
    is_trinket: bool,
    size_px: f32,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
) -> Div {
    let radius = if is_trinket { size_px / 2.0 } else { 3.5 };
    if iid <= 0 {
        return div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(radius))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated);
    }
    let name = catalog.item_name(iid);
    let rendered = icon_cache.get(&format!("item:{iid}"));
    let slot = div()
        .id(SharedString::from(el_id))
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(radius))
        .overflow_hidden()
        .border_1()
        .border_color(if is_trinket {
            palette.border_strong
        } else {
            palette.border
        })
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));
    let slot = if let Some(image) = rendered {
        slot.child(img(image.clone()).w(px(size_px)).h(px(size_px)))
    } else {
        slot.text_size(px(8.0))
            .text_color(palette.text_muted)
            .child(iid.to_string())
    };
    div().flex_shrink_0().child(slot)
}

fn stat_bar(
    label: &'static str,
    value: i64,
    share: f64,
    color: Hsla,
    palette: Palette,
    fit: FitMetrics,
) -> Div {
    let safe_share = if share.is_finite() {
        share.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ratio = if value <= 0 || safe_share <= 0.0 {
        0.0_f32
    } else {
        (safe_share as f32).clamp(0.03, 1.0)
    };
    let share_pct = safe_share * 100.0;
    div()
        .flex()
        .items_center()
        .gap(px((4.0 * fit.scale).clamp(2.5, 5.0)))
        .text_size(px(fit.fs_sub))
        .child(
            div()
                .w(px(fit.bar_label_w))
                .flex_shrink_0()
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(18.0))
                .h(px(fit.bar_h))
                .rounded(px(3.0))
                .bg(palette.bg_elevated)
                .overflow_hidden()
                .child(div().h_full().w(relative(ratio)).bg(color)),
        )
        .child(
            div()
                .w(px(fit.bar_val_w))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .text_color(palette.text_secondary)
                .child(format!("{} ({share_pct:.0}%)", format_k(value))),
        )
}

fn feedback_banner(ok: bool, msg: &str, palette: Palette, density: DensityMetrics) -> Div {
    let (bg, border, fg) = if ok {
        (palette.green_soft, palette.green, palette.green)
    } else {
        (palette.red_soft, palette.red, palette.red)
    };
    div()
        .px(px(density.pad_card))
        .py(px((5.0 * (density.fs_sm / 12.5)).clamp(3.0, 6.0)))
        .rounded(px(density.radius))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(density.fs_xs))
        .text_color(fg)
        .child(msg.to_string())
}

fn error_banner(err: &str, palette: Palette, density: DensityMetrics) -> Div {
    div()
        .px(px(density.pad_card))
        .py(px((5.0 * (density.fs_sm / 12.5)).clamp(3.0, 6.0)))
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.red)
        .bg(palette.red_soft)
        .text_size(px(density.fs_xs))
        .text_color(palette.red)
        .child(err.to_string())
}

fn info_banner(msg: &str, palette: Palette, density: DensityMetrics) -> Div {
    div()
        .px(px(density.pad_card))
        .py(px((5.0 * (density.fs_sm / 12.5)).clamp(3.0, 6.0)))
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.amber)
        .bg(palette.amber_soft)
        .text_size(px(density.fs_xs))
        .text_color(palette.amber)
        .child(msg.to_string())
}

fn mode_label(game_mode: &str, queue_id: i32, map_id: i32) -> &'static str {
    match (game_mode, queue_id, map_id) {
        ("ARAM", _, _) | (_, 450, _) => "极地大乱斗",
        ("CHERRY", _, _) | (_, 1700, _) => "斗魂竞技场",
        ("URF", _, _) => "无限火力",
        ("ONEFORALL", _, _) => "克隆大作战",
        (_, 0, 12) => "自定义大乱斗",
        (_, 0, 11) => "自定义峡谷",
        ("CLASSIC", _, _) => "召唤师峡谷",
        ("KIWI", _, _) => "海克斯大乱斗",
        _ => "自定义内战",
    }
}

fn format_k(val: i64) -> String {
    if val >= 1000 {
        format!("{:.1}k", val as f64 / 1000.0)
    } else {
        val.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::UiDensity;

    #[test]
    fn fit_metrics_avoid_scroll_for_standard_10_player_match() {
        let comfy = DensityMetrics::for_density(UiDensity::Comfortable);
        let fit_std = FitMetrics::compute(980.0, 720.0, true, 4, 2, 10, 0, comfy);
        assert!(!fit_std.needs_v_scroll);
        assert!(!fit_std.needs_h_scroll);
        assert!(fit_std.scale >= 0.95 && fit_std.scale <= 1.24);

        // 6 槽海克斯下图标与间距总宽不得超过列宽预算
        let fit_six = FitMetrics::compute(940.0, 560.0, true, 6, 2, 10, 0, comfy);
        assert!(!fit_six.needs_v_scroll);
        assert!(!fit_six.needs_h_scroll);
        assert_eq!(fit_six.aug_slots, 6);
        assert!(fit_six.col_aug >= 6.0 * fit_six.icon_aug + 5.0 * fit_six.aug_gap);
        assert!(fit_six.col_items >= 7.0 * fit_six.icon_item + 6.0 * fit_six.item_gap);

        let fit_large = FitMetrics::compute(1360.0, 980.0, true, 5, 2, 10, 0, comfy);
        assert!(!fit_large.needs_v_scroll);
        assert!(!fit_large.needs_h_scroll);
        assert!(fit_large.scale > 1.15);
    }
}
