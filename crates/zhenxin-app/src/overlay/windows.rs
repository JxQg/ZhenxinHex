use super::{
    logic::{layout, Countdown, Mode, Rect},
    native::{self, Foreground},
    panel::{Command, Content, Panel, Queue, Report},
    OverlayAction, OverlayInput, Palette,
};
use gpui::{
    px, size, App, AppContext, Bounds, WindowBounds, WindowHandle, WindowKind, WindowOptions,
};
use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};
use zhenxin_core::MatchDetailResponse;

type Key = (String, i64);

#[derive(Default)]
pub(super) struct State {
    foreground: Foreground,
    team: Slot,
    stack: Slot,
    queue: Queue,
    modes: HashMap<String, Mode>,
    game: Option<Key>,
    clock: Countdown,
    finished: bool,
    replied: Option<(String, String)>,
    champion_names: Rc<HashMap<i32, String>>,
}

impl State {
    pub fn set_champion_names(&mut self, catalog: &zhenxin_lcu::GameAssetCatalog) {
        self.champion_names = Rc::new(
            catalog
                .champions
                .iter()
                .filter_map(|(&id, entry)| {
                    let name = entry.name.trim();
                    (!name.is_empty()).then(|| (id, name.to_owned()))
                })
                .collect(),
        );
    }

    pub fn tick(&mut self, cx: &mut App, input: OverlayInput<'_>) -> Vec<OverlayAction> {
        let now = Instant::now();
        let mut actions = Vec::new();
        let game = input.report.map(key);
        if game != self.game {
            self.game = game;
            self.clock = Countdown::new();
            self.finished = false;
        }
        let offer = input.offer.filter(|o| o.seconds_left > 0);
        if !offer.is_some_and(|o| {
            self.replied
                .as_ref()
                .is_some_and(|(room, id)| *room == o.room_id && *id == o.offer_id)
        }) {
            self.replied = None;
        }
        // Revalidate clicks against the current data, not the snapshot that rendered them.
        for command in self.queue.take() {
            match command {
                Command::Fold(key, fold) if self.modes.get(&key) != Some(&Mode::Closed) => {
                    self.modes
                        .insert(key, if fold { Mode::Folded } else { Mode::Expanded });
                }
                Command::Dismiss(key) => {
                    self.modes.insert(key, Mode::Closed);
                }
                Command::Finish(key, open)
                    if self.game.as_ref() == Some(&key) && !self.finished =>
                {
                    self.finished = true;
                    actions.push(if open {
                        OverlayAction::OpenDetail(key.0, key.1)
                    } else {
                        OverlayAction::CloseReport
                    });
                }
                Command::Reply(room, id, accept)
                    if self.replied.is_none()
                        && offer.is_some_and(|o| room == o.room_id && id == o.offer_id) =>
                {
                    self.replied = Some((room.clone(), id.clone()));
                    actions.push(OverlayAction::Reply(room, id, accept));
                }
                _ => {}
            }
        }
        let mode = input.team.map_or(Mode::Closed, |t| {
            self.modes.get(&t.key).copied().unwrap_or_default()
        });
        let offer = offer.filter(|_| self.replied.is_none());
        let report = input.report.filter(|_| !self.finished);
        let anchor =
            if !input.in_game && (mode != Mode::Closed || report.is_some() || offer.is_some()) {
                self.foreground.anchor(now)
            } else {
                None
            };
        let mut plan = anchor
            .as_ref()
            .map(|a| {
                layout(
                    a.client,
                    a.window_left,
                    a.work,
                    a.dpi,
                    mode,
                    report.is_some(),
                    offer.is_some(),
                )
            })
            .unwrap_or_default();
        let showing = plan.report.is_some() && self.stack.visible(cx);
        let hover = plan.report.is_some_and(|rect| self.stack.hovered(cx, rect));
        let seconds = self.clock.tick(now, showing, hover);
        if seconds == 0 && report.is_some() {
            self.finished = true;
            actions.push(OverlayAction::CloseReport);
            if let Some(a) = anchor {
                plan = layout(
                    a.client,
                    a.window_left,
                    a.work,
                    a.dpi,
                    mode,
                    false,
                    offer.is_some(),
                );
            }
        }
        self.team
            .sync(cx, now, plan.team, input.palette, &self.queue, || {
                input.team.map(|t| {
                    Content::Team(
                        Box::new(input.insights.overlay_board(input.roster, t)),
                        plan.folded,
                    )
                })
            });
        self.stack
            .sync(cx, now, plan.stack, input.palette, &self.queue, || {
                let report = report.filter(|_| plan.report.is_some()).map(|detail| {
                    let icons = detail
                        .match_data
                        .participants
                        .iter()
                        .filter_map(|m| {
                            let key = format!("champ:{}", m.champion_id);
                            input.icons.get(&key).map(|image| (key, image.clone()))
                        })
                        .collect();
                    Report {
                        detail: detail.clone(),
                        rating_work: crate::state::RatingWork::for_match(
                            detail.auto_recalculation.as_ref(),
                            input.roster.rating_task(),
                            crate::admin_v2::has_reason(detail, "PENDING_HISTORY"),
                        ),
                        seconds,
                        paused: hover,
                        me: input.me.to_owned(),
                        admin: input.is_admin,
                        icons,
                        champion_names: self.champion_names.clone(),
                    }
                });
                Some(Content::Stack(
                    offer.filter(|_| plan.offer.is_some()).cloned(),
                    report.map(Box::new),
                ))
            });
        actions
    }
}

