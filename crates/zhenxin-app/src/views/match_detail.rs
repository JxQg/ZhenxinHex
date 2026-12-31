//! 主舞台右侧抽屉式详尽对局详情组件（WeGame 海克斯乱斗 7 列战报风格，一屏等比自适应）。
//!
//! 遵循胜方在上、败方在下的阵营顺序，严格对齐 7 列展示，并根据抽屉实际可用宽高
//! 自动计算统一等比缩放系数，让常规 10 人对局在不出现横向与纵向滚动条的前提下完整呈现：
//! 1. 英雄头像（含英雄等级角标）+ 竖排双召 + 玩家名/MVP/SVP/访客入名单
//! 2. 服务端单局贡献与原始分项
//! 3. KDA 与参团率
//! 4. 海克斯强化（纯图标单行排布，按白银/黄金/棱彩边框区分 + 悬停 Tooltip；非海克斯模式自动隐藏）
//! 5. 6+1 出装（前 6 格圆角方块 + 第 7 格圆形饰品，悬停 Tooltip 显示装备中文名）
//! 6. 输出 / 承伤 / 治疗占比进度条
//! 7. 能力分差、变动轨迹与结算说明

use crate::state::{ParticipantAddTarget, RatingWork, RosterState};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, format_duration, format_timestamp, rating_work_badge};
use crate::views::honors;
use crate::views::roster::delta_display;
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
    is_v3, match_honors, Contribution, ContributionQuality, FieldQuality, IngestParticipant,
    MatchDecision, MatchDetailResponse, MatchHonor, ParticipantRatingDelta, PlayerProfile,
    RatingStatus, SettlementV3, SkillEvent,
};
use zhenxin_lcu::{normalize_augment_mode, AugmentRarity, GameAssetCatalog};

pub type ParticipantAddCb = Rc<dyn Fn(ParticipantAddTarget, &mut Window, &mut App)>;

pub(crate) fn status_badge(status: RatingStatus, palette: Palette, fs: f32) -> Div {
    let (label, bg, fg) = match status {
        RatingStatus::Rated => ("已计分", palette.green_soft, palette.green),
        RatingStatus::Review => ("待审核", palette.amber_soft, palette.amber),
        RatingStatus::Archived => ("未计分", palette.bg_elevated, palette.text_secondary),
    };
    badge_pill_sized(label, bg, fg, fs)
}

pub(crate) fn rating_explanation(decision: &MatchDecision) -> String {
    // 自动任务的状态由状态徽章展示，不能沿用战报中的静态“正在重算”。
    if !decision
        .reason_codes
        .iter()
        .any(|code| code == "AUTO_RECALCULATING")
    {
        return decision.explanation();
    }
    let mut decision = decision.clone();
    decision
        .reason_codes
        .retain(|code| code != "AUTO_RECALCULATING");
    decision.explanation()
}

fn quality_label(quality: ContributionQuality, v3: bool) -> &'static str {
    match (quality, v3) {
        (ContributionQuality::Full, _) => "悬停贡献或涨跌查看明细",
        (ContributionQuality::WithoutTurrets, true) => "双方停用塔伤项",
        (ContributionQuality::WithoutTurrets, false) => "塔伤数据不全，双方均不计推塔项",
        (ContributionQuality::OutcomeOnly, true) => "关键统计不足，仅分配共同胜负分池",
        (ContributionQuality::OutcomeOnly, false) => "关键统计不全或冲突，仅计原胜负份额",
        (ContributionQuality::Unavailable, _) => "暂无贡献评分",
    }
}

fn prediction_text(decision: &MatchDecision, v3: bool) -> String {
    let Some(p) = decision
        .prediction
        .as_ref()
        .filter(|_| decision.status == RatingStatus::Rated)
    else {
        let reason = decision.explanation();
        return if reason.is_empty() {
            "暂无赛前预测".into()
        } else {
            reason
        };
    };
    let win = format!(
        "赛前胜率 蓝 {:.1}% / 红 {:.1}%",
        p.blue_win_probability * 100.0,
        (1.0 - p.blue_win_probability) * 100.0,
    );
    if v3 {
        return format!("V3 · {win}");
    }
    let personal = if decision.contribution_quality == ContributionQuality::OutcomeOnly {
        format!("个人 {:.1}% 停用", p.personal_weight * 100.0)
    } else {
        format!("个人 {:.1}%", p.personal_weight * 100.0)
    };
    format!("{win} · {personal} / 胜负 {:.1}%", p.outcome_weight * 100.0,)
}

fn decision_banner(
    detail: &MatchDetailResponse,
    d: &MatchDecision,
    v3: bool,
    palette: Palette,
    fit: FitMetrics,
) -> impl gpui::IntoElement {
    let summary = prediction_text(d, v3);
    let quality = match d.status {
        RatingStatus::Rated => quality_label(d.contribution_quality, v3),
        RatingStatus::Review => "尚未计分，等待审核",
        RatingStatus::Archived => "仅供复盘",
    };
    let mut tip = format!("{}\n{quality}", d.explanation());
    if let Some(p) = d
        .prediction
        .as_ref()
        .filter(|_| d.status == RatingStatus::Rated)
    {
        tip.push_str(&format!("\n{summary}"));
        if !v3 {
            tip.push_str(&format!(
                "\n均衡系数 {:.2} · 历史可信度 {:.1}% · 重复分队系数 {:.2}",
                p.balance_factor,
                p.history_confidence * 100.0,
                p.repeat_factor,
            ));
        }
    }
    if !detail.run_id.is_empty() {
        tip.push_str(&format!(
            "\n评分批次 {} · {}",
            detail.run_id, detail.rule_version
        ));
    }
    div()
        .id("mds-decision")
        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
        .px(px(fit.row_pl))
        .py(px(fit.row_py))
        .rounded(px(fit.radius))
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(fit.fs_xs))
        .text_color(palette.text_primary)
        .child(div().min_w_0().truncate().child(summary))
        .child(
            div()
                .flex_shrink_0()
                .text_color(match d.contribution_quality {
                    ContributionQuality::WithoutTurrets | ContributionQuality::OutcomeOnly => {
                        palette.amber
                    }
                    _ => palette.text_secondary,
                })
                .child(quality),
        )
}

