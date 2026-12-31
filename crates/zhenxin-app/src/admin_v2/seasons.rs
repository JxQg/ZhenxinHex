//! 赛季管理只显示服务端结果；客户端只校验操作范围和时间输入。

use super::{candidate_reply, get, parent, rating_body, ApiError, Reply, ServerClient, API};
use chrono::{DateTime, FixedOffset, NaiveDateTime, Timelike, Utc};
use reqwest::Method;
use serde_json::Value;
use zhenxin_core::{
    is_v3, RatingAlgorithm, RatingRun, RosterResponse, Season, SeasonProjection, SeasonSummary,
};

const BEIJING_OFFSET_SECS: i32 = 8 * 60 * 60;
pub(crate) const TIME_FORMAT: &str = "YYYY-MM-DD HH:MM，可加秒（:SS）或秒和毫秒（:SS.mmm）";

fn beijing() -> FixedOffset {
    FixedOffset::east_opt(BEIJING_OFFSET_SECS).expect("北京时间偏移量有效")
}

pub(crate) fn beijing_time(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).map_or_else(
        || "无效时间".into(),
        |time| {
            let format = if ms % 1000 == 0 {
                "%Y-%m-%d %H:%M:%S"
            } else {
                "%Y-%m-%d %H:%M:%S%.3f"
            };
            time.with_timezone(&beijing()).format(format).to_string()
        },
    )
}

fn parse_time(raw: &str, label: &str) -> Result<i64, String> {
    let raw = raw.trim();
    let format = match raw.len() {
        16 => "%Y-%m-%d %H:%M",
        19 => "%Y-%m-%d %H:%M:%S",
        23 => "%Y-%m-%d %H:%M:%S%.3f",
        _ => "",
    };
    NaiveDateTime::parse_from_str(raw, format)
        .ok()
        .filter(|date| date.format(format).to_string() == raw)
        .filter(|date| date.nanosecond() < 1_000_000_000)
        .and_then(|date| date.and_local_timezone(beijing()).single())
        .map(|date| date.timestamp_millis())
        .ok_or_else(|| format!("{label}无效。请输入北京时间（UTC+8），格式：{TIME_FORMAT}"))
}

pub(super) fn read_start(raw: &str) -> Result<i64, String> {
    parse_time(raw, "S1 开始时间")
}