fn key(detail: &MatchDetailResponse) -> Key {
    (
        detail.match_data.platform_id.clone(),
        detail.match_data.game_id,
    )
}

#[derive(Default)]
struct Slot {
    handle: Rc<Cell<Option<WindowHandle<Panel>>>>,
    pending: Rc<Cell<bool>>,
    retry: Option<Instant>,
}

impl Slot {
    fn visible(&self, cx: &App) -> bool {
        self.handle
            .get()
            .and_then(|h| h.read(cx).ok())
            .is_some_and(|p| {
                matches!(&p.content, Some(Content::Stack(_, Some(_))))
                    && p.hwnd.is_some_and(native::visible)
            })
    }

    fn hovered(&self, cx: &App, rect: Rect) -> bool {
        self.handle
            .get()
            .and_then(|h| h.read(cx).ok())
            .and_then(|p| p.hwnd)
            .is_some_and(|hwnd| native::hovered(hwnd, rect))
    }

    fn sync(
        &mut self,
        cx: &mut App,
        now: Instant,
        rect: Option<Rect>,
        palette: Palette,
        queue: &Queue,
        content: impl FnOnce() -> Option<Content>,
    ) {
        if let Some(handle) = self.handle.get() {
            if handle
                .update(cx, |panel, window, cx| {
                    let Some(hwnd) = panel.hwnd else {
                        window.remove_window();
                        return;
                    };
                    let content = rect.and_then(|_| content());
                    if panel.content != content
                        || panel.palette.is_dark != palette.is_dark
                        || panel.palette.accent != palette.accent
                    {
                        panel.content = content;
                        panel.palette = palette;
                        cx.notify();
                        window.refresh();
                    }
                    // Win32 sends WM_MOVE/WM_SIZE synchronously. GPUI's callbacks must be
                    // able to borrow App again and update this window after this tick returns.
                    if native::needs_follow(hwnd, rect) {
                        let app = cx.to_async();
                        cx.foreground_executor()
                            .spawn(async move {
                                let hwnd =
                                    app.update(|cx| handle.read(cx).ok().and_then(|p| p.hwnd));
                                if let Some(hwnd) = hwnd {
                                    native::follow(hwnd, rect);
                                }
                            })
                            .detach();
                    }
                })
                .is_ok()
            {
                return;
            }
            self.handle.set(None);
        }
        if rect.is_none() || self.pending.get() || self.retry.is_some_and(|at| now < at) {
            return;
        }
        self.pending.set(true);
        self.retry = Some(now + Duration::from_secs(5));
        let pending = self.pending.clone();
        let handle = Rc::downgrade(&self.handle);
        let queue = queue.clone();
        let options = WindowOptions {
            kind: WindowKind::PopUp,
            titlebar: None,
            show: false,
            focus: false,
            is_resizable: false,
            is_minimizable: false,
            is_movable: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(248.), px(454.)),
                cx,
            ))),
            ..Default::default()
        };
        let open = cx.open_window(options, move |window, cx| {
            let hwnd = native::hwnd(window).filter(|&hwnd| native::prepare(hwnd));
            cx.new(|_| Panel {
                hwnd,
                palette,
                queue,
                content: None,
            })
        });
        cx.spawn(async move |cx| {
            let result = open.await;
            pending.set(false);
            match result {
                Ok(h) => {
                    if let Some(slot) = handle.upgrade() {
                        slot.set(Some(h));
                    } else {
                        let _ = h.update(cx, |_, w, _| w.remove_window());
                    }
                }
                Err(err) => tracing::warn!(%err, "overlay window creation failed"),
            }
        })
        .detach();
    }
}