pub(crate) const V3_MEDAL_NOTE: &str = "MVP / SVP 按未取整的最终贡献分比较。";

pub(crate) fn contribution_value(score: f64, v3: bool) -> String {
    let decimals = if v3 { 2 } else { 1 };
    format!("{score:.decimals$}")
}

pub(crate) fn contribution_text(score: Option<f64>, v3: bool) -> String {
    score.map_or_else(|| "—".into(), |value| contribution_value(value, v3))
}

fn contribution_tip(c: Option<&Contribution>, decision: &MatchDecision, v3: bool) -> String {
    let quality = decision.contribution_quality;
    if quality == ContributionQuality::OutcomeOnly {
        return quality_label(quality, v3).into();
    }
    let Some(c) = c else {
        return "服务端未提供本场个人贡献分".into();
    };
    let turrets = if quality == ContributionQuality::WithoutTurrets {
        "停用".to_string()
    } else {
        format!("{:+.3}", c.turrets)
    };
    if let Some(fifth) = &c.v3 {
        let control_missing = decision
            .reason_codes
            .iter()
            .any(|c| c == "CONTROL_UNAVAILABLE");
        let control = if control_missing {
            "停用".into()
        } else {
            format!("{:+.3}", fifth.control)
        };
        let mut tip = format!(
            "V3 贡献 {:.3} · 基础分 {:.3} · 综合原值 {:+.3}\n参团 {:+.3} · 阵亡项 {:+.3} · 塔伤 {turrets}\n资源修正输出 {:+.3} · 有效承压 {:+.3}（取较高项）\n控制 {control} · 低活跃 {:+.3}",
            c.score, fifth.base_score, c.raw, c.participation, c.survival, c.output, c.frontline,
            fifth.low_activity,
        );
        if let Some(e) = &fifth.evidence {
            let engage = if control_missing {
                "停用".into()
            } else {
                format!("{:+.3}", fifth.engage)
            };
            tip.push_str(&format!(
                "\n交换减免 {:+.3} · 无交换修正 {:+.3}\n开团信号 {engage} · 支援信号 {:+.3}（取较高项）\n无交换阵亡 {} · 早期交换 {} · 净赚交换 {}\n交战 {}/{} 窗 · 推进 {}/{} 窗（个人/本队）\n事件奖励 +{:.3} · 末段扣分 {:.3}",
                fifth.exchange_relief, fifth.no_trade_penalty, fifth.support,
                e.untraded_deaths, e.early_trades, e.positive_trades, e.fights, e.team_fights,
                e.pushes, e.team_pushes, fifth.event_bonus, fifth.late_penalty,
            ));
            if fifth.late_penalty > 0.0 {
                tip.push_str("\n末段首死后无交换团灭，不作过错认定。");
            }
        } else {
            tip.push_str("\n时间线未核验，交换、开团、支援、事件奖励与末段扣分停用。");
        }
        tip.push_str("\n事件奖励与末段扣分只影响贡献和奖章。\n");
        tip.push_str(V3_MEDAL_NOTE);
        return tip;
    }
    if v3 {
        return format!("V3 贡献 {:.3} · 服务端未提供分项\n{V3_MEDAL_NOTE}", c.score);
    }
    format!(
        "贡献 {:.1} · 综合原值 {:+.3}\n原始分项（未加权）\n参团 {:+.3} · 阵亡控制 {:+.3}\n输出 {:+.3} · 承压 {:+.3}（取较高项）\n推塔 {turrets}",
        c.score, c.raw, c.participation, c.survival, c.output, c.frontline,
    )
}

#[derive(Default)]
pub(crate) struct AbilityDisplay<'a> {
    pub(crate) delta: Option<i32>,
    pub(crate) before: Option<i32>,
    pub(crate) after: Option<i32>,
    pub(crate) event: Option<&'a SkillEvent>,
}

pub(crate) fn visible_ability(
    seat: Option<&ParticipantRatingDelta>,
    status: RatingStatus,
    is_admin: bool,
) -> AbilityDisplay<'_> {
    match seat {
        Some(d) if status == RatingStatus::Rated && (d.is_roster_member || is_admin) => {
            AbilityDisplay {
                delta: d.delta,
                before: d.score_before,
                after: d.score_after,
                event: d.event.as_ref(),
            }
        }
        _ => AbilityDisplay::default(),
    }
}

pub(crate) fn visible_contribution(
    seat: Option<&ParticipantRatingDelta>,
    status: RatingStatus,
    quality: ContributionQuality,
    preseason: bool,
) -> Option<&Contribution> {
    ((status == RatingStatus::Rated || (preseason && status == RatingStatus::Archived))
        && matches!(
            quality,
            ContributionQuality::Full | ContributionQuality::WithoutTurrets
        ))
    .then(|| seat.and_then(|d| d.contribution.as_ref()))
    .flatten()
}

pub(crate) fn medal(contribution: Option<&Contribution>) -> Option<&str> {
    contribution
        .and_then(|c| c.badge.as_deref())
        .filter(|badge| matches!(*badge, "MVP" | "SVP"))
}

pub(crate) fn slot_ratings(detail: &MatchDetailResponse) -> HashMap<i32, &ParticipantRatingDelta> {
    // 槽位缺失或重复时不猜测身份，也不把另一个槽位的结算挂到当前行。
    let mut slots = HashMap::new();
    let mut duplicates = HashSet::new();
    for p in &detail.match_data.participants {
        if slots.insert(p.participant_id, None).is_some() {
            duplicates.insert(p.participant_id);
        }
    }
    for d in &detail.deltas {
        if let Some(entry) = slots.get_mut(&d.participant_id) {
            if entry.replace(d).is_some() {
                duplicates.insert(d.participant_id);
            }
        }
    }
    slots
        .into_iter()
        .filter_map(|(slot, d)| d.filter(|_| !duplicates.contains(&slot)).map(|d| (slot, d)))
        .collect()
}

