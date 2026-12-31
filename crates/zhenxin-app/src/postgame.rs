//! 只跟踪当前账号亲历的对局。战绩用于定位候选，不作为战报或评分的来源。

use crate::api::ServerClient;
use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::{self, Instant};
use zhenxin_core::{
    valid_capture_account, AutoRecalculation, IngestRequest, IngestResponse, KnownIdsRequest,
    MatchDetailResponse, MatchIngestPayload, COLLECTOR_VERSION,
};

const INTERVAL: Duration = Duration::from_secs(3);
const WAIT: Duration = Duration::from_secs(120);
const HISTORY_END_SKEW_MS: u64 = 120_000;
const MAX_CANDIDATES: usize = 6;

#[derive(Clone, Debug, Default)]
pub struct PostgameInput {
    pub puuid: String,
    pub platform_id: String,
    pub phase: String,
    pub auto_sync: bool,
    pub uploader_name: String,
}

impl PostgameInput {
    fn same_account(&self, other: &Self) -> bool {
        self.puuid == other.puuid
            && self
                .platform_id
                .trim()
                .eq_ignore_ascii_case(other.platform_id.trim())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Playing,
    Ending,
    Ignore,
}

impl Phase {
    fn from_str(phase: &str) -> Self {
        match phase {
            "None" | "Lobby" | "Matchmaking" | "ReadyCheck" | "ChampSelect" => Self::Idle,
            "GameStart" | "InProgress" | "Reconnect" => Self::Playing,
            "WaitingForStats" | "PreEndOfGame" | "EndOfGame" => Self::Ending,
            // 观战、断线及未知阶段不能作为游戏结束的证据。
            _ => Self::Ignore,
        }
    }
}

#[derive(Default)]
struct Tracker {
    phase: Option<Phase>,
    baseline: Option<Baseline>,
    playing_since: Option<i64>,
    game_id: Option<i64>,
    pending: Option<Pending>,
    seen: HashSet<i64>,
    attempted_uploads: HashSet<i64>,
}

struct Baseline {
    ids: HashSet<i64>,
    observed_ms: i64,
}

struct Pending {
    ended_ms: i64,
    deadline: Instant,
    payload: Option<MatchIngestPayload>,
}

impl Tracker {
    fn observe(&mut self, phase: Phase, now_ms: i64, now: Instant) {
        let previous = self.phase.replace(phase);
        if previous == Some(phase) {
            return;
        }
        if phase == Phase::Ignore || phase == Phase::Playing {
            self.pending = None;
            self.game_id = None;
            self.playing_since = (phase == Phase::Playing).then_some(now_ms);
            if previous != Some(Phase::Idle) {
                self.baseline = None;
            }
        } else if self.pending.is_none()
            && (previous == Some(Phase::Playing)
                || (previous == Some(Phase::Idle)
                    && phase == Phase::Ending
                    && self.baseline.is_some()))
        {
            // 玩到一半启动可以跟踪；启动时已经在结算页则不追溯旧局。
            self.pending = Some(Pending {
                ended_ms: now_ms,
                deadline: now + WAIT,
                payload: None,
            });
        }
    }

    fn finish(&mut self) {
        if let Some(id) = self.game_id.take() {
            self.seen.insert(id);
        }
        self.pending = None;
        self.playing_since = None;
        self.baseline = None;
    }

    fn eligible_id(&self, id: i64) -> bool {
        id > 0
            && !self.seen.contains(&id)
            && !self
                .baseline
                .as_ref()
                .is_some_and(|base| base.ids.contains(&id))
    }

