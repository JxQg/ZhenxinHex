use super::{
    now_secs, recalculation_notice, sync_accounts, ProbeMode, SyncRunReport, WorkerState,
    PENDING_HISTORY_NOTICE, ROSTER_SYNC_PAGES, SELF_SYNC_PAGES,
};
use crate::api::ServerClient;
use crate::state::{AppEvent, FeedbackScope, SyncStatus};
use std::collections::HashSet;
use std::time::Instant;
use tokio::task::JoinHandle;
use zhenxin_core::{valid_capture_account, AutoRecalculation};

#[derive(Clone)]
pub(super) struct SyncAccount {
    pub puuid: String,
    pub platform_id: String,
    pub label: String,
}

impl SyncAccount {
    pub(super) fn new(puuid: String, platform_id: String, name: &str, tag: &str) -> Self {
        let label = if name.is_empty() {
            "目标账号".into()
        } else if tag.is_empty() {
            name.into()
        } else {
            format!("{name}#{tag}")
        };
        Self {
            puuid,
            platform_id,
            label,
        }
    }
}

pub(super) enum AccountSave {
    Enrollment(FeedbackScope, String),
    Binding(u64),
}

enum SyncKind {
    SelfOnly,
    Roster,
    Backfill(SyncAccount),
}

impl SyncKind {
    fn label(&self) -> &'static str {
        match self {
            Self::SelfOnly => "本人战绩",
            Self::Roster => "全名单",
            Self::Backfill(_) => "账号战绩补采",
        }
    }
}

pub(super) struct ActiveSync {
    pub task: JoinHandle<SyncRunReport>,
    kind: SyncKind,
    cancelled: bool,
    automatic: bool,
}

impl Drop for ActiveSync {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl WorkerState {
    pub(super) fn active_self_sync(&self) -> bool {
        self.active_sync
            .as_ref()
            .is_some_and(|active| !active.cancelled && matches!(active.kind, SyncKind::SelfOnly))
    }

    pub(super) fn on_account_saved(
        &mut self,
        account_gen: u64,
        account: SyncAccount,
        status: Option<AutoRecalculation>,
        pending_review: bool,
        feedback: AccountSave,
    ) {
        let mut message = if status
            .as_ref()
            .is_some_and(|s| s.is_pending() || s.status == "failed")
        {
            match feedback {
                AccountSave::Enrollment(..) => "已提交入册".into(),
                AccountSave::Binding(_) => "已提交账号绑定".into(),
            }
        } else if pending_review {
            PENDING_HISTORY_NOTICE.into()
        } else {
            match &feedback {
                AccountSave::Enrollment(_, message) => message.clone(),
                AccountSave::Binding(_) => "账号已绑定".into(),
            }
        };
        message.push_str(recalculation_notice(status.as_ref()));
        self.rating_after_write(status.as_ref());
        // 补采只上传源战报，不改变服务端对名单变更的审核或发布状态。
        message.push_str(self.enqueue_backfill(account_gen, &account));
        match feedback {
            AccountSave::Enrollment(scope, _) => {
                self.on_enroll_finished(account.puuid, scope, true, pending_review, message);
            }
            AccountSave::Binding(verify_seq) => {
                self.emit(AppEvent::AdminActionFeedback {
                    config_gen: self.config_gen,
                    verify_seq,
                    ok: true,
                    message,
                });
                self.spawn_refresh_roster();
            }
        }
        self.on_backfill_waiting_for_server();
        self.drive_auto_sync();
    }

    fn enqueue_backfill(&mut self, account_gen: u64, account: &SyncAccount) -> &'static str {
        if self.account_gen != account_gen {
            return "；登录账号已切换，未启动补采";
        }
        if !self.auto_sync {
            return "；自动同步已关闭，未启动补采";
        }
        if !valid_capture_account(&account.puuid) {
            return "；缺少有效账号，未启动补采";
        }
        if !self.backfill_queue.iter().any(|a| a.puuid == account.puuid)
            && !self.active_sync.as_ref().is_some_and(|active| {
                !active.cancelled
                    && matches!(&active.kind, SyncKind::Backfill(a) if a.puuid == account.puuid)
            })
        {
            self.backfill_queue.push_back(account.clone());
        }
        if self.lcu.logged_in().is_none() {
            "；补采等待 LOL 客户端登录"
        } else if !self.server_connected {
            "；补采等待服务端重连"
        } else {
            "；战绩已排队补采"
        }
    }