fn resolved_identity<'a>(
    seat: Option<&'a ParticipantRatingDelta>,
    roster: &'a [PlayerProfile],
) -> (Option<&'a str>, Option<&'a str>) {
    let Some(d) = seat.filter(|d| d.is_roster_member) else {
        return (None, None);
    };
    let id = d.player_id.as_deref().filter(|id| !id.trim().is_empty());
    let name = d
        .display_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            id.and_then(|id| roster.iter().find(|p| p.id == id))
                .map(|p| p.display_name.as_str())
                .filter(|name| !name.trim().is_empty())
        });
    (id, name)
}

pub(crate) fn v3_settlement_text(v3: &SettlementV3, quality: ContributionQuality) -> String {
    let adjustment = if quality == ContributionQuality::OutcomeOnly {
        "个人调幅停用，不评奖".into()
    } else {
        format!(
            "个人调幅 {:+.1}%（相对共同基准，取整前）",
            v3.adjustment * 100.0
        )
    };
    format!(
        "共同基准 {:.2} 分 · 每队分池 {} 分\n{adjustment}\n当前连胜 {} 场 · 本场连胜奖励 +{} 分（独立于能力）",
        v3.common_base, v3.team_pool, v3.streak, v3.streak_bonus,
    )
}

fn delta_tip(
    ability: &AbilityDisplay<'_>,
    quality: ContributionQuality,
    v3: bool,
    win: Option<bool>,
    missing_tip: &str,
) -> String {
    let Some(e) = ability.event else {
        return missing_tip.into();
    };
    if let Some(fifth) = &e.v3 {
        let settlement = v3_settlement_text(fifth, quality);
        return format!(
            "V3 · 胜负决定涨跌方向\n{settlement}\nμ {:.2} → {:.2} · σ {:.2} → {:.2}",
            e.mu_before, e.mu_after, e.sigma_before, e.sigma_after,
        );
    }
    if v3 {
        return missing_tip.into();
    }
    let (headline, personal) = if quality == ContributionQuality::OutcomeOnly {
        (
            quality_label(quality, v3),
            "个人项停用，不增加胜负权重".to_string(),
        )
    } else {
        let label = match (win, ability.delta) {
            (Some(false), Some(x)) if x > 0 => "败方加分",
            (Some(true), Some(x)) if x < 0 => "胜方扣分",
            _ if e.personal_residual > 0.0 => "个人表现高于赛前预期",
            _ if e.personal_residual < 0.0 => "个人表现低于赛前预期",
            _ => "个人表现符合赛前预期",
        };
        (
            label,
            format!(
                "个人 {:+.2} 分 · 残差 {:+.3}",
                e.personal_delta, e.personal_residual
            ),
        )
    };
    format!(
        "{headline}\n{personal}\n胜负 {:+.2} 分 · 残差 {:+.3}\n以上分项未限幅、未取整，以最终涨跌为准。\nμ {:.2} → {:.2} · σ {:.2} → {:.2}",
        e.outcome_delta, e.outcome_residual, e.mu_before, e.mu_after, e.sigma_before, e.sigma_after,
    )
}

pub(crate) fn team_win(team: &[&IngestParticipant]) -> Option<bool> {
    let first = team.first()?;
    team.iter()
        .all(|p| p.capture.win.available() && p.win == first.win)
        .then_some(first.win)
}

pub(crate) fn captured_stat(quality: FieldQuality, value: i32) -> Option<i32> {
    (quality.available() && value >= 0).then_some(value)
}

// 战报的队内占比仅用于进度条，任何人缺失这一项时不展示该队对应占比。
struct TeamTotals {
    kills: Option<i64>,
    deaths: Option<i64>,
    assists: Option<i64>,
    damage: Option<i64>,
    taken: Option<i64>,
    heal: Option<i64>,
    gold: Option<i64>,
}

impl TeamTotals {
    fn new(team: &[&IngestParticipant]) -> Self {
        let sum = |field: fn(&IngestParticipant) -> (FieldQuality, i32)| {
            team.iter()
                .map(|p| {
                    let (quality, value) = field(p);
                    captured_stat(quality, value).map(i64::from)
                })
                .sum::<Option<i64>>()
        };
        Self {
            kills: sum(|p| (p.capture.kills, p.kills)),
            deaths: sum(|p| (p.capture.deaths, p.deaths)),
            assists: sum(|p| (p.capture.assists, p.assists)),
            damage: sum(|p| {
                (
                    p.capture.total_damage_to_champions,
                    p.total_damage_to_champions,
                )
            }),
            taken: sum(|p| (p.capture.total_damage_taken, p.total_damage_taken)),
            heal: sum(|p| (p.capture.total_heal, p.total_heal)),
            gold: sum(|p| (p.capture.gold_earned, p.gold_earned)),
        }
    }
}