    fn matches(&self, account: &PostgameInput, game: &MatchIngestPayload, id: i64) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        if game.game_id != id
            || game.platform_id != account.platform_id
            || !game.game_type.eq_ignore_ascii_case("CUSTOM_GAME")
            || game.game_creation_ms <= 0
            || !(1..=86_400).contains(&game.game_duration)
            || game.participants.len() != 10
        {
            return false;
        }
        let end = game
            .game_creation_ms
            .saturating_add(i64::from(game.game_duration) * 1000);
        if end.abs_diff(pending.ended_ms) > HISTORY_END_SKEW_MS
            || self
                .playing_since
                .is_some_and(|start| end < start.saturating_sub(5_000))
            || self
                .baseline
                .as_ref()
                .is_some_and(|base| end <= base.observed_ms)
        {
            return false;
        }
        let mut slots = HashSet::new();
        let mut blue = 0;
        let mut me = 0;
        for p in &game.participants {
            if p.participant_id <= 0 || !slots.insert(p.participant_id) {
                return false;
            }
            match p.team_id {
                100 => blue += 1,
                200 => {}
                _ => return false,
            }
            me += usize::from(p.puuid == account.puuid);
        }
        blue == 5 && me == 1
    }

    async fn resolve_history(
        &self,
        source: &impl Source,
        account: &PostgameInput,
    ) -> Option<MatchIngestPayload> {
        self.baseline.as_ref()?;
        let ids = source.history(account).await?;
        let candidates: Vec<_> = ids.into_iter().filter(|&id| self.eligible_id(id)).collect();
        if candidates.len() > MAX_CANDIDATES {
            return None;
        }
        let mut found = None;
        for id in candidates {
            // 任何候选还不可读，或有多个符合的候选，均不能按战绩顺序挑一局。
            let game = match source.payload(account, id).await {
                Some(game) => game,
                None => source.detail(account, id).await.ok()?.match_data,
            };
            if self.matches(account, &game, id) {
                if found.is_some() {
                    return None;
                }
                found = Some(game);
            }
        }
        found
    }

    async fn poll_with_uploads(
        &mut self,
        source: &(impl Source + Sync),
        account: &PostgameInput,
        input: &watch::Receiver<PostgameInput>,
        uploads: &mpsc::UnboundedSender<Option<AutoRecalculation>>,
    ) -> Option<MatchDetailResponse> {
        if self.game_id.is_none()
            && (self.phase == Some(Phase::Playing)
                || (self.phase == Some(Phase::Ending) && self.pending.is_some()))
        {
            self.game_id = source.current_id().await.filter(|&id| self.eligible_id(id));
        }
        let Some(pending) = &self.pending else {
            if self.baseline.is_none() && self.game_id.is_none() {
                let observed_ms = chrono::Utc::now().timestamp_millis();
                self.baseline = source
                    .history(account)
                    .await
                    .map(|ids| Baseline { ids, observed_ms });
            }
            return None;
        };
        let deadline = pending.deadline;
        if self.game_id.is_none() {
            let game = self.resolve_history(source, account).await?;
            self.game_id = Some(game.game_id);
            self.pending.as_mut()?.payload = Some(game);
        }
        let id = self.game_id?;
        // 先查详情：known-ids 只表示是否需要采集，不能用来跳过他人上传的战报。
        match source.detail(account, id).await {
            Ok(detail) => {
                // 即使返回了旧批次的详情，也不提前弹出受自动重算影响的战报。
                return (detail.auto_recalculation.is_none()
                    && self.matches(account, &detail.match_data, id))
                .then_some(detail);
            }
            Err(DetailError::Unavailable) => return None,
            Err(DetailError::Missing) => {}
        }
        // 给现有增量同步留两个轮询间隔。一次补传后只查详情，超时也不重发。
        if self.attempted_uploads.contains(&id)
            || Instant::now() < deadline - WAIT + INTERVAL * 2
            || !input.borrow().auto_sync
        {
            return None;
        }
        let mut game = match &self.pending.as_ref()?.payload {
            Some(game) => game.clone(),
            None => source.payload(account, id).await?,
        };
        if !self.matches(account, &game, id) || source.known(account, id).await != Some(false) {
            return None;
        }
        if !input.borrow().auto_sync {
            return None;
        }
        // 为战报上传留一个轮询间隔，不能把截止前的剩余时间都花在可选采集上。
        let timeline_deadline = deadline - INTERVAL;
        if Instant::now() < timeline_deadline {
            let _ = time::timeout_at(timeline_deadline, source.enrich_timeline(&mut game)).await;
        }
        // 采集期间设置或账号可能变化，上传前重新确认。
        let current = input.borrow().clone();
        if current.auto_sync
            && current.same_account(account)
            && input.has_changed().is_ok()
            && matches!(Phase::from_str(&current.phase), Phase::Ending | Phase::Idle)
        {
            self.attempted_uploads.insert(id);
            if let Some(response) = source.upload(game, &current.uploader_name).await {
                let _ = uploads.send(response.auto_recalculation);
            }
        }
        None
    }
}

