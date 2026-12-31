use super::{InternalMsg, WorkerState};
use crate::api::ApiError;
use crate::state::AppEvent;
use std::time::Duration;
use tokio::time::Instant;
use zhenxin_core::{AutoRecalculation, RatingStatusResponse};

const ACTIVE_INTERVAL: Duration = Duration::from_secs(2);
const IDLE_INTERVAL: Duration = Duration::from_secs(30);

pub(super) struct RatingPoll {
    pub(super) observation: u64,
    observed_status: Option<AutoRecalculation>,
    pending: bool,
    legacy: bool,
    in_flight: bool,
    recheck: bool,
    next: Instant,
}

impl Default for RatingPoll {
    fn default() -> Self {
        Self {
            observation: 0,
            observed_status: None,
            pending: false,
            legacy: false,
            in_flight: false,
            recheck: false,
            next: Instant::now() + IDLE_INTERVAL,
        }
    }
}

impl RatingPoll {
    pub(super) fn wake(&self) -> Option<Instant> {
        (!self.in_flight).then_some(self.next)
    }

    pub(super) fn keep_newer_status(
        &self,
        observation: u64,
        auto_recalculation: &mut Option<AutoRecalculation>,
    ) {
        if observation != self.observation && self.observed_status.is_some() {
            auto_recalculation.clone_from(&self.observed_status);
        }
    }

    pub(super) fn observe_roster(&mut self, observation: u64, status: Option<&AutoRecalculation>) {
        if observation != self.observation {
            return;
        }
        self.observed_status = status.cloned();
        let pending = status.is_some_and(AutoRecalculation::is_pending);
        if pending != self.pending {
            self.pending = pending;
            self.observation = self.observation.wrapping_add(1);
            self.next = Instant::now() + self.interval();
        }
    }

    fn interval(&self) -> Duration {
        if self.pending && !self.legacy {
            ACTIVE_INTERVAL
        } else {
            IDLE_INTERVAL
        }
    }
}

impl WorkerState {
    pub(super) fn poll_rating_or_roster(&mut self) {
        self.rating_poll.next = Instant::now() + self.rating_poll.interval();
        if self.rating_poll.pending && !self.rating_poll.legacy {
            self.request_rating_status(false);
        } else if !self.roster_in_flight {
            // 无任务时保留名单轮询，包括未上传或未登录时的服务端赛季切换。
            self.spawn_refresh_roster();
        }
    }

    pub(super) fn rating_after_write(&mut self, status: Option<&AutoRecalculation>) {
        // 写入后的提示只用于启动轮询，不能用旧响应清除正在运行的任务。
        self.rating_poll.pending |= status.is_some_and(AutoRecalculation::is_pending);
        if let Some(status) = status.filter(|s| s.is_pending() || !self.rating_poll.pending) {
            self.rating_poll.observed_status = Some(status.clone());
        }
        self.rating_poll.observation = self.rating_poll.observation.wrapping_add(1);
        self.request_rating_status(true);
    }

    fn request_rating_status(&mut self, after_write: bool) {
        if self.rating_poll.legacy {
            return;
        }
        if self.rating_poll.in_flight {
            // 已在路上的请求可能先于这次写入，必须再查一次。
            self.rating_poll.recheck |= after_write;
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.rating_poll.in_flight = true;
        let config_gen = self.config_gen;
        let observation = self.rating_poll.observation;
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = client.rating_status().await;
            let _ = itx.send(InternalMsg::RatingStatusFetched {
                config_gen,
                observation,
                result,
            });
        });
    }

    pub(super) fn on_rating_status_fetched(
        &mut self,
        config_gen: u64,
        observation: u64,
        result: Result<RatingStatusResponse, ApiError>,
    ) {
        if config_gen != self.config_gen {
            return;
        }
        self.rating_poll.in_flight = false;
        match result {
            Ok(status) if observation == self.rating_poll.observation => {
                let pending = status.auto_recalculation.is_pending();
                let completed = self.rating_poll.pending && !pending;
                let changed = self.online_publication.as_ref().is_none_or(|publication| {
                    publication.run_id != status.run_id
                        || publication.roster_revision != status.roster_revision
                });
                self.rating_poll.pending = pending;
                self.rating_poll.observed_status = Some(status.auto_recalculation.clone());
                self.rating_poll.observation = self.rating_poll.observation.wrapping_add(1);
                self.emit(AppEvent::RatingStatus { config_gen, status });
                // 处理中若已有名单请求，让它结束；仅在终态立即拉取最新正式批次。
                if completed || (changed && (!pending || !self.roster_in_flight)) {
                    self.spawn_refresh_roster();
                }
            }
            Ok(_) => {}
            Err(err) if err.status == Some(404) => self.rating_poll.legacy = true,
            // 保留已知的待重算状态，不把暂时无法查询解释为重算完成。
            Err(err) => tracing::debug!(status = ?err.status, "查询自动重算状态失败"),
        }
        self.rating_poll.next = Instant::now() + self.rating_poll.interval();
        if std::mem::take(&mut self.rating_poll.recheck) {
            self.request_rating_status(false);
        }
    }

    pub(super) fn reprobe_rating_endpoint(&mut self) {
        self.rating_poll.legacy = false;
    }

    pub(super) fn refresh_rating_status(&mut self) {
        if self.rating_poll.legacy {
            if !self.roster_in_flight {
                self.spawn_refresh_roster();
            }
            return;
        }
        self.request_rating_status(true);
    }
}

pub(super) fn recalculation_notice(status: Option<&AutoRecalculation>) -> &'static str {
    match status {
        Some(status) if status.is_pending() => "；自动重算尚未完成，评分以发布结果为准",
        Some(status) if status.status == "failed" => "；自动重算失败，评分尚未更新",
        _ => "",
    }
}