pub(crate) fn kda_text(p: &IngestParticipant) -> (String, String) {
    let c = &p.capture;
    let parts = [
        (c.kills, p.kills),
        (c.deaths, p.deaths),
        (c.assists, p.assists),
    ]
    .map(|(quality, value)| captured_stat(quality, value));
    let text = if parts.iter().all(Option::is_none) {
        "—".into()
    } else {
        parts
            .map(|v| v.map_or_else(|| "—".into(), |v| v.to_string()))
            .join("/")
    };
    let ratio = match parts {
        [Some(k), Some(d), Some(a)] => {
            let ratio = (i64::from(k) + i64::from(a)) as f64 / f64::from(d.max(1));
            format!("{ratio:.2}")
        }
        _ => "—".into(),
    };
    (text, ratio)
}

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
    roster: &RosterState,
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
        let status_text = if roster.awaiting_rating_publication() {
            "正式批次已更新，正在同步对局详情…"
        } else if loading {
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
    // 以本场槽位关联，不能用当前账号归属覆盖服务端纠正过的实际玩家。
    let delta_map = slot_ratings(detail);
    let mut groups_map: BTreeMap<i32, Vec<&IngestParticipant>> = BTreeMap::new();
    for p in &m.participants {
        groups_map.entry(p.team_id).or_default().push(p);
    }
    // 胜方固定在上、败方固定在下；同胜负按 team_id 升序
    let mut groups: Vec<(i32, Vec<&IngestParticipant>)> = groups_map.into_iter().collect();
    groups.sort_by(|(tid_a, mem_a), (tid_b, mem_b)| {
        let won_a = team_win(mem_a) == Some(true);
        let won_b = team_win(mem_b) == Some(true);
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
    let banner_count = 1
        + usize::from(detail_error.is_some())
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
    let preseason = detail.season_id == Some(crate::seasons::PRESEASON);
    let mut replay_decision;
    let decision = if preseason {
        replay_decision = detail.decision.clone();
        replay_decision.status = RatingStatus::Archived;
        replay_decision.prediction = None;
        &replay_decision
    } else {
        &detail.decision
    };
    let v3 = is_v3(&detail.rule_version);
    let validity_badge = status_badge(decision.status, palette, badge_fs);
    let pending_publication = decision.reason_codes.iter().any(|r| r == "PENDING_HISTORY");
    let work = RatingWork::for_match(
        detail.auto_recalculation.as_ref(),
        roster.rating_task(),
        false,
    );

    // 此入口只打开管理页，在那里选择计入、排除或恢复自动并说明理由。
    let admin_controls = (is_admin && !loading && !preseason).then(|| {
        let platform = m.platform_id.clone();
        let gid = m.game_id;
        action_btn(
            "mds-ov-propose",
            "核对对局判定",
            palette.accent_soft,
            palette.accent,
            palette.bg_hover,
            palette.border,
            scaled_density,
            move |w, cx| on_override(platform.clone(), gid, None, w, cx),
        )
    });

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
                        .when(
                            detail.auto_recalculation.is_none()
                                || decision.status != RatingStatus::Review,
                            |el| el.child(validity_badge),
                        )
                        .when_some(detail.season_id, |el, id| {
                            el.child(badge_pill_sized(
                                crate::seasons::season_label(id),
                                palette.bg_card,
                                palette.text_secondary,
                                badge_fs,
                            ))
                        })
                        .when_some(work, |el, work| {
                            el.child(rating_work_badge(work, palette, badge_fs))
                        })
                        .when(pending_publication, |el| {
                            el.child(rating_work_badge(
                                RatingWork::AwaitingPublication,
                                palette,
                                badge_fs,
                            ))
                        })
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
                            "{} · 时长 {}{} · 名单 蓝 {} / 红 {} · {}",
                            format_timestamp(m.game_creation_ms),
                            format_duration(m.game_duration),
                            detail
                                .estimated_end_ms
                                .map_or_else(String::new, |time| format!(
                                    " · 推算结束 {}（北京时间）",
                                    crate::admin_v2::seasons::beijing_time(time)
                                )),
                            decision.blue_roster,
                            decision.red_roster,
                            rating_explanation(decision)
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
    let honors_by_slot = match_honors(&m.participants);
    let mut body = div()
        .w_full()
        .px(px(fit.body_px))
        .py(px(fit.body_py))
        .flex()
        .flex_col()
        .gap(px(fit.section_gap))
        .child(decision_banner(detail, decision, v3, palette, fit));
    if let Some(err) = detail_error {
        body = body.child(error_banner(err, palette, scaled_density));
    }
    if let Some((ok, msg)) = detail_feedback {
        body = body.child(feedback_banner(ok, msg, palette, scaled_density));
    }
    if show_backfill_tip {
        body = body.child(info_banner(
            "未采集到本局海克斯强化，可在游戏客户端运行时尝试同步。",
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
            decision,
            v3,
            &delta_map,
            &honors_by_slot,
            roster,
            icon_cache,
            catalog,
            is_admin,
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
    decision: &MatchDecision,
    v3: bool,
    delta_map: &HashMap<i32, &ParticipantRatingDelta>,
    honors_by_slot: &HashMap<i32, Vec<MatchHonor>>,
    roster: &RosterState,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    is_admin: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let (result, result_bg, result_fg) = match team_win(team) {
        Some(true) => ("胜利", palette.green_soft, palette.green),
        Some(false) => ("失败", palette.red_soft, palette.red),
        None => ("胜负未知", palette.amber_soft, palette.amber),
    };
    let (title, accent, tint_bg) = match team_id {
        100 => ("蓝方 BLUE".to_string(), palette.blue, palette.blue_team_bg),
        200 => ("红方 RED".to_string(), palette.red, palette.red_team_bg),
        other => (
            format!("阵营 #{other}"),
            palette.accent,
            palette.bg_elevated,
        ),
    };
    let totals = TeamTotals::new(team);
    let total_kda = [totals.kills, totals.deaths, totals.assists]
        .map(|v| v.map_or_else(|| "—".into(), |v| v.to_string()))
        .join("/");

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
                .child(badge_pill_sized(result, result_bg, result_fg, fit.fs_badge))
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
                .child(format!("总计 {total_kda}"))
                .child(format!(
                    "总输出 {}",
                    totals.damage.map_or_else(|| "—".into(), format_k)
                ))
                .child(format!(
                    "总经济 {}",
                    totals.gold.map_or_else(|| "—".into(), format_k)
                )),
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
                .child("贡献"),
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
                .child("能力变化"),
        );

    let table_inner = div()
        .w_full()
        .when(fit.needs_h_scroll, |el| el.min_w(px(fit.total_table_min_w)))
        .flex()
        .flex_col()
        .child(col_header)
        .children(team.iter().map(|p| {
            let delta = delta_map.get(&p.participant_id).copied();
            render_participant_row(
                match_key,
                game_mode,
                p,
                match_platform_id,
                accent,
                has_augments,
                fit,
                &totals,
                decision,
                v3,
                delta,
                honors_by_slot
                    .get(&p.participant_id)
                    .map_or(&[], Vec::as_slice),
                roster,
                icon_cache,
                catalog,
                is_admin,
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
    totals: &TeamTotals,
    decision: &MatchDecision,
    v3: bool,
    delta: Option<&ParticipantRatingDelta>,
    honors: &[MatchHonor],
    roster: &RosterState,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    is_admin: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let champ_name = catalog.champion_name(p.champion_id);
    let quality = decision.contribution_quality;
    let (roster_id, name) = resolved_identity(delta, &roster.players);
    let is_roster = delta.is_some_and(|d| d.is_roster_member);
    let is_guest = delta.is_some_and(|d| !d.is_roster_member);
    let account_label = match (p.game_name.trim(), p.tag_line.trim()) {
        ("", _) => "未知账号".into(),
        (name, "") => name.into(),
        (name, tag) => format!("{name}#{tag}"),
    };
    let player_label = match (name, is_roster) {
        (Some(name), _) => name.to_owned(),
        (None, true) => "名单成员（名称缺失）".into(),
        (None, false) => account_label.clone(),
    };
    let identity_label = if is_guest {
        "访客 · "
    } else if !is_roster {
        "身份未知 · "
    } else {
        ""
    };
    let mut identity_tip = format!("战报账号：{account_label}");
    if is_admin {
        if let Some(id) = delta
            .map(|d| d.subject_id.as_str())
            .filter(|id| !id.is_empty())
        {
            identity_tip.push_str(&format!("\n服务端参赛身份：{id}"));
        }
    }

    let (kda, ratio) = kda_text(p);
    let cap = &p.capture;
    let cs = captured_stat(cap.total_minions_killed, p.total_minions_killed)
        .zip(captured_stat(
            cap.neutral_minions_killed,
            p.neutral_minions_killed,
        ))
        .map_or_else(
            || "—".into(),
            |(lane, jungle)| format!("{}刀", i64::from(lane) + i64::from(jungle)),
        );
    let gold = captured_stat(cap.gold_earned, p.gold_earned)
        .map_or_else(|| "—".into(), |gold| format_k(i64::from(gold)));
    let kp = match (
        totals.kills,
        captured_stat(cap.kills, p.kills),
        captured_stat(cap.assists, p.assists),
    ) {
        (Some(k), Some(kills), Some(assists)) if k > 0 => {
            let ka = i64::from(kills) + i64::from(assists);
            format!("{:.0}%", 100.0 * (ka as f64 / k as f64).clamp(0.0, 1.0))
        }
        (Some(0), Some(_), Some(_)) => "0%".into(),
        _ => "—".into(),
    };
    let preseason = decision.reason_codes.iter().any(|code| code == "PRESEASON");
    let contribution = visible_contribution(delta, decision.status, quality, preseason);
    let badge = medal(contribution);
    let is_mvp = badge == Some("MVP");
    let is_svp = badge == Some("SVP");

    let ability = visible_ability(delta, decision.status, is_admin);
    let (delta_text, delta_color) = delta_display(ability.delta, palette);
    let score_traj = match (ability.before, ability.after) {
        (Some(before), Some(after)) => Some(format!("{before}→{after}")),
        (None, Some(after)) => Some(format!("赛后 {after}")),
        (Some(before), None) => Some(format!("赛前 {before}")),
        (None, None) => None,
    };

    let sub_fs = fit.fs_sub;
    let player_el_id = SharedString::from(format!("mds-player-{match_key}-{}", p.participant_id));
    let add_el_id = SharedString::from(format!("mds-add-{match_key}-{}", p.participant_id));
    let can_show_add = is_guest
        && can_add_member
        && !p.puuid.trim().is_empty()
        && !roster
            .players
            .iter()
            .any(|rp| rp.accounts.iter().any(|a| a.puuid == p.puuid));
    let is_enrolling = enrolling_puuids.contains(p.puuid.as_str());
    let work = roster.enrollment_status(p.puuid.trim());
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
        } else if let Some(work) = work {
            Some(rating_work_badge(work, palette, sub_fs).into_any_element())
        } else {
            let add_display_name = if player_label == "未知账号" && !p.puuid.trim().is_empty() {
                let short: String = p.puuid.trim().chars().take(8).collect();
                format!("访客-{short}")
            } else {
                player_label.clone()
            };
            let target = ParticipantAddTarget {
                puuid: p.puuid.clone(),
                platform_id: target_plat,
                game_name: p.game_name.clone(),
                tag_line: p.tag_line.clone(),
                display_name: add_display_name,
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
                    .tooltip(|w, cx| {
                        Tooltip::new("录入战报原始账号，不改写本场实际身份").build(w, cx)
                    })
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

    // 窄列还需给 MVP/SVP、添加成员按钮和玩家名留位置。
    let honors_by_name = fit.col_player_min >= 195.0 && add_btn.is_none();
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
                                .tooltip(move |w, cx| {
                                    Tooltip::new(identity_tip.clone()).build(w, cx)
                                })
                                .when_some(roster_id.map(str::to_owned), |el, pid| {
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
                        .when(honors_by_name, |el| {
                            el.children(honors::strip(
                                "detail",
                                match_key,
                                p.participant_id,
                                honors,
                                palette,
                            ))
                        })
                        .when_some(add_btn, |el, btn| el.child(btn)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            div()
                                .min_w(px(36.))
                                .truncate()
                                .text_size(px(sub_fs))
                                .text_color(palette.text_muted)
                                .child(format!("{identity_label}{champ_name} · {gold} · {cs}")),
                        )
                        .when(!honors_by_name, |el| {
                            el.children(honors::strip(
                                "detail",
                                match_key,
                                p.participant_id,
                                honors,
                                palette,
                            ))
                        }),
                ),
        );

    // 列 2：服务端贡献分。原始分项仅展示，不在客户端重新加权。
    let score_color = if is_mvp {
        palette.amber
    } else if is_svp {
        palette.blue
    } else if contribution.is_none() {
        palette.text_muted
    } else {
        palette.text_primary
    };
    let score_tip = if preseason && contribution.is_some() {
        format!(
            "预赛季 · 仅供复盘\n{}",
            contribution_tip(contribution, decision, v3)
        )
    } else if decision.status == RatingStatus::Rated {
        contribution_tip(contribution, decision, v3)
    } else {
        "本场未计分，没有贡献评分或奖章".into()
    };
    let col_score = div()
        .id(SharedString::from(format!(
            "mds-score-{match_key}-{}",
            p.participant_id
        )))
        .tooltip(move |w, cx| Tooltip::new(score_tip.clone()).build(w, cx))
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
                .child(contribution.map_or_else(
                    || "—".into(),
                    |s| contribution_value(s.score, v3 || s.v3.is_some()),
                )),
        )
        .child(
            div()
                .text_size(px((sub_fs - 0.5).max(8.0)))
                .text_color(palette.text_muted)
                .child(if contribution.is_some() {
                    "分项"
                } else {
                    "无评分"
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
                .child(kda),
        )
        .child(
            div()
                .text_size(px(sub_fs))
                .text_color(palette.text_muted)
                .child(format!("{ratio} · {kp}")),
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
            captured_stat(cap.total_damage_to_champions, p.total_damage_to_champions),
            totals.damage,
            team_accent,
            palette,
            fit,
        ))
        .child(stat_bar(
            "承伤",
            captured_stat(cap.total_damage_taken, p.total_damage_taken),
            totals.taken,
            palette.amber,
            palette,
            fit,
        ))
        .child(stat_bar(
            "治疗",
            captured_stat(cap.total_heal, p.total_heal),
            totals.heal,
            palette.green,
            palette,
            fit,
        ));

    // 列 7：实际涨跌以服务端最终值为准，未限幅分项仅供解释。
    let missing_tip = match decision.status {
        RatingStatus::Review => "本场待审核，尚无能力结算",
        RatingStatus::Archived => "本场未计分，没有能力结算",
        RatingStatus::Rated if is_guest && !is_admin => "普通成员详情不显示访客能力结算",
        RatingStatus::Rated => "服务端未提供能力变动明细",
    };
    let change_tip = delta_tip(
        &ability,
        quality,
        v3,
        cap.win.available().then_some(p.win),
        missing_tip,
    );
    let col_delta = div()
        .id(SharedString::from(format!(
            "mds-delta-{match_key}-{}",
            p.participant_id
        )))
        .tooltip(move |w, cx| Tooltip::new(change_tip.clone()).build(w, cx))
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
    value: Option<i32>,
    team_total: Option<i64>,
    color: Hsla,
    palette: Palette,
    fit: FitMetrics,
) -> Div {
    let (ratio, text) = match (value, team_total) {
        (Some(v), Some(total)) if total > 0 => {
            let share = (v as f32 / total as f32).clamp(0.0, 1.0);
            (
                share,
                format!("{} ({:.0}%)", format_k(i64::from(v)), share * 100.0),
            )
        }
        (Some(v), _) => (0.0, format_k(i64::from(v))),
        _ => (0.0, "—".into()),
    };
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
                .child(text),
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

pub(crate) fn mode_label(game_mode: &str, queue_id: i32, map_id: i32) -> &'static str {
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
    use zhenxin_core::{CombatEvidence, ContributionV3, MatchPrediction, PlayerAccount};

    #[test]
    fn outcome_only_retains_pre_game_weights_and_hides_personal_signal() {
        let d = MatchDecision {
            status: RatingStatus::Rated,
            contribution_quality: ContributionQuality::OutcomeOnly,
            prediction: Some(MatchPrediction {
                blue_win_probability: 0.6,
                personal_weight: 0.55,
                outcome_weight: 0.45,
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = prediction_text(&d, false);
        assert!(text.contains("蓝 60.0% / 红 40.0%"));
        assert!(text.contains("个人 55.0% 停用 / 胜负 45.0%"));
        let entry = ParticipantRatingDelta {
            event: Some(SkillEvent::default()),
            ..Default::default()
        };
        let ability = visible_ability(Some(&entry), d.status, true);
        let text = delta_tip(&ability, d.contribution_quality, false, Some(false), "");
        assert!(text.contains("个人项停用"));
        assert!(!text.contains("符合赛前预期"));
    }

    #[test]
    fn raw_components_and_final_change_are_not_recomputed() {
        let c = Contribution {
            score: 8.1,
            raw: 0.272,
            participation: -0.123,
            ..Default::default()
        };
        let decision = MatchDecision {
            contribution_quality: ContributionQuality::WithoutTurrets,
            ..Default::default()
        };
        let tip = contribution_tip(Some(&c), &decision, false);
        assert!(tip.contains("贡献 8.1 · 综合原值 +0.272"));
        assert!(tip.contains("参团 -0.123"));
        assert!(tip.contains("推塔 停用"));
        let mut entry = ParticipantRatingDelta {
            delta: Some(8),
            event: Some(SkillEvent {
                personal_delta: 23.1,
                outcome_delta: -15.2,
                ..Default::default()
            }),
            ..Default::default()
        };
        let ability = visible_ability(Some(&entry), RatingStatus::Rated, true);
        let tip = delta_tip(&ability, ContributionQuality::Full, false, Some(false), "");
        assert!(tip.contains("败方加分") && tip.contains("+23.10") && tip.contains("-15.20"));
        entry.delta = Some(-2);
        let ability = visible_ability(Some(&entry), RatingStatus::Rated, true);
        assert!(
            delta_tip(&ability, ContributionQuality::Full, false, Some(true), "")
                .contains("胜方扣分")
        );
        assert!(
            !delta_tip(&ability, ContributionQuality::Full, false, None, "").contains("胜方扣分")
        );
    }

    #[test]
    fn v3_contribution_distinguishes_unknown_timeline_from_verified_zero() {
        let mut decision = MatchDecision {
            contribution_quality: ContributionQuality::WithoutTurrets,
            reason_codes: vec!["CONTROL_UNAVAILABLE".into()],
            ..Default::default()
        };
        let mut c = Contribution {
            score: 8.51,
            raw: 0.123,
            v3: Some(ContributionV3 {
                base_score: 8.53,
                ..Default::default()
            }),
            ..Default::default()
        };
        let tip = contribution_tip(Some(&c), &decision, true);
        assert!(tip.contains("V3 贡献 8.510 · 基础分 8.530 · 综合原值 +0.123"));
        assert!(tip.contains("控制 停用") && tip.contains("塔伤 停用"));
        assert!(tip.contains("时间线未核验"));
        assert!(!tip.contains("无交换阵亡 0") && !tip.contains("未加权"));
        let v3 = c.v3.as_mut().unwrap();
        v3.evidence = Some(CombatEvidence {
            fights: 2,
            team_fights: 3,
            pushes: 1,
            team_pushes: 2,
            ..Default::default()
        });
        v3.event_bonus = 0.18;
        v3.late_penalty = 0.35;
        let tip = contribution_tip(Some(&c), &decision, true);
        assert!(tip.contains("无交换阵亡 0") && tip.contains("开团信号 停用"));
        assert!(tip.contains("交战 2/3 窗 · 推进 1/2 窗"));
        assert!(tip.contains("事件奖励 +0.180 · 末段扣分 0.350"));
        assert!(tip.contains("末段首死后无交换团灭，不作过错认定"));
        assert!(tip.contains(V3_MEDAL_NOTE));
        c.v3 = None;
        assert_eq!(
            contribution_tip(Some(&c), &decision, true),
            format!("V3 贡献 8.510 · 服务端未提供分项\n{V3_MEDAL_NOTE}")
        );
        decision.contribution_quality = ContributionQuality::OutcomeOnly;
        assert!(contribution_tip(None, &decision, true).contains("共同胜负分池"));
    }

    #[test]
    fn v3_display_precision_never_changes_the_published_medal() {
        assert_eq!(
            [6.974, 6.923, 6.891].map(|n| contribution_text(Some(n), true)),
            ["6.97", "6.92", "6.89"]
        );
        assert_eq!(contribution_text(Some(6.974), false), "7.0");
        assert_eq!(contribution_text(None, true), "—");

        let winner = Contribution {
            score: 6.974,
            badge: Some("MVP".into()),
            ..Default::default()
        };
        let other = Contribution {
            score: 6.973,
            ..Default::default()
        };
        assert_eq!(
            contribution_value(winner.score, true),
            contribution_value(other.score, true)
        );
        assert_eq!(medal(Some(&winner)), Some("MVP"));
        assert_eq!(medal(Some(&other)), None);
    }

    #[test]
    fn v3_uses_published_adjustment_and_never_shows_legacy_weights_or_residuals() {
        let decision = MatchDecision {
            status: RatingStatus::Rated,
            prediction: Some(MatchPrediction {
                blue_win_probability: 0.6,
                outcome_weight: 0.45,
                personal_weight: 0.55,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            prediction_text(&decision, true),
            "V3 · 赛前胜率 蓝 60.0% / 红 40.0%"
        );
        let mut event = SkillEvent {
            personal_delta: 23.1,
            v3: Some(SettlementV3 {
                common_base: 25.4,
                team_pool: 127,
                adjustment: -0.125,
                streak: 7,
                streak_bonus: 6,
            }),
            ..Default::default()
        };
        let ability = AbilityDisplay {
            event: Some(&event),
            delta: Some(17),
            ..Default::default()
        };
        let tip = delta_tip(
            &ability,
            ContributionQuality::Full,
            true,
            Some(false),
            "无明细",
        );
        assert!(tip.contains("共同基准 25.40 分 · 每队分池 127 分"));
        assert!(tip.contains("个人调幅 -12.5%") && tip.contains("本场连胜奖励 +6 分"));
        for legacy in ["败方加分", "残差", "+23.10"] {
            assert!(!tip.contains(legacy));
        }
        let tip = delta_tip(
            &ability,
            ContributionQuality::OutcomeOnly,
            true,
            None,
            "无明细",
        );
        assert!(tip.contains("个人调幅停用，不评奖"));
        assert!(!tip.contains("-12.5%"));
        event.v3 = None;
        let ability = AbilityDisplay {
            event: Some(&event),
            ..Default::default()
        };
        assert_eq!(
            delta_tip(&ability, ContributionQuality::Full, true, None, "无明细"),
            "无明细"
        );
    }

    #[test]
    fn incomplete_team_totals_do_not_look_like_true_zeroes() {
        let mut player = IngestParticipant::default();
        assert_eq!(TeamTotals::new(&[&player]).damage, Some(0));
        assert_eq!(kda_text(&player).0, "0/0/0");
        player.capture.kills = FieldQuality::Missing;
        player.capture.total_damage_to_champions = FieldQuality::Conflict;
        let totals = TeamTotals::new(&[&player, &IngestParticipant::default()]);
        assert_eq!(totals.kills, None);
        assert_eq!(totals.damage, None);
        assert_eq!(totals.heal, Some(0));
        assert_eq!(kda_text(&player), ("—/0/0".into(), "—".into()));
        assert_eq!(captured_stat(FieldQuality::LegacyReported, -1), None);
        assert_eq!(captured_stat(FieldQuality::Verified, 0), Some(0));
    }

    #[test]
    fn postgame_does_not_invent_missing_kda_or_delta() {
        let mut p = IngestParticipant::default();
        p.capture.kills = FieldQuality::Missing;
        p.capture.deaths = FieldQuality::Conflict;
        p.capture.assists = FieldQuality::Missing;
        assert_eq!(kda_text(&p), ("—".into(), "—".into()));
        let seat = ParticipantRatingDelta {
            is_roster_member: true,
            ..Default::default()
        };
        assert_eq!(
            visible_ability(Some(&seat), RatingStatus::Rated, false).delta,
            None
        );
        assert_eq!(
            medal(visible_contribution(
                Some(&seat),
                RatingStatus::Rated,
                ContributionQuality::Full,
                false
            )),
            None
        );
    }

    #[test]
    fn only_admin_can_see_all_ten_ability_events_but_guest_medals_are_public() {
        let seats: Vec<_> = (0..10)
            .map(|i| ParticipantRatingDelta {
                is_roster_member: i < 8,
                score_before: Some(1500),
                score_after: Some(1500),
                delta: Some(0),
                event: Some(SkillEvent::default()),
                contribution: Some(Contribution {
                    score: 7.5,
                    badge: (i >= 8).then(|| "SVP".into()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .collect();
        let status = RatingStatus::Rated;
        for (is_admin, expected) in [(false, 8), (true, 10)] {
            let ability: Vec<_> = seats
                .iter()
                .map(|d| visible_ability(Some(d), status, is_admin))
                .collect();
            assert_eq!(
                ability.iter().filter(|a| a.event.is_some()).count(),
                expected
            );
            assert_eq!(
                ability.iter().filter(|a| a.delta == Some(0)).count(),
                expected
            );
            assert_eq!(
                ability.iter().filter(|a| a.before.is_some()).count(),
                expected
            );
            assert_eq!(
                ability.iter().filter(|a| a.after.is_some()).count(),
                expected
            );
        }
        let badges: Vec<_> = seats
            .iter()
            .filter_map(|d| {
                medal(visible_contribution(
                    Some(d),
                    status,
                    ContributionQuality::Full,
                    false,
                ))
            })
            .collect();
        assert_eq!(badges, ["SVP", "SVP"]);
        let guest = seats.last();
        for status in [RatingStatus::Review, RatingStatus::Archived] {
            let a = visible_ability(guest, status, true);
            assert!(
                a.event.is_none() && a.before.is_none() && a.after.is_none() && a.delta.is_none()
            );
            assert!(
                visible_contribution(guest, status, ContributionQuality::Full, false).is_none()
            );
        }
        assert_eq!(
            medal(visible_contribution(
                guest,
                RatingStatus::Archived,
                ContributionQuality::Full,
                true
            )),
            Some("SVP")
        );
        assert!(
            visible_contribution(guest, RatingStatus::Review, ContributionQuality::Full, true)
                .is_none()
        );
        assert!(visible_ability(None, status, true).event.is_none());
        assert!(
            visible_contribution(guest, status, ContributionQuality::OutcomeOnly, false).is_none()
        );
        assert!(
            visible_contribution(guest, status, ContributionQuality::Unavailable, false).is_none()
        );
        assert!(visible_ability(guest, status, true).event.is_some());
    }

    #[test]
    fn published_slot_identity_wins_over_current_account_binding() {
        let roster = [PlayerProfile {
            id: "owner".into(),
            display_name: "当前账号主人".into(),
            accounts: vec![PlayerAccount {
                puuid: "account".into(),
                ..Default::default()
            }],
            ..Default::default()
        }];
        let mut seat = ParticipantRatingDelta {
            participant_id: 2,
            is_roster_member: true,
            puuid: "account".into(),
            subject_id: "borrower".into(),
            player_id: Some("borrower".into()),
            display_name: Some("实际参赛者".into()),
            ..Default::default()
        };
        assert_eq!(
            resolved_identity(Some(&seat), &roster),
            (Some("borrower"), Some("实际参赛者"))
        );
        seat.is_roster_member = false;
        assert_eq!(resolved_identity(Some(&seat), &roster), (None, None));
        let mut detail = MatchDetailResponse::default();
        detail.match_data.participants = vec![
            IngestParticipant {
                participant_id: 1,
                puuid: "account".into(),
                ..Default::default()
            },
            IngestParticipant {
                participant_id: 2,
                puuid: "account".into(),
                ..Default::default()
            },
        ];
        detail.deltas.push(seat.clone());
        let slots = slot_ratings(&detail);
        assert_eq!(
            resolved_identity(slots.get(&1).copied(), &roster),
            (None, None)
        );
        assert_eq!(slots.get(&2).copied(), Some(&seat));
        detail.deltas.push(seat);
        assert!(slot_ratings(&detail).is_empty());
    }

    #[test]
    fn team_result_requires_consistent_available_win_fields() {
        let mut p = IngestParticipant {
            win: true,
            ..Default::default()
        };
        let loss = IngestParticipant::default();
        assert_eq!(team_win(&[&p, &p]), Some(true));
        assert_eq!(team_win(&[&loss]), Some(false));
        assert_eq!(team_win(&[&p, &loss]), None);
        p.capture.win = FieldQuality::Conflict;
        assert_eq!(team_win(&[&p]), None);
        assert_eq!(team_win(&[]), None);
    }

    #[test]
    fn fit_metrics_avoid_scroll_for_standard_10_player_match() {
        let comfy = DensityMetrics::for_density(UiDensity::Comfortable);
        let fit_std = FitMetrics::compute(980.0, 720.0, true, 4, 2, 10, 1, comfy);
        assert!(!fit_std.needs_v_scroll);
        assert!(!fit_std.needs_h_scroll);
        assert!(fit_std.scale >= 0.95 && fit_std.scale <= 1.24);

        // 6 槽海克斯下图标与间距总宽不得超过列宽预算
        let fit_six = FitMetrics::compute(940.0, 560.0, true, 6, 2, 10, 1, comfy);
        assert!(!fit_six.needs_v_scroll);
        assert!(!fit_six.needs_h_scroll);
        assert_eq!(fit_six.aug_slots, 6);
        assert!(fit_six.col_aug >= 6.0 * fit_six.icon_aug + 5.0 * fit_six.aug_gap);
        assert!(fit_six.col_items >= 7.0 * fit_six.icon_item + 6.0 * fit_six.item_gap);

        let fit_large = FitMetrics::compute(1360.0, 980.0, true, 5, 2, 10, 1, comfy);
        assert!(!fit_large.needs_v_scroll);
        assert!(!fit_large.needs_h_scroll);
        assert!(fit_large.scale > 1.15);
    }
}