enum DetailError {
    Missing,
    Unavailable,
}

// 合成测试替换读写边界，不调用真实 LCU，也不读取本地凭据。
trait Source {
    fn current_id(&self) -> impl Future<Output = Option<i64>> + Send;
    fn history(&self, account: &PostgameInput)
        -> impl Future<Output = Option<HashSet<i64>>> + Send;
    fn payload(
        &self,
        account: &PostgameInput,
        id: i64,
    ) -> impl Future<Output = Option<MatchIngestPayload>> + Send;
    fn detail(
        &self,
        account: &PostgameInput,
        id: i64,
    ) -> impl Future<Output = Result<MatchDetailResponse, DetailError>> + Send;
    fn known(&self, account: &PostgameInput, id: i64) -> impl Future<Output = Option<bool>> + Send;
    fn enrich_timeline(&self, game: &mut MatchIngestPayload) -> impl Future<Output = ()> + Send;
    fn upload(
        &self,
        game: MatchIngestPayload,
        name: &str,
    ) -> impl Future<Output = Option<IngestResponse>> + Send;
}

impl Source for ServerClient {
    async fn current_id(&self) -> Option<i64> {
        zhenxin_lcu::get_current_game_id().await.ok().flatten()
    }

    async fn history(&self, account: &PostgameInput) -> Option<HashSet<i64>> {
        let (platform, ids) = zhenxin_lcu::get_recent_game_ids(&account.puuid, 1)
            .await
            .ok()?;
        (platform.trim().eq_ignore_ascii_case(&account.platform_id)
            || (ids.is_empty() && platform.trim().is_empty()))
        .then(|| ids.into_iter().collect())
    }

    async fn payload(&self, account: &PostgameInput, id: i64) -> Option<MatchIngestPayload> {
        zhenxin_lcu::get_match_ingest_detail(id, &account.platform_id)
            .await
            .ok()
    }

    async fn detail(
        &self,
        account: &PostgameInput,
        id: i64,
    ) -> Result<MatchDetailResponse, DetailError> {
        self.get_match_detail(&account.platform_id, id)
            .await
            .map_err(|e| {
                if e.status == Some(404) {
                    DetailError::Missing
                } else {
                    DetailError::Unavailable
                }
            })
    }

    async fn known(&self, account: &PostgameInput, id: i64) -> Option<bool> {
        let response = self
            .known_ids(&KnownIdsRequest {
                platform_id: account.platform_id.clone(),
                game_ids: vec![id],
                collector_version: COLLECTOR_VERSION,
            })
            .await
            .ok()?;
        Some(response.known_game_ids.contains(&id))
    }

    async fn enrich_timeline(&self, game: &mut MatchIngestPayload) {
        zhenxin_lcu::enrich_match_ingest_timeline(game).await;
    }

    async fn upload(&self, game: MatchIngestPayload, name: &str) -> Option<IngestResponse> {
        let name = name.trim();
        self.ingest_matches(&IngestRequest {
            matches: vec![game],
            uploaded_by: (!name.is_empty()).then(|| name.to_owned()),
        })
        .await
        .ok()
    }
}