    pub(super) fn observe_sync_owner(&mut self, puuid: &str) {
        // 短断线不清除队列；确认换号才丢弃上一账号发起的任务。
        if self
            .sync_owner
            .as_deref()
            .is_some_and(|owner| owner != puuid)
        {
            self.account_gen = self.account_gen.wrapping_add(1);
            self.reset_sync();
        }
        self.sync_owner = Some(puuid.to_owned());
    }

    fn cancel_active_sync(&mut self) {
        if let Some(active) = self.active_sync.as_mut().filter(|a| !a.cancelled) {
            active.cancelled = true;
            active.task.abort();
            let label = active.kind.label().to_owned();
            self.emit(AppEvent::SyncUpdated {
                config_gen: self.config_gen,
                status: SyncStatus {
                    label,
                    ..SyncStatus::default()
                },
                inserted_matches: 0,
            });
        }
    }

    pub(super) fn reset_sync(&mut self) {
        self.cancel_active_sync();
        self.backfill_queue.clear();
        self.pending_self_sync = false;
    }

    pub(super) fn stop_automatic_sync(&mut self) {
        if self.active_sync.as_ref().is_some_and(|a| a.automatic) {
            self.cancel_active_sync();
        }
        self.backfill_queue.clear();
        self.pending_self_sync = false;
    }

    pub(super) fn pause_sync_for_disconnect(&mut self) {
        if let Some(active) = self.active_sync.as_ref().filter(|a| !a.cancelled) {
            if let SyncKind::Backfill(account) = &active.kind {
                self.backfill_queue.push_front(account.clone());
                self.cancel_active_sync();
            }
        }
    }

    pub(super) fn pause_sync_for_lcu_disconnect(&mut self) {
        self.pause_sync_for_disconnect();
        self.cancel_active_sync();
    }

    pub(super) fn drive_auto_sync(&mut self) {
        if !self.auto_sync || !self.server_connected || self.active_sync.is_some() {
            return;
        }
        if self.lcu.logged_in().is_none() {
            return;
        }
        if let Some(client) = self.client.clone() {
            if let Some(account) = self.backfill_queue.pop_front() {
                self.start_sync(
                    client,
                    SyncKind::Backfill(account.clone()),
                    vec![account],
                    true,
                );
                return;
            }
        }
        if self.pending_self_sync && self.sync_retry_budget > 0 {
            self.pending_self_sync = false;
            self.sync_retry_budget -= 1;
            self.spawn_sync_self(true);
        }
    }

