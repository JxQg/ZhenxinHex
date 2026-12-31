use crate::{
    admin_v2::seasons::beijing_time,
    seasons::{season_label, ALL_SEASONS, PRESEASON},
    state::RosterState,
    theme::{DensityMetrics, Palette},
};
use gpui::prelude::FluentBuilder as _;
use gpui::{div, px, Context, Div, ParentElement as _, Styled as _};
use zhenxin_core::{PlayerRating, SeasonSummary};

use super::{action_btn, card};

#[derive(Clone, Copy)]
pub enum SeasonPage {
    Standings,
    Record,
    Matchups,
    CustomMatches,
}

impl crate::ZhenxinApp {
    pub fn season_picker(
        &self,
        page: SeasonPage,
        p: Palette,
        d: DensityMetrics,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let current = self.roster.seasons.last()?.season.id;
        let selected = match page {
            SeasonPage::Standings => self.standings.season_id,
            SeasonPage::Record => self.record.season_id,
            SeasonPage::Matchups => self.insights.matchup_season_id,
            SeasonPage::CustomMatches => self.insights.query.season_id,
        };
        let options = std::iter::once((None, current_label(current)))
            .chain(
                self.roster
                    .seasons
                    .iter()
                    .rev()
                    .skip(1)
                    .map(|s| (Some(s.season.id), season_label(s.season.id))),
            )
            .chain(
                matches!(page, SeasonPage::CustomMatches)
                    .then(|| (Some(ALL_SEASONS), season_label(ALL_SEASONS))),
            );
        let summary = self
            .roster
            .seasons
            .iter()
            .find(|s| s.season.id == selected.unwrap_or(current));

        Some(
            card(p, d)
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(options.map(|(id, label)| {
                            let active = id.unwrap_or(current) == selected.unwrap_or(current);
                            let app = cx.entity();
                            action_btn(
                                gpui::SharedString::from(format!("season-scope/{id:?}")),
                                label,
                                if active { p.accent_soft } else { p.bg_elevated },
                                if active { p.accent } else { p.text_secondary },
                                p.bg_hover,
                                if active { p.accent } else { p.border },
                                d,
                                move |_, cx| {
                                    app.update(cx, |this, cx| {
                                        match page {
                                            SeasonPage::Standings => this.set_standings_season(id),
                                            SeasonPage::Record => this.set_record_season(id),
                                            SeasonPage::Matchups => this.set_matchup_season(id),
                                            SeasonPage::CustomMatches => this.set_custom_season(id),
                                        }
                                        cx.notify();
                                    })
                                },
                            )
                        })),
                )
                .when_some(summary, |el, summary| {
                    el.child(
                        div()
                            .text_color(p.text_muted)
                            .text_size(px(d.fs_xs))
                            .child(season_summary(summary, current)),
                    )
                }),
        )
    }
}

fn current_label(id: i64) -> String {
    match id {
        PRESEASON => season_label(id),
        _ => format!("{} · 当前赛季", season_label(id)),
    }
}

fn season_summary(summary: &SeasonSummary, current: i64) -> String {
    let s = &summary.season;
    if s.id == PRESEASON {
        return s.end_ms.map_or_else(
            || "仅供复盘，不计入正式能力或排名".into(),
            |end| {
                format!(
                    "{} 之前 · 仅供复盘，不计入正式能力或排名（北京时间）",
                    beijing_time(end)
                )
            },
        );
    }
    let end = s.end_ms.or(s.scheduled_end_ms);
    let mut text = format!(
        "{} 至 {}（北京时间）· {} 场计分 / {} 场收录",
        beijing_time(s.start_ms),
        end.map_or_else(|| "未设置结束时间".into(), beijing_time),
        summary.rated_matches,
        summary.total_matches
    );
    if s.id != current && summary.updated_at > 0 {
        text.push_str(&format!(" · 更新于 {}", beijing_time(summary.updated_at)));
        if !summary.reason.trim().is_empty() {
            text.push_str(&format!(" · {}", summary.reason));
        }
    }
    text
}

pub fn season_rating_text(rating: &PlayerRating) -> Option<String> {
    let mut fields = Vec::new();
    if let Some(score) = rating.season_start_score {
        fields.push(format!("起始 {score}"));
    }
    if let Some(delta) = rating.season_net_delta {
        fields.push(format!("本季 {delta:+}"));
    }
    if let Some(score) = rating.previous_final_score {
        fields.push(match rating.inherited_from_season {
            Some(id) => format!("S{id} 最终 {score}，继承与 1500 分差值的 50%"),
            None => format!("上季最终 {score}，未继承"),
        });
    }
    (!fields.is_empty()).then(|| fields.join(" · "))
}

pub fn is_preseason(roster: &RosterState, selection: Option<i64>) -> bool {
    selection.or(roster.season_id) == Some(PRESEASON)
}