/// 启动前须提供本人 PUUID 和平台；账号或平台实际变化后，由调用方启动新任务。
pub async fn run(
    client: ServerClient,
    input: watch::Receiver<PostgameInput>,
    output: mpsc::UnboundedSender<MatchDetailResponse>,
    uploads: mpsc::UnboundedSender<Option<AutoRecalculation>>,
) {
    run_with(client, input, output, uploads).await;
}

async fn run_with(
    source: impl Source + Sync,
    mut input: watch::Receiver<PostgameInput>,
    output: mpsc::UnboundedSender<MatchDetailResponse>,
    uploads: mpsc::UnboundedSender<Option<AutoRecalculation>>,
) {
    let mut account = input.borrow_and_update().clone();
    account.platform_id = account.platform_id.trim().to_ascii_uppercase();
    if !valid_capture_account(&account.puuid)
        || !(1..=32).contains(&account.platform_id.len())
        || !account
            .platform_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return;
    }
    let mut tracker = Tracker::default();
    let mut next = Instant::now();
    loop {
        let current = input.borrow_and_update().clone();
        if (current.puuid.is_empty() && current.platform_id.is_empty())
            || (current.same_account(&account) && current.phase.is_empty())
        {
            // poll_lcu 短暂断开时会发布空快照。在身份确认前暂停读写，
            // 同账号恢复时仍使用原基线与截止时间，不把断线本身当作结算。
            tokio::select! {
                _ = output.closed() => return,
                changed = input.changed() => if changed.is_err() { return; },
            }
            continue;
        }
        if !current.same_account(&account) || output.is_closed() {
            return;
        }
        let phase = Phase::from_str(&current.phase);
        let now = Instant::now();
        if tracker.phase != Some(phase) {
            let was_pending = tracker.pending.is_some();
            tracker.observe(phase, chrono::Utc::now().timestamp_millis(), now);
            if !was_pending || tracker.pending.is_none() {
                next = now;
            }
        }
        if tracker.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            tracker.finish();
        }
        let needs_poll = tracker.pending.is_some()
            || match phase {
                Phase::Idle => tracker.baseline.is_none(),
                Phase::Playing => tracker.game_id.is_none(),
                _ => false,
            };
        let deadline = tracker.pending.as_ref().map(|p| p.deadline);
        let wake = deadline.map_or(next, |d| d.min(next));
        tokio::select! {
            biased;
            _ = output.closed() => return,
            changed = input.changed() => if changed.is_err() { return; },
            _ = time::sleep_until(wake), if needs_poll => {
                let start = Instant::now();
                if deadline.is_some_and(|d| start >= d) {
                    tracker.finish();
                    continue;
                }
                next = start + INTERVAL;
                let budget = deadline.unwrap_or(start + INTERVAL * 3);
                let mut changes = input.clone();
                let result = tokio::select! {
                    biased;
                    _ = output.closed() => return,
                    _ = changes.wait_for(|value| !value.same_account(&account) || Phase::from_str(&value.phase) != phase) => continue,
                    result = time::timeout_at(budget, tracker.poll_with_uploads(&source, &account, &input, &uploads)) => result,
                };
                if let Ok(Some(detail)) = result {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        tracker.finish();
                        continue;
                    }
                    let current = input.borrow().clone();
                    if !current.same_account(&account) || input.has_changed().is_err() {
                        return;
                    }
                    if matches!(Phase::from_str(&current.phase), Phase::Ending | Phase::Idle)
                        && output.send(detail).is_err()
                    {
                        return;
                    }
                    tracker.finish();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::net::TcpListener;
    use zhenxin_core::{FieldQuality, IngestParticipant, MatchTimeline, RatingStatus};

    const END: i64 = 1_000_000;

    impl Tracker {
        async fn poll(
            &mut self,
            source: &(impl Source + Sync),
            account: &PostgameInput,
            input: &watch::Receiver<PostgameInput>,
        ) -> Option<MatchDetailResponse> {
            self.poll_with_uploads(source, account, input, &mpsc::unbounded_channel().0)
                .await
        }
    }

    fn account(phase: &str, auto_sync: bool) -> PostgameInput {
        PostgameInput {
            puuid: "self-puuid".into(),
            platform_id: "HN1".into(),
            phase: phase.into(),
            auto_sync,
            uploader_name: "测试上传者".into(),
        }
    }

    fn game(id: i64, end: i64) -> MatchIngestPayload {
        MatchIngestPayload {
            platform_id: "HN1".into(),
            game_id: id,
            game_creation_ms: end - 450_000,
            game_duration: 450,
            game_type: "CUSTOM_GAME".into(),
            participants: (1..=10)
                .map(|slot| IngestParticipant {
                    participant_id: slot,
                    team_id: if slot <= 5 { 100 } else { 200 },
                    puuid: if slot == 1 {
                        "self-puuid".into()
                    } else {
                        format!("other-{slot}")
                    },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn pending(phase: Phase, baseline: Option<&[i64]>) -> Tracker {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        tracker.observe(Phase::Idle, END - 500_000, now);
        tracker.baseline = baseline.map(|ids| Baseline {
            ids: ids.iter().copied().collect(),
            observed_ms: END - 500_000,
        });
        tracker.observe(Phase::Playing, END - 450_000, now);
        tracker.observe(phase, END, now - INTERVAL * 2);
        tracker
    }

    #[derive(Default)]
    struct Fake {
        session: Option<i64>,
        history: HashSet<i64>,
        payloads: HashMap<i64, MatchIngestPayload>,
        details: HashMap<i64, MatchDetailResponse>,
        known: Option<bool>,
        timeline: Option<MatchTimeline>,
        calls: Mutex<Vec<(&'static str, i64)>>,
        uploaded: Mutex<Vec<MatchIngestPayload>>,
        uploaded_by: Mutex<Vec<String>>,
    }

    impl Source for Fake {
        async fn current_id(&self) -> Option<i64> {
            self.calls.lock().unwrap().push(("session", 0));
            self.session
        }

        async fn history(&self, _: &PostgameInput) -> Option<HashSet<i64>> {
            self.calls.lock().unwrap().push(("history", 0));
            Some(self.history.clone())
        }

        async fn payload(&self, _: &PostgameInput, id: i64) -> Option<MatchIngestPayload> {
            self.calls.lock().unwrap().push(("payload", id));
            self.payloads.get(&id).cloned()
        }

        async fn detail(
            &self,
            _: &PostgameInput,
            id: i64,
        ) -> Result<MatchDetailResponse, DetailError> {
            self.calls.lock().unwrap().push(("detail", id));
            self.details.get(&id).cloned().ok_or(DetailError::Missing)
        }

        async fn known(&self, _: &PostgameInput, id: i64) -> Option<bool> {
            self.calls.lock().unwrap().push(("known", id));
            self.known
        }

        async fn enrich_timeline(&self, game: &mut MatchIngestPayload) {
            self.calls.lock().unwrap().push(("timeline", game.game_id));
            game.timeline.clone_from(&self.timeline);
        }

        async fn upload(&self, game: MatchIngestPayload, name: &str) -> Option<IngestResponse> {
            self.calls.lock().unwrap().push(("upload", game.game_id));
            self.uploaded.lock().unwrap().push(game);
            self.uploaded_by.lock().unwrap().push(name.into());
            Some(IngestResponse::default())
        }
    }

    #[test]
    fn startup_and_spectating_do_not_open_a_window() {
        let now = Instant::now();
        for phases in [
            vec![Phase::Ending, Phase::Idle],
            vec![Phase::Idle, Phase::from_str("Spectating"), Phase::Ending],
            vec![Phase::Playing, Phase::from_str(""), Phase::Idle],
        ] {
            let mut tracker = Tracker::default();
            for phase in phases {
                tracker.observe(phase, END, now);
                assert!(tracker.pending.is_none());
            }
        }
    }

    #[test]
    fn window_and_dedupe_survive_repeated_end_phases() {
        let mut tracker = pending(Phase::Ending, Some(&[5]));
        assert!(!tracker.eligible_id(5));
        assert!(tracker.eligible_id(8));
        let deadline = tracker.pending.as_ref().unwrap().deadline;
        let now = deadline - WAIT;
        tracker.observe(Phase::Ending, END + 3000, now + INTERVAL);
        tracker.observe(Phase::Idle, END + 6000, now + INTERVAL * 2);
        tracker.observe(Phase::Ending, END + 9000, now + INTERVAL * 3);
        assert_eq!(tracker.pending.as_ref().unwrap().deadline, deadline);
        assert_eq!(deadline - now, Duration::from_secs(120));
        tracker.game_id = Some(8);
        tracker.finish();
        assert!(!tracker.eligible_id(8));
        assert!(tracker.pending.is_none());
    }

    #[test]
    fn requires_exact_platform_and_id_and_one_self_seat_in_custom_5v5() {
        let tracker = pending(Phase::Ending, None);
        let account = account("EndOfGame", true);
        let valid = game(8, END);
        assert!(tracker.matches(&account, &valid, 8));
        assert!(!tracker.matches(&account, &valid, 9));
        let mut wrong = valid.clone();
        wrong.platform_id = "HN2".into();
        assert!(!tracker.matches(&account, &wrong, 8));
        wrong = valid.clone();
        wrong.game_type = "MATCHED_GAME".into();
        assert!(!tracker.matches(&account, &wrong, 8));
        wrong = valid.clone();
        wrong.participants[0].puuid = "self-PUUID".into();
        assert!(!tracker.matches(&account, &wrong, 8));
        wrong = valid.clone();
        wrong.participants[1].puuid = account.puuid.clone();
        assert!(!tracker.matches(&account, &wrong, 8));
        wrong = valid.clone();
        wrong.participants[5].team_id = 100;
        assert!(!tracker.matches(&account, &wrong, 8));
        wrong = valid.clone();
        wrong.participants[5].participant_id = 1;
        assert!(!tracker.matches(&account, &wrong, 8));
        assert!(!tracker.matches(&account, &game(8, END - 120_001), 8));
    }

    #[tokio::test]
    async fn session_query_returns_other_upload_and_preserves_unrated_and_missing_fields() {
        let account = account("EndOfGame", false);
        let (_tx, rx) = watch::channel(account.clone());
        for status in [RatingStatus::Archived, RatingStatus::Review] {
            let mut detail = MatchDetailResponse {
                match_data: game(8, END),
                ..Default::default()
            };
            detail.decision.status = status;
            detail.match_data.participants[0].capture.kills = FieldQuality::Missing;
            let source = Fake {
                session: Some(8),
                details: [(8, detail.clone())].into(),
                ..Default::default()
            };
            let mut tracker = pending(Phase::Ending, None);
            let got = tracker.poll(&source, &account, &rx).await.unwrap();
            assert_eq!(got, detail);
            assert_eq!(
                got.match_data.participants[0].capture.kills,
                FieldQuality::Missing
            );
            assert!(got.deltas.is_empty());
            assert_eq!(
                *source.calls.lock().unwrap(),
                [("session", 0), ("detail", 8)]
            );
        }
    }

    #[tokio::test]
    async fn affected_report_waits_until_recalculation_marker_is_absent() {
        let account = account("EndOfGame", true);
        let (_tx, rx) = watch::channel(account.clone());
        let mut source = Fake {
            session: Some(8),
            known: Some(false),
            ..Default::default()
        };
        let mut tracker = pending(Phase::Ending, None);
        let detail = MatchDetailResponse {
            match_data: game(8, END),
            ..Default::default()
        };
        for state in ["queued", "running", "retrying", "failed", "idle"] {
            source.details.insert(
                8,
                MatchDetailResponse {
                    auto_recalculation: Some(AutoRecalculation {
                        status: state.into(),
                        ..Default::default()
                    }),
                    ..detail.clone()
                },
            );
            assert!(tracker.poll(&source, &account, &rx).await.is_none());
            assert!(tracker.pending.is_some());
        }
        assert!(source.uploaded.get_mut().unwrap().is_empty());
        source.details.insert(8, detail.clone());
        assert_eq!(tracker.poll(&source, &account, &rx).await, Some(detail));
    }

    #[tokio::test]
    async fn missed_end_phase_uses_new_unique_in_window_history_without_uploading() {
        let account = account("Lobby", false);
        let (_tx, rx) = watch::channel(account.clone());
        let detail = MatchDetailResponse {
            match_data: game(8, END),
            ..Default::default()
        };
        let mut source = Fake {
            history: [3, 7, 8].into(),
            payloads: [(7, game(7, END - 500_001)), (8, game(8, END))].into(),
            details: [(8, detail.clone())].into(),
            ..Default::default()
        };
        let mut tracker = pending(Phase::Idle, Some(&[3]));
        assert_eq!(tracker.poll(&source, &account, &rx).await, Some(detail));
        assert_eq!(tracker.game_id, Some(8));
        assert!(!source.calls.get_mut().unwrap().contains(&("payload", 3)));

        source.history.insert(9);
        source.payloads.insert(9, game(9, END - 1000));
        let mut ambiguous = pending(Phase::Idle, Some(&[3]));
        assert!(ambiguous.poll(&source, &account, &rx).await.is_none());
        assert_eq!(ambiguous.game_id, None);
        let mut without_baseline = pending(Phase::Idle, None);
        assert!(without_baseline
            .poll(&source, &account, &rx)
            .await
            .is_none());
        assert_eq!(without_baseline.game_id, None);
    }

    #[tokio::test]
    async fn only_missing_unknown_game_can_be_uploaded_once() {
        let mut account = account("EndOfGame", true);
        let (tx, rx) = watch::channel(account.clone());
        let mut source = Fake {
            session: Some(8),
            payloads: [(8, game(8, END))].into(),
            known: Some(true),
            ..Default::default()
        };
        let mut tracker = pending(Phase::Ending, None);
        assert!(tracker.poll(&source, &account, &rx).await.is_none());
        assert!(source.uploaded_by.get_mut().unwrap().is_empty());
        assert!(!source.calls.get_mut().unwrap().contains(&("timeline", 8)));

        source.known = Some(false);
        let mut latest = account.clone();
        latest.auto_sync = false;
        tx.send_replace(latest.clone());
        source.calls.get_mut().unwrap().clear();
        assert!(tracker.poll(&source, &account, &rx).await.is_none());
        assert_eq!(*source.calls.get_mut().unwrap(), [("detail", 8)]);

        latest.auto_sync = true;
        latest.platform_id = "hn1".into();
        latest.uploader_name = "更新后的上传者".into();
        tx.send_replace(latest);
        for _ in 0..3 {
            assert!(tracker.poll(&source, &account, &rx).await.is_none());
        }
        assert_eq!(*source.uploaded_by.get_mut().unwrap(), ["更新后的上传者"]);
        assert_eq!(*source.uploaded.get_mut().unwrap(), [game(8, END)]);
        assert_eq!(
            source
                .calls
                .get_mut()
                .unwrap()
                .iter()
                .filter(|&&(call, _)| call == "upload")
                .count(),
            1
        );

        account.platform_id = "HN2".into();
        let mut switched = pending(Phase::Ending, None);
        assert!(switched.poll(&source, &account, &rx).await.is_none());
        assert_eq!(*source.uploaded_by.get_mut().unwrap(), ["更新后的上传者"]);
    }

    #[tokio::test]
    async fn supplements_the_selected_match_before_upload() {
        let account = account("EndOfGame", true);
        let (_tx, rx) = watch::channel(account.clone());
        let mut payload = game(8, END);
        payload.collector_version = COLLECTOR_VERSION;
        payload.game_ended_in_surrender = Some(false);
        let timeline = MatchTimeline {
            end_ms: 450_000,
            ..Default::default()
        };
        let mut source = Fake {
            session: Some(8),
            payloads: [(8, payload.clone())].into(),
            known: Some(false),
            timeline: Some(timeline.clone()),
            ..Default::default()
        };
        let mut tracker = pending(Phase::Ending, None);
        let (uploads, mut uploaded) = mpsc::unbounded_channel();
        assert!(tracker
            .poll_with_uploads(&source, &account, &rx, &uploads)
            .await
            .is_none());
        assert!(matches!(uploaded.try_recv(), Ok(None)));
        assert_eq!(
            *source.calls.get_mut().unwrap(),
            [
                ("session", 0),
                ("detail", 8),
                ("payload", 8),
                ("known", 8),
                ("timeline", 8),
                ("upload", 8)
            ]
        );
        payload.timeline = Some(timeline);
        assert_eq!(*source.uploaded.get_mut().unwrap(), [payload]);
    }

    #[tokio::test]
    async fn skips_optional_timeline_when_upload_window_is_nearly_closed() {
        let account = account("EndOfGame", true);
        let (_tx, rx) = watch::channel(account.clone());
        let mut source = Fake {
            session: Some(8),
            payloads: [(8, game(8, END))].into(),
            known: Some(false),
            ..Default::default()
        };
        let mut tracker = pending(Phase::Ending, None);
        tracker.pending.as_mut().unwrap().deadline = Instant::now() + INTERVAL / 2;
        assert!(tracker.poll(&source, &account, &rx).await.is_none());
        assert!(!source.calls.get_mut().unwrap().contains(&("timeline", 8)));
        assert_eq!(*source.uploaded.get_mut().unwrap(), [game(8, END)]);
    }

    #[tokio::test]
    async fn known_ids_declares_v3_collector_on_the_wire() {
        let app = Router::new().route(
            "/api/v2/matches/known-ids",
            post(|Json(body): Json<serde_json::Value>| async move {
                assert_eq!(
                    body,
                    serde_json::json!({"platformId":"HN1", "gameIds":[8], "collectorVersion":3})
                );
                Json(serde_json::json!({"knownGameIds":[8]}))
            }),
        );
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert_eq!(
            client.known(&account("EndOfGame", true), 8).await,
            Some(true)
        );
        server.abort();
    }

    #[tokio::test]
    async fn worker_is_spawnable_and_exits_on_account_change() {
        let account = account("EndOfGame", false);
        let (tx, rx) = watch::channel(account.clone());
        let (out, mut results) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_with(
            Fake::default(),
            rx,
            out,
            mpsc::unbounded_channel().0,
        ));
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        tx.send_replace(PostgameInput {
            puuid: "new-puuid".into(),
            ..account
        });
        time::timeout(INTERVAL, task).await.unwrap().unwrap();
        assert!(results.recv().await.is_none());
    }

    #[tokio::test]
    async fn worker_emits_once_after_playing_even_if_end_phase_is_skipped() {
        let playing = account("InProgress", false);
        let (tx, rx) = watch::channel(playing.clone());
        let (out, mut reports) = mpsc::unbounded_channel();
        let detail = MatchDetailResponse {
            match_data: game(8, chrono::Utc::now().timestamp_millis() + 1_000),
            ..Default::default()
        };
        let task = tokio::spawn(run_with(
            Fake {
                session: Some(8),
                details: [(8, detail.clone())].into(),
                ..Default::default()
            },
            rx,
            out,
            mpsc::unbounded_channel().0,
        ));
        time::sleep(Duration::from_millis(20)).await;
        tx.send_replace(PostgameInput::default());
        tokio::task::yield_now().await;
        assert!(reports.try_recv().is_err());
        tx.send_replace(PostgameInput {
            phase: "Lobby".into(),
            ..playing.clone()
        });
        assert_eq!(
            time::timeout(INTERVAL, reports.recv()).await.unwrap(),
            Some(detail)
        );
        tx.send_replace(PostgameInput {
            phase: "EndOfGame".into(),
            ..playing
        });
        drop(tx);
        task.await.unwrap();
        assert!(reports.recv().await.is_none());
    }
}