    pub(super) fn spawn_sync_self(&mut self, automatic: bool) {
        if self.active_sync.is_some() {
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
        let Some(me) = self.lcu.logged_in() else {
            self.emit_feedback(FeedbackScope::Global, false, "未检测到已登录的 LOL 客户端");
            return;
        };
        let account = SyncAccount {
            puuid: me.puuid.clone(),
            platform_id: self.lcu.platform_id.clone(),
            label: me.full_name(),
        };
        self.pending_self_sync = false;
        self.start_sync(client, SyncKind::SelfOnly, vec![account], automatic);
    }

    pub(super) fn spawn_sync_roster(&mut self) {
        if self.active_sync.is_some() {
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
        let Some(roster) = self.cached_roster.as_ref() else {
            self.emit_feedback(FeedbackScope::Roster, false, "请先刷新名单后再同步全名单");
            return;
        };
        let mut seen = HashSet::new();
        let accounts: Vec<_> = roster
            .players
            .iter()
            .flat_map(|p| &p.accounts)
            .filter(|a| valid_capture_account(&a.puuid) && seen.insert(a.puuid.clone()))
            .map(|a| {
                SyncAccount::new(
                    a.puuid.clone(),
                    a.platform_id.clone(),
                    &a.game_name,
                    &a.tag_line,
                )
            })
            .collect();
        if accounts.is_empty() {
            self.emit_feedback(FeedbackScope::Roster, false, "名单中暂无可同步账号");
            return;
        }
        self.start_sync(client, SyncKind::Roster, accounts, false);
    }

    fn start_sync(
        &mut self,
        client: ServerClient,
        kind: SyncKind,
        accounts: Vec<SyncAccount>,
        automatic: bool,
    ) {
        let label = kind.label();
        let max_pages = match kind {
            SyncKind::SelfOnly => SELF_SYNC_PAGES,
            _ => ROSTER_SYNC_PAGES,
        };
        let config_gen = self.config_gen;
        let account_gen = self.account_gen;
        let uploader = self.current_uploader();
        let tx = self.event_tx.clone();
        let itx = self.internal_tx.clone();
        self.emit(AppEvent::SyncUpdated {
            config_gen,
            status: SyncStatus {
                running: true,
                label: label.to_owned(),
                total: accounts.len(),
                ..SyncStatus::default()
            },
            inserted_matches: 0,
        });
        let task = tokio::spawn(async move {
            sync_accounts(
                (config_gen, account_gen),
                &client,
                accounts,
                label,
                max_pages,
                uploader,
                (&tx, &itx),
            )
            .await
        });
        self.active_sync = Some(ActiveSync {
            task,
            kind,
            automatic,
            cancelled: false,
        });
    }

    pub(super) fn on_sync_finished(
        &mut self,
        result: Result<SyncRunReport, tokio::task::JoinError>,
    ) {
        let Some(active) = self.active_sync.take() else {
            return;
        };
        if !active.cancelled {
            match result {
                Ok(report) => {
                    self.emit(AppEvent::SyncUpdated {
                        config_gen: self.config_gen,
                        status: SyncStatus {
                            label: active.kind.label().to_owned(),
                            done: report.total_accounts,
                            total: report.total_accounts,
                            last_sync_at: Some(now_secs()),
                            last_summary: Some(report.summary.clone()),
                            last_error: report.last_error.clone(),
                            last_error_is_server_conn: report.has_retryable_server_err,
                            ..SyncStatus::default()
                        },
                        inserted_matches: report.inserted_or_updated,
                    });
                    let ok = report.failed_accounts == 0;
                    let message = if let Some(error) = report.last_error {
                        format!("{}；{error}", report.summary)
                    } else {
                        report.summary
                    };
                    self.emit_feedback(FeedbackScope::Global, ok, message);
                    if report.inserted_or_updated > 0 {
                        self.spawn_refresh_roster();
                    }
                    if report.has_retryable_server_err {
                        match &active.kind {
                            SyncKind::SelfOnly if self.auto_sync => {
                                self.pending_self_sync = true;
                                if self.sync_retry_budget == 0 || !self.server_connected {
                                    self.pause_for_server_reconnect();
                                }
                            }
                            SyncKind::Backfill(account) => {
                                self.backfill_queue.push_front(account.clone());
                                self.pause_for_server_reconnect();
                            }
                            _ => {}
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, "同步任务异常退出");
                    self.emit(AppEvent::SyncUpdated {
                        config_gen: self.config_gen,
                        status: SyncStatus {
                            label: active.kind.label().to_owned(),
                            last_error: Some("同步任务异常退出".into()),
                            ..SyncStatus::default()
                        },
                        inserted_matches: 0,
                    });
                }
            }
        }
        self.drive_auto_sync();
    }

    fn pause_for_server_reconnect(&mut self) {
        self.server_connected = false;
        self.client_report = None;
        self.update_collaboration();
        if !self.server_probe_in_flight {
            self.schedule_reconnect_probe(Instant::now());
        }
    }

    fn on_backfill_waiting_for_server(&mut self) {
        if self.lcu.logged_in().is_some()
            && self.client.is_some()
            && self.auto_sync
            && !self.backfill_queue.is_empty()
            && !self.server_connected
            && !self.server_probe_in_flight
            && self.next_reconnect_probe_at.is_none()
        {
            // 离线期间已有补采需求，恢复登录后重新探活。
            self.spawn_server_probe(ProbeMode::Silent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::synthetic_worker;
    use crate::state::SummonerSnapshot;
    use std::future::pending;

    fn account(puuid: &str) -> SyncAccount {
        SyncAccount::new(puuid.into(), "TEST".into(), "测试", "1")
    }

    fn hold(worker: &mut WorkerState, kind: SyncKind) {
        worker.active_sync = Some(ActiveSync {
            task: tokio::spawn(pending()),
            kind,
            cancelled: false,
            automatic: true,
        });
    }

    #[tokio::test]
    async fn backfill_deduplicates_and_waits_for_self_or_roster_sync() {
        let (mut worker, _, _) = synthetic_worker(None);
        worker.auto_sync = true;
        worker.server_connected = true;
        worker.lcu.connected = true;
        worker.lcu.summoner = Some(SummonerSnapshot {
            puuid: "current".into(),
            ..Default::default()
        });
        let target = account("target");
        for kind in [SyncKind::SelfOnly, SyncKind::Roster] {
            hold(&mut worker, kind);
            let task = worker.active_sync.as_ref().unwrap().task.id();
            worker.enqueue_backfill(0, &target);
            worker.enqueue_backfill(0, &target);
            worker.drive_auto_sync();
            assert_eq!(worker.backfill_queue.len(), 1);
            assert_eq!(worker.active_sync.take().unwrap().task.id(), task);
        }
        worker.backfill_queue.clear();
        hold(&mut worker, SyncKind::Backfill(target.clone()));
        worker.enqueue_backfill(0, &target);
        assert!(worker.backfill_queue.is_empty());
        worker.enqueue_backfill(0, &account("second"));
        assert_eq!(worker.backfill_queue[0].puuid, "second");
    }

    #[tokio::test]
    async fn backfill_waits_on_disconnect_but_is_discarded_after_switch_or_opt_out() {
        let (mut worker, _, _) = synthetic_worker(None);
        let target = account("target");
        worker.auto_sync = false;
        assert!(worker
            .enqueue_backfill(0, &target)
            .contains("自动同步已关闭"));
        assert!(worker.backfill_queue.is_empty());
        worker.auto_sync = true;
        assert!(worker
            .enqueue_backfill(0, &target)
            .contains("等待 LOL 客户端登录"));
        worker.observe_sync_owner("first");
        worker.observe_sync_owner("first");
        assert_eq!(worker.backfill_queue.pop_front().unwrap().puuid, "target");
        hold(&mut worker, SyncKind::Backfill(target.clone()));
        worker.pause_sync_for_lcu_disconnect();
        worker.pause_sync_for_lcu_disconnect();
        assert!(worker.active_sync.as_ref().unwrap().cancelled);
        assert_eq!(worker.backfill_queue.len(), 1);
        worker.observe_sync_owner("second");
        assert!(worker.backfill_queue.is_empty());
        assert!(worker
            .enqueue_backfill(0, &target)
            .contains("登录账号已切换"));
        worker.enqueue_backfill(worker.account_gen, &target);
        worker.stop_automatic_sync();
        assert!(worker.backfill_queue.is_empty());
    }

    #[test]
    fn queued_enrollment_and_binding_report_submission_not_publication() {
        let (mut worker, events, _) = synthetic_worker(None);
        worker.auto_sync = true;
        let queued = AutoRecalculation {
            status: "queued".into(),
            ..Default::default()
        };
        worker.on_account_saved(
            0,
            account("signed-up"),
            Some(queued.clone()),
            false,
            AccountSave::Enrollment(FeedbackScope::Room, "已加入名单".into()),
        );
        assert!(
            matches!(events.try_recv().unwrap(), AppEvent::EnrollFinished {
            ok: true, pending_review: false, message, ..
        } if message.contains("已提交入册") && message.contains("自动重算尚未完成") && message.contains("等待 LOL 客户端登录"))
        );
        while events.try_recv().is_ok() {}
        worker.on_account_saved(
            0,
            account("bound"),
            Some(queued),
            false,
            AccountSave::Binding(7),
        );
        assert!(
            matches!(events.try_recv().unwrap(), AppEvent::AdminActionFeedback {
            verify_seq: 7, ok: true, message, ..
        } if message.contains("已提交账号绑定") && !message.contains("账号已绑定"))
        );
        assert_eq!(
            worker
                .backfill_queue
                .iter()
                .map(|a| a.puuid.as_str())
                .collect::<Vec<_>>(),
            ["signed-up", "bound"]
        );
    }
}