pub(super) fn read_end(raw: &str) -> Result<Option<i64>, String> {
    if raw.trim().is_empty() {
        Ok(None)
    } else {
        parse_time(raw, "计划结束时间").map(Some)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeasonTarget {
    pub run_id: String,
    pub season_id: Option<i64>,
}

impl SeasonTarget {
    fn from_roster(roster: &RosterResponse) -> Self {
        Self {
            run_id: roster.run_id.clone(),
            season_id: roster.seasons.last().map(|summary| summary.season.id),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum SeasonData {
    #[default]
    Unknown,
    Unsupported,
    Available {
        target: SeasonTarget,
        seasons: Vec<SeasonSummary>,
        v3: bool,
    },
}

impl SeasonData {
    pub(crate) fn current(&self) -> Option<&Season> {
        match self {
            Self::Available { seasons, .. } => seasons.last().map(|item| &item.season),
            _ => None,
        }
    }

    pub(crate) fn target(&self) -> Option<&SeasonTarget> {
        match self {
            Self::Available { target, .. } => Some(target),
            _ => None,
        }
    }

    pub(crate) fn setup_allowed(&self, now: i64) -> bool {
        matches!(self, Self::Available { .. })
            && self
                .current()
                .is_none_or(|s| s.id == 0 && s.end_ms.is_some_and(|start| start > now))
    }

    pub(crate) fn uses_v3(&self) -> bool {
        matches!(self, Self::Available { v3: true, .. })
    }

    pub(crate) fn running(&self, now: i64) -> Option<&Season> {
        self.current().filter(|season| {
            season.id > 0 && season.start_ms < now && season.end_ms.is_none_or(|end| end > now)
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Projection {
    pub target: SeasonTarget,
    pub players: Vec<SeasonProjection>,
}

#[derive(Clone, Debug)]
pub(crate) enum SeasonChange {
    Preview {
        target: SeasonTarget,
        start: i64,
        end: Option<i64>,
    },
    Schedule {
        target: SeasonTarget,
        end: Option<i64>,
    },
    End(SeasonTarget),
}

impl SeasonChange {
    pub(crate) fn target(&self) -> &SeasonTarget {
        match self {
            Self::Preview { target, .. } | Self::Schedule { target, .. } | Self::End(target) => {
                target
            }
        }
    }

    pub(super) fn validate(
        &self,
        data: &SeasonData,
        projection: Option<&Projection>,
        now: i64,
    ) -> Result<(), String> {
        if data.target() != Some(self.target()) {
            return Err("赛季或正式批次已变更，请刷新赛季数据后重试".into());
        }
        if !data.uses_v3() {
            return Err("请先试算并发布 V3 第五版，再管理赛季".into());
        }
        match *self {
            Self::Preview { start, end, .. } => {
                if !data.setup_allowed(now) {
                    return Err("只有未启用赛季或 S1 尚未开始时才能设置 S1".into());
                }
                if start <= 0 {
                    return Err("S1 开始时间必须晚于北京时间 1970-01-01 08:00:00".into());
                }
                if end.is_some_and(|end| end <= start || end <= now) {
                    return Err("S1 的计划结束时间必须晚于开始时间和当前时间".into());
                }
            }
            Self::Schedule { end, .. } => {
                let season = data
                    .running(now)
                    .ok_or("当前没有可调整的正式赛季，请刷新")?;
                if end.is_some_and(|end| end <= now || end <= season.start_ms) {
                    return Err("计划结束时间必须晚于当前时间和赛季开始时间".into());
                }
                if end.is_none() && season.end_ms.is_none() {
                    return Err("当前没有可取消的计划结束时间".into());
                }
                if end == season.end_ms {
                    return Err("计划结束时间未变更".into());
                }
            }
            Self::End(_) => {
                if data.running(now).is_none()
                    || !projection.is_some_and(|p| &p.target == self.target())
                {
                    return Err("请先获取当前赛季及正式批次的结算预览".into());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn label(&self) -> String {
        let end_text = |end: Option<i64>| end.map_or_else(|| "未安排".into(), beijing_time);
        let season = || self.target().season_id.unwrap_or_default();
        match *self {
            Self::Preview { start, end, .. } => format!(
                "试算 S1 计划：{} 开始 · 计划结束：{}（北京时间 UTC+8）",
                beijing_time(start),
                end_text(end)
            ),
            Self::Schedule { end: Some(end), .. } => format!(
                "将 S{} 的计划结束时间设为 {}（北京时间 UTC+8）",
                season(),
                beijing_time(end)
            ),
            Self::Schedule { end: None, .. } => format!("取消 S{} 的计划结束时间", season()),
            Self::End(_) => format!("立即结束 S{} 并开设下一赛季", season()),
        }
    }

    fn body(&self, reason: &str) -> Value {
        let mut body = rating_body(reason, None, true);
        body["runId"] = serde_json::json!(self.target().run_id);
        match *self {
            Self::Preview { start, end, .. } => {
                body["startMs"] = start.into();
                body["endMs"] = serde_json::json!(end);
            }
            Self::Schedule { end, .. } => body["endMs"] = serde_json::json!(end),
            Self::End(_) => {}
        }
        body
    }
}

fn missing_season_endpoint(err: &ApiError) -> bool {
    err.status == Some(404) && err.code.is_none()
}

pub(super) async fn list(client: &ServerClient) -> Result<SeasonData, ApiError> {
    let seasons: Vec<SeasonSummary> = match client
        .request_json::<_, ()>(Method::GET, "/api/v2/seasons", None, true)
        .await
    {
        Ok(seasons) => seasons,
        Err(err) if missing_season_endpoint(&err) => {
            return if client.get_roster().await?.seasons.is_empty() {
                Ok(SeasonData::Unsupported)
            } else {
                Err(err)
            };
        }
        Err(err) => return Err(err),
    };
    let roster = client.get_roster().await?;
    let target = SeasonTarget::from_roster(&roster);
    if target.season_id != roster.season_id
        || !seasons
            .iter()
            .map(|s| &s.season)
            .eq(roster.seasons.iter().map(|s| &s.season))
    {
        return Err(ApiError::other("赛季计划已变更，请刷新后核对"));
    }
    Ok(SeasonData::Available {
        target,
        v3: is_v3(&roster.rule_version),
        // 以同一正式批次返回的计数为准，避免从列表展示已经过时的计数。
        seasons: roster.seasons,
    })
}

async fn check_publication(client: &ServerClient, target: &SeasonTarget) -> Result<(), ApiError> {
    let roster = client.get_roster().await?;
    if &SeasonTarget::from_roster(&roster) != target || roster.season_id != target.season_id {
        return Err(ApiError::other(
            "赛季或正式批次已变更，请刷新赛季数据后重试",
        ));
    }
    Ok(())
}

fn season_path(target: &SeasonTarget, action: &str) -> Result<String, ApiError> {
    let id = target
        .season_id
        .filter(|id| *id > 0)
        .ok_or_else(|| ApiError::other("此操作只适用于当前正式赛季"))?;
    Ok(format!("seasons/{id}/{action}"))
}

pub(super) async fn projection(
    client: &ServerClient,
    target: SeasonTarget,
) -> Result<Projection, ApiError> {
    let path = season_path(&target, "projection")?;
    check_publication(client, &target).await?;
    let players = get(client, &path).await?;
    // 预览响应不回传 runId；确认它不是在请求期间切换后的另一个批次。
    check_publication(client, &target).await?;
    Ok(Projection { target, players })
}

pub(super) async fn submit(
    client: &ServerClient,
    change: SeasonChange,
    reason: &str,
) -> Result<Reply, ApiError> {
    let target = change.target();
    let base = &target.run_id;
    let (method, endpoint) = match &change {
        SeasonChange::Preview { .. } => (Method::POST, "seasons/preview".into()),
        SeasonChange::Schedule { .. } => (Method::PATCH, season_path(target, "schedule")?),
        SeasonChange::End(_) => {
            // 投影后可能已自动发布新批次。先拦截已失效的确认，POST 仍携带 runId 供服务端原子校验。
            check_publication(client, target).await?;
            (Method::POST, season_path(target, "end")?)
        }
    };
    let run: RatingRun = client
        .request_json(
            method,
            &format!("{API}/{endpoint}"),
            Some(&change.body(reason)),
            true,
        )
        .await?;
    if parent(&run) != Some(base.as_str()) {
        return Err(ApiError::other("赛季操作返回的前序批次不一致，请刷新核实"));
    }
    if matches!(change, SeasonChange::Preview { .. }) {
        if run.status != "ready" {
            return Err(ApiError::other(
                "未确认可预览的赛季候选，请刷新批次列表核实",
            ));
        }
        candidate_reply(run, Some(base), Some(RatingAlgorithm::V3))
    } else {
        if run.id.is_empty()
            || !run.active
            || run.status != "published"
            || !is_v3(&run.rule_version)
        {
            return Err(ApiError::other("未确认赛季发布结果，请刷新核实"));
        }
        Ok(Reply::Published(Box::new(run)))
    }
}

pub(super) fn now() -> i64 {
    Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(id: Option<i64>, end_ms: Option<i64>) -> SeasonData {
        SeasonData::Available {
            target: SeasonTarget {
                run_id: "official".into(),
                season_id: id,
            },
            seasons: id
                .into_iter()
                .map(|id| SeasonSummary {
                    season: Season {
                        id,
                        start_ms: if id == 0 { 0 } else { 10 },
                        end_ms,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            v3: true,
        }
    }

    #[test]
    fn season_time_is_fixed_to_beijing_and_preserves_milliseconds() {
        assert_eq!(read_start(" 1970-01-01 08:00 "), Ok(0));
        assert_eq!(read_start("1970-01-01 08:00:01.234"), Ok(1234));
        let leap_day = "2028-02-29 19:30:00.001";
        assert_eq!(beijing_time(read_start(leap_day).unwrap()), leap_day);
        assert_eq!(read_end(" "), Ok(None));
        assert_eq!(
            read_end("2026-01-01 00:00"),
            read_start("2026-01-01 00:00").map(Some)
        );
        for bad in [
            "",
            "2026-02-29 19:30",
            "2028-02-29 24:00",
            "2028-02-29 19:30:60",
            "2028-02-29 19:30+08:00",
            "2028-2-29 19:30",
            "2028-02-29T19:30",
            "2028-02-29 19:30:00.1",
        ] {
            assert!(read_start(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn s1_can_be_backdated_or_planned_but_start_locks_at_boundary() {
        let disabled = data(None, None);
        let waiting = data(Some(0), Some(40));
        let trial = |data: &SeasonData, start, end| SeasonChange::Preview {
            target: data.target().unwrap().clone(),
            start,
            end,
        };
        for data in [&disabled, &waiting] {
            assert!(trial(data, 10, None).validate(data, None, 20).is_ok());
            assert!(trial(data, 30, Some(40)).validate(data, None, 20).is_ok());
            assert!(trial(data, 30, Some(30)).validate(data, None, 20).is_err());
            assert!(trial(data, 10, Some(20)).validate(data, None, 20).is_err());
            assert!(trial(data, 0, None).validate(data, None, 20).is_err());
        }
        assert!(trial(&waiting, 50, None)
            .validate(&waiting, None, 40)
            .is_err());
        assert!(trial(&disabled, 50, None)
            .validate(&SeasonData::Unsupported, None, 20)
            .is_err());
        let active = data(Some(1), None);
        assert!(trial(&active, 50, None)
            .validate(&active, None, 20)
            .is_err());
    }

    #[test]
    fn season_close_requires_a_fresh_matching_projection_and_open_season() {
        let current = data(Some(2), Some(30));
        let target = current.target().unwrap().clone();
        let end = SeasonChange::End(target.clone());
        let mut projection = Projection {
            target,
            players: vec![],
        };
        assert!(end.validate(&current, None, 20).is_err());
        assert!(end.validate(&current, Some(&projection), 20).is_ok());
        assert!(end.validate(&current, Some(&projection), 30).is_err());
        assert!(end
            .validate(&data(Some(3), None), Some(&projection), 20)
            .is_err());
        projection.target.season_id = Some(1);
        assert!(end.validate(&current, Some(&projection), 20).is_err());
        projection.target.season_id = Some(2);
        projection.target.run_id = "prior-official".into();
        assert!(end.validate(&current, Some(&projection), 20).is_err());
    }

    #[test]
    fn season_schedule_is_future_and_cancellation_serializes_null() {
        let current = data(Some(1), Some(40));
        let schedule = |end| SeasonChange::Schedule {
            target: current.target().unwrap().clone(),
            end,
        };
        assert!(schedule(Some(50)).validate(&current, None, 25).is_ok());
        assert!(schedule(Some(25)).validate(&current, None, 25).is_err());
        assert!(schedule(Some(40)).validate(&current, None, 25).is_err());
        assert!(schedule(None).validate(&current, None, 25).is_ok());
        assert!(schedule(None)
            .validate(&data(Some(1), None), None, 25)
            .is_err());
        assert_eq!(
            schedule(None).body("取消"),
            json!({
                "endMs": null, "runId": "official", "reason": "取消", "ratingProtocol": 3, "seasonProtocol": 1
            })
        );
    }

    #[tokio::test]
    async fn season_end_never_posts_after_official_run_changes() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        let advanced = Arc::new(AtomicBool::new(false));
        let posted = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route("/api/v2/roster", get({
                let advanced = advanced.clone();
                move || async move {
                    let run_id = if advanced.load(Ordering::Relaxed) { "new-official" } else { "official" };
                    Json(RosterResponse {
                        api_version: zhenxin_core::API_VERSION,
                        run_id: run_id.into(),
                        rule_version: "rating-v3.0".into(),
                        season_id: Some(1),
                        seasons: vec![SeasonSummary { season: Season { id: 1, ..Default::default() }, ..Default::default() }],
                        ..Default::default()
                    })
                }
            }))
            .route("/api/v2/admin/seasons/1/projection", get(|| async {
                Json(json!([{"displayName": "测试玩家", "finalScore": 1600, "openingScore": 1550, "games": 10, "rank": 1}]))
            }))
            .route("/api/v2/admin/seasons/1/end", post({
                let posted = posted.clone();
                move |Json(value): Json<Value>| async move {
                    assert_eq!(value, json!({"reason": "换季", "runId": "official", "ratingProtocol": 3, "seasonProtocol": 1}));
                    posted.store(true, Ordering::Relaxed);
                    Json(RatingRun {
                        id: "new-official".into(), parent_id: Some("official".into()), active: true,
                        status: "published".into(), rule_version: "rating-v3.0".into(), ..Default::default()
                    })
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let target = SeasonTarget {
            run_id: "official".into(),
            season_id: Some(1),
        };
        let p = projection(&client, target.clone()).await.unwrap();
        assert_eq!(p.players[0].opening_score, 1550);
        assert!(!posted.load(Ordering::Relaxed));

        advanced.store(true, Ordering::Relaxed);
        let end = SeasonChange::End(target);
        assert!(submit(&client, end.clone(), "换季").await.is_err());
        assert!(!posted.load(Ordering::Relaxed));

        advanced.store(false, Ordering::Relaxed);
        assert!(matches!(submit(&client, end, "换季").await, Ok(Reply::Published(r)) if r.active));
        assert!(posted.load(Ordering::Relaxed));
        server.abort();
    }

    #[test]
    fn season_compatibility_only_handles_unclassified_route_not_found() {
        let err = |status, code: Option<&str>| ApiError {
            status,
            code: code.map(str::to_owned),
            ..ApiError::other("测试错误")
        };
        assert!(missing_season_endpoint(&err(Some(404), None)));
        assert!(!missing_season_endpoint(&err(
            Some(404),
            Some("SEASON_NOT_FOUND")
        )));
        for status in [None, Some(401), Some(403), Some(409), Some(500)] {
            assert!(!missing_season_endpoint(&err(status, None)));
        }
    }
}
