//! 每个试算只读一份确定的输入。正式查询只读 active_run_id 对应的快照。
use crate::{
    db::{self, active, now, rows},
    error::{ApiError, Result},
    legacy_v1, lobby, recalculation,
    scoring::{self, GameInput, GameResult, ReplayOutput},
    seasons, stats,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use zhenxin_core::*;

mod season_storage;

pub const LEGACY: &str = "rating-v1";
pub(crate) type GameKey = (String, i64);

#[derive(Debug, Serialize, Deserialize)]
pub enum Change {
    Profile(String),
    History(GameKey),
    Decision(GameKey, Option<bool>),
    // 仅关闭管理员提交决定时已看到的冲突；以后补传的冲突需重新审核。
    ConflictReview(GameKey, Option<i64>),
    Identity(GameKey, i32, Option<String>),
    Revision(GameKey, i64),
    Rules(ScoringConfig),
}

impl Change {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Profile(id) => format!("profile:{id}"),
            Self::History((p, g)) => format!("history:{p}:{g}"),
            Self::Decision((p, g), _) => format!("decision:{p}:{g}"),
            Self::ConflictReview((p, g), _) => format!("conflict:{p}:{g}"),
            Self::Identity((p, g), slot, _) => format!("identity:{p}:{g}:{slot}"),
            Self::Revision((p, g), _) => format!("revision:{p}:{g}"),
            Self::Rules(_) => "rules".into(),
        }
    }
}

pub fn bump(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE rating_publications SET input_revision=input_revision+1",
        [],
    )?;
    db.execute(
        "UPDATE rating_runs SET status='stale' WHERE status IN ('ready','queued','running')",
        [],
    )?;
    Ok(())
}

pub fn check_reason(reason: &str) -> Result<()> {
    if reason.trim().is_empty() || reason.chars().count() > 500 {
        return Err(ApiError::Bad("请填写 1～500 字的操作原因".into()));
    }
    Ok(())
}

pub fn stage(db: &Connection, change: Change, role: &str, reason: &str) -> Result<()> {
    check_reason(reason)?;
    let key = change.key();
    db.execute("INSERT INTO rating_change_sets(change_key,change_json,created_at,reason) VALUES(?1,?2,?3,?4)
        ON CONFLICT(change_key) WHERE published_run IS NULL DO UPDATE SET change_json=excluded.change_json,created_at=excluded.created_at,reason=excluded.reason",
        params![key,serde_json::to_string(&change)?,now(),reason])?;
    db::audit(db, role, &key, reason)?;
    bump(db)
}

pub fn pending(db: &Connection) -> Result<Vec<Change>> {
    pending_for(db, "1")
}

/// 自动结算在 SQL 层隔离草稿；未授权的 History 只用于排除仍未确认的首报。
fn pending_for(db: &Connection, filter: &'static str) -> Result<Vec<Change>> {
    rows(
        db,
        &format!("SELECT change_json FROM rating_change_sets WHERE published_run IS NULL AND ({filter}) ORDER BY id"),
        [],
        |r| r.get::<_, String>(0),
    )?
    .into_iter()
    .map(|s| Ok(serde_json::from_str(&s)?))
    .collect()
}

pub(crate) fn pending_revisions(db: &Connection) -> Result<Vec<Change>> {
    pending_for(db, "change_key GLOB 'revision:*'")
}

pub fn pending_profile(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM rating_change_sets WHERE change_key=?1 AND published_run IS NULL)",[format!("profile:{id}")],|r|r.get(0))?)
}

pub fn rule_id(db: &Connection, cfg: &ScoringConfig) -> Result<String> {
    cfg.validate().map_err(ApiError::Bad)?;
    let family = cfg.algorithm.family();
    let pattern = format!("{family}.%");
    let json = serde_json::to_string(cfg)?;
    if let Some(id) = db
        .query_row(
            "SELECT id FROM rating_rule_versions WHERE config_json=?1 AND (id=?2 OR id LIKE ?3)",
            params![json, family, pattern],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    let index: i64 = db.query_row(
        "SELECT count(*) FROM rating_rule_versions WHERE id=?1 OR id LIKE ?2",
        [family, &pattern],
        |r| r.get(0),
    )?;
    let id = format!("{family}.{index}");
    db.execute(
        "INSERT INTO rating_rule_versions VALUES(?1,?2,?3)",
        params![id, json, now()],
    )?;
    Ok(id)
}

pub fn candidate_config(db: &Connection) -> Result<ScoringConfig> {
    let mut config = db::scoring(db)?;
    if active(db)?.rule == LEGACY {
        // V1 perfWeight 是乘数上限，不是 V2 的个人信号权重。
        config.min_roster_matches = 6;
        config.min_duration_secs = config.min_duration_secs.max(420);
        config.perf_weight = ScoringConfig::default().perf_weight;
    }
    for change in pending(db)? {
        if let Change::Rules(c) = change {
            config = c;
        }
    }
    Ok(config)
}

pub struct Snapshot {
    pub profiles: Vec<PlayerProfile>,
    pub games: Vec<GameInput>,
    pub config: ScoringConfig,
    pub accounts: HashMap<String, String>,
    pub seasons: Vec<Season>,
    revisions: HashMap<GameKey, i64>,
    registration_claims: Vec<(String, GameKey)>,
    held: HashSet<GameKey>,
}

impl Snapshot {
    pub fn compute(&self) -> ReplayOutput {
        let ids = self
            .profiles
            .iter()
            .map(|p| p.id.clone())
            .collect::<Vec<_>>();
        // 有争议且尚未计分的战报不能因名单转正意外计分。临时排除仅供计算，
        // 不把它写成管理员排除，保留后续核对入口和原始身份。
        let mut guarded;
        let games = if self.held.is_empty() {
            &self.games
        } else {
            guarded = self.games.clone();
            for input in &mut guarded {
                if self
                    .held
                    .contains(&(input.game.platform_id.clone(), input.game.game_id))
                {
                    input.manual = Some(false);
                }
            }
            &guarded
        };
        let mut output =
            scoring::replay_seasons(games, &self.accounts, &ids, &self.config, &self.seasons);
        if !self.held.is_empty() {
            for result in &mut output.games {
                if self
                    .held
                    .contains(&(result.platform_id.clone(), result.game_id))
                {
                    result.decision.status = RatingStatus::Review;
                    result.decision.reason_codes = vec!["INGEST_CONFLICT".into()];
                }
            }
        }
        output
    }
}

/// 自动发布只能看到已批准身份。管理员试算才读取编辑区的所有待审改动。
pub fn snapshot(
    db: &Connection,
    config: ScoringConfig,
    include_pending: bool,
    restore: Option<&str>,
) -> Result<Snapshot> {
    snapshot_with_selection(db, config, include_pending, restore, None)
}

pub(crate) fn automatic_snapshot(
    db: &Connection,
    selection: &recalculation::Selection,
) -> Result<Snapshot> {
    snapshot_with_selection(db, db::scoring(db)?, false, None, Some(selection))
}

fn snapshot_with_selection(
    db: &Connection,
    config: ScoringConfig,
    include_pending: bool,
    restore: Option<&str>,
    selection: Option<&recalculation::Selection>,
) -> Result<Snapshot> {
    let current = active(db)?;
    let mut seasons = seasons::load(db, &current.id)?;
    if let Some(season) = seasons.last_mut() {
        season.min_duration_secs = config.min_duration_secs;
    }
    let mut profiles = match (restore, include_pending, selection) {
        (Some(run), _, _) => db::profiles(db, run)?,
        (None, true, _) => db::editable_profiles(db)?,
        (None, false, Some(selected)) => {
            recalculation::profiles::automatic_profiles(db, &current.id, &selected.profiles)?
        }
        // 自动结算直接使用生效快照，不能通过合并草稿来猜测已审批的归属。
        _ => db::profiles(db, &current.id)?,
    };
    let mut excluded = HashSet::new();
    let mut revisions = HashMap::new();
    let mut decisions = HashMap::new();
    let mut conflicts: HashMap<GameKey,(i64,bool)> = rows(
        db,
        "SELECT c.platform_id,c.game_id,max(c.id),coalesce(d.rated,0) FROM ingest_conflicts c
         LEFT JOIN match_decisions d ON d.run_id=?1 AND d.platform_id=c.platform_id AND d.game_id=c.game_id
         WHERE c.resolved_at IS NULL GROUP BY c.platform_id,c.game_id",
        [&current.id],
        |r| Ok(((r.get(0)?,r.get(1)?),(r.get(2)?,r.get(3)?))),
    )?.into_iter().collect();
    let disputed: HashSet<_> = conflicts.keys().cloned().collect();
    let mut held = HashSet::new();
    let mut overrides = HashMap::<GameKey, HashMap<i32, String>>::new();
    for (key, slot, subject) in rows(
        db,
        "SELECT platform_id,game_id,participant_id,subject_id FROM match_identity_overrides",
        [],
        |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?, r.get(3)?)),
    )? {
        overrides.entry(key).or_default().insert(slot, subject);
    }
    let changes = if include_pending {
        pending(db)?
    } else if selection.is_some() {
        pending_for(
            db,
            "change_key GLOB 'history:*' OR id IN (SELECT id FROM automatic_changes)",
        )?
    } else {
        pending_for(db, "change_key GLOB 'history:*'")?
    };
    for change in changes {
        let approved = include_pending || selection.is_some_and(|s| s.keys.contains(&change.key()));
        match change {
            Change::History(key) if !approved => {
                excluded.insert(key);
            }
            Change::Revision(key, id) if approved && !disputed.contains(&key) => {
                revisions.insert(key, id);
            }
            Change::Decision(key, val) if approved => {
                decisions.insert(key, val);
            }
            Change::ConflictReview(key, Some(last)) if approved => {
                if conflicts.get(&key).is_some_and(|(max, _)| *max <= last) {
                    conflicts.remove(&key);
                }
            }
            Change::Identity(key, slot, id) if include_pending => {
                let map = overrides.entry(key).or_default();
                if let Some(id) = id {
                    map.insert(slot, id);
                } else {
                    map.remove(&slot);
                }
            }
            _ => {}
        }
    }
    profiles.sort_by(|a, b| a.id.cmp(&b.id));
    let mut accounts = HashMap::new();
    for p in &profiles {
        for a in &p.accounts {
            if accounts.insert(a.puuid.clone(), p.id.clone()).is_some() {
                return Err(ApiError::Conflict);
            }
        }
    }
    let mut games = Vec::new();
    let mut registration_claims = Vec::new();
    let mut claimed = HashSet::new();
    let ids = profiles.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    let mut stmt=db.prepare("SELECT m.platform_id,m.game_id,m.manual_override,r.id,r.payload_json,l.id IS NOT NULL
        FROM matches m JOIN match_revisions r ON m.platform_id=r.platform_id AND m.game_id=r.game_id AND r.active=1
        LEFT JOIN lobby_registrations l ON l.platform_id=m.platform_id AND l.game_id=m.game_id AND l.state='matched'
        ORDER BY m.game_creation_ms,m.game_id,m.platform_id")?;
    let mut it = stmt.query([])?;
    while let Some(row) = it.next()? {
        let key: GameKey = (row.get(0)?, row.get(1)?);
        if excluded.contains(&key) {
            continue;
        }
        let current: i64 = row.get(3)?;
        let mut manual = decisions.remove(&key).unwrap_or(row.get(2)?);
        let mut slots = overrides.remove(&key).unwrap_or_default();
        if let Some(run) = restore {
            let (old,assigned):(Option<bool>,String)=db.query_row("SELECT manual_override,overrides_json FROM match_decisions WHERE run_id=?1 AND platform_id=?2 AND game_id=?3",params![run,key.0,key.1],|r|Ok((r.get(0)?,r.get(1)?)))?;
            manual = old;
            slots = serde_json::from_str(&assigned)?;
        }
        let revision = *revisions.entry(key.clone()).or_insert(current);
        let json: String = if revision == current {
            row.get(4)?
        } else {
            db.query_row("SELECT payload_json FROM match_revisions WHERE id=?1 AND platform_id=?2 AND game_id=?3",params![revision,key.0,key.1],|r|r.get(0))?
        };
        let game: MatchIngestPayload = serde_json::from_str(&json)?;
        if game.platform_id != key.0 || game.game_id != key.1 {
            return Err(ApiError::Bad("战报与索引不一致".into()));
        }
        // 暂存访客归入名单后，曾经指向该访客的单局更正也指向同一人。
        for id in slots.values_mut() {
            if let Some(player) = id.strip_prefix("guest:").and_then(|p| accounts.get(p)) {
                *id = player.clone();
            }
        }
        let mut input = GameInput {
            game,
            manual,
            registered: row.get(5)?,
            overrides: slots,
        };
        if input.manual != Some(false) && conflicts.get(&key).is_some_and(|(_, rated)| !rated) {
            let mut rule = config.clone();
            let season = season_for(&seasons, input.game.estimated_end_ms());
            if let Some(s) = seasons.iter().find(|s| s.id == season) {
                rule.min_duration_secs = s.min_duration_secs;
            }
            if scoring::inspect(&input, &accounts, &ids, &rule).status != RatingStatus::Archived {
                held.insert(key.clone());
            }
        }
        // 修订补齐硬条件后可命中登记，但直到发布才消耗该登记。
        let claim = include_pending || selection.is_some_and(|s| s.games.contains(&key));
        if claim
            && !conflicts.contains_key(&key)
            && !input.registered
            && input.manual != Some(false)
        {
            let season = season_for(&seasons, input.game.estimated_end_ms());
            if seasons.is_empty() || season != 0 {
                let mut rule = config.clone();
                if let Some(season) = seasons.iter().find(|s| s.id == season) {
                    rule.min_duration_secs = season.min_duration_secs;
                }
                let decision = scoring::inspect(&input, &accounts, &ids, &rule);
                if decision.status == RatingStatus::Rated
                    || decision
                        .reason_codes
                        .iter()
                        .any(|c| c == "INSUFFICIENT_ROSTER")
                {
                    let candidates = lobby::registration_candidates(db, &input.game)?;
                    if let [id] = candidates.as_slice() {
                        if claimed.insert(id.clone()) {
                            registration_claims.push((id.clone(), key.clone()));
                            input.registered = true;
                        }
                    }
                }
            }
        }
        games.push(input);
    }
    Ok(Snapshot {
        profiles,
        games,
        accounts,
        config,
        seasons,
        revisions,
        registration_claims,
        held,
    })
}

/// 只有首次启动从 V1 表建立一份只读基线。升级不触发 V2 自动换榜。
pub fn bootstrap(db: &Connection) -> Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM rating_publications)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    db.execute("INSERT INTO roster_people SELECT * FROM players", [])?;
    db.execute(
        "INSERT INTO roster_accounts SELECT * FROM player_accounts",
        [],
    )?;
    db.execute("INSERT INTO match_revisions(platform_id,game_id,payload_json,created_at,active) SELECT platform_id,game_id,raw_detail_json,created_at,1 FROM matches",[])?;
    let legacy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM matches) OR EXISTS(SELECT 1 FROM players)",
        [],
        |r| r.get(0),
    )?;
    let cfg = if legacy {
        let raw: Option<String> = db
            .query_row(
                "SELECT value_json FROM server_settings WHERE key='scoring'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str::<ScoringConfig>(&s))
            .transpose()?
            .unwrap_or_default()
    } else {
        ScoringConfig::default()
    };
    let version = if legacy {
        db.execute(
            "INSERT INTO rating_rule_versions VALUES(?1,?2,?3)",
            params![LEGACY, serde_json::to_string(&cfg)?, now()],
        )?;
        LEGACY.to_owned()
    } else {
        rule_id(db, &cfg)?
    };
    let id = uuid::Uuid::new_v4().to_string();
    db.execute("INSERT INTO rating_runs(id,rule_version,input_revision,created_at,finished_at,status,kind,reason) VALUES(?1,?2,0,?3,?3,'published','bootstrap',?4)",params![id,version,now(),if legacy{"V1 历史快照"}else{"初始化 V2"}])?;
    db.execute(
        "INSERT INTO rating_publications(singleton,active_run_id,updated_at) VALUES(1,?1,?2)",
        params![id, if legacy { now() } else { 0 }],
    )?;
    if legacy {
        // 初始化时还没有已发布名单。只从迁移的 V1 数据建立基线。
        let input = snapshot(db, cfg, true, None)?;
        let output = legacy_snapshot(db, &input)?;
        store(db, &id, &input, &output, true)?;
    }
    Ok(())
}

fn legacy_snapshot(db: &Connection, input: &Snapshot) -> Result<ReplayOutput> {
    let mut output = ReplayOutput::default();
    for p in &input.profiles {
        let rating=db.query_row("SELECT mu,sigma,display_score,games_count,wins,losses,last_delta FROM player_ratings WHERE player_id=?1",[&p.id],|r| {
            let games_count=db::read_count(r,3)?;
            Ok(PlayerRating{mu:r.get(0)?,sigma:r.get(1)?,display_score:r.get(2)?,games_count,wins:db::read_count(r,4)?,losses:db::read_count(r,5)?,last_delta:r.get(6)?,confidence:legacy_v1::confidence_of(games_count),..Default::default()})
        }).optional()?.unwrap_or_else(||scoring::initial(&input.config));
        output.ratings.insert(p.id.clone(), rating);
    }
    let mut ranked = input
        .profiles
        .iter()
        .filter(|p| output.ratings[&p.id].games_count >= 10)
        .collect::<Vec<_>>();
    ranked.sort_by_key(|p| {
        (
            std::cmp::Reverse(output.ratings[&p.id].display_score),
            std::cmp::Reverse(output.ratings[&p.id].games_count),
            &p.display_name,
        )
    });
    for (i, p) in ranked.iter().enumerate() {
        output.ratings.get_mut(&p.id).unwrap().rank = Some(i + 1);
    }
    for source in &input.games {
        let g = &source.game;
        let rated: bool = db.query_row(
            "SELECT is_valid_custom FROM matches WHERE platform_id=?1 AND game_id=?2",
            params![g.platform_id, g.game_id],
            |r| r.get(0),
        )?;
        let mut deltas = Vec::new();
        let mut count = [0, 0];
        for seat in &g.participants {
            let Some(id) = input.accounts.get(&seat.puuid) else {
                continue;
            };
            count[usize::from(seat.team_id == 200)] += 1;
            let row=db.query_row("SELECT score_before,score_after,delta FROM match_rating_deltas WHERE platform_id=?1 AND game_id=?2 AND player_id=?3",params![g.platform_id,g.game_id,id],|r|Ok(ParticipantRatingDelta{subject_id:id.clone(),player_id:Some(id.clone()),puuid:seat.puuid.clone(),participant_id:seat.participant_id,is_roster_member:true,score_before:r.get(0)?,score_after:r.get(1)?,delta:r.get(2)?,..Default::default()})).optional()?;
            if let Some(d) = row {
                if !deltas
                    .iter()
                    .any(|existing: &ParticipantRatingDelta| existing.subject_id == d.subject_id)
                {
                    deltas.push(d);
                }
            }
        }
        let decision = MatchDecision {
            status: if rated {
                RatingStatus::Rated
            } else {
                RatingStatus::Archived
            },
            reason_codes: vec!["LEGACY".into()],
            blue_roster: count[0],
            red_roster: count[1],
            ..Default::default()
        };
        output.games.push(GameResult {
            platform_id: g.platform_id.clone(),
            game_id: g.game_id,
            decision,
            deltas,
        });
    }
    Ok(output)
}

fn save_subject(
    db: &Connection,
    run: &str,
    p: &PlayerProfile,
    member: bool,
    rating: &PlayerRating,
    stats: &PlayerStats,
) -> Result<()> {
    if !rating.mu.is_finite() || !rating.sigma.is_finite() || rating.sigma <= 0.0 {
        return Err(ApiError::Bad("候选能力值无效".into()));
    }
    save_profile(db, run, p, member)?;
    db.prepare_cached("INSERT INTO rating_snapshots VALUES(?1,?2,?3,?4)")?
        .execute(params![
            run,
            p.id,
            serde_json::to_string(rating)?,
            serde_json::to_string(stats)?
        ])?;
    Ok(())
}

fn save_profile(db: &Connection, run: &str, p: &PlayerProfile, member: bool) -> Result<()> {
    db.prepare_cached("INSERT INTO rating_subjects VALUES(?1,?2,?3,?4,?5,?6,?7)
        ON CONFLICT(run_id,subject_id) DO UPDATE SET is_member=excluded.is_member,
        display_name=excluded.display_name,note=excluded.note,created_at=excluded.created_at,updated_at=excluded.updated_at")?
        .execute(params![run,p.id,member,p.display_name,p.note,p.created_at,p.updated_at])?;
    let mut account = db.prepare_cached("INSERT INTO subject_accounts VALUES(?1,?2,?3,?4)")?;
    for a in &p.accounts {
        account.execute(params![run, a.puuid, p.id, serde_json::to_string(a)?])?;
    }
    Ok(())
}

/// 不影响历史的小改动使用独立的 rosterRevision，绝不触发能力重放。
pub fn refresh_profile(db: &Connection, id: &str, profile: Option<&PlayerProfile>) -> Result<()> {
    let current = active(db)?;
    let old = db::profiles(db, &current.id)?
        .into_iter()
        .find(|p| p.id == id);
    let schedule = seasons::load(db, &current.id)?;
    db.execute(
        "DELETE FROM subject_accounts WHERE run_id=?1 AND subject_id=?2",
        params![current.id, id],
    )?;
    if let Some(p) = profile {
        if old.is_some() {
            save_profile(db, &current.id, p, true)?;
        } else {
            let mut rating = scoring::initial(&db::rule(db, &current.rule)?);
            let mut stats = PlayerStats::default();
            let season = schedule.last().filter(|s| s.id != 0);
            if season.is_some() {
                rating.season_start_score = Some(rating.display_score);
                rating.season_net_delta = Some(0);
                stats = stats::aggregate([]);
            }
            save_subject(db, &current.id, p, true, &rating, &stats)?;
            if let Some(season) = season {
                season_storage::save_snapshot(db, &current.id, season.id, id, &rating, &stats)?;
            }
        }
    } else {
        if !schedule.is_empty() {
            db.execute(
                "DELETE FROM season_rating_snapshots WHERE run_id=?1 AND subject_id=?2",
                params![current.id, id],
            )?;
        }
        for table in ["rating_snapshots", "rating_subjects"] {
            db.execute(
                &format!("DELETE FROM {table} WHERE run_id=?1 AND subject_id=?2"),
                params![current.id, id],
            )?;
        }
    }
    db.execute(
        "UPDATE rating_publications SET roster_revision=roster_revision+1,updated_at=?1",
        [now()],
    )?;
    bump(db)
}

/// 计分局只有十人都能完整复算时才允许落入候选。复盘局可有贡献，但没有能力事件。
pub fn save_game(
    db: &Connection,
    run: &str,
    revision: i64,
    source: &GameInput,
    result: &GameResult,
    legacy: bool,
) -> Result<()> {
    let g = &source.game;
    let rated = result.decision.status == RatingStatus::Rated;
    if result.game_id != g.game_id || result.platform_id != g.platform_id {
        return Err(ApiError::Internal);
    }
    if !legacy && rated && (result.deltas.len() != 10 || result.decision.prediction.is_none()) {
        return Err(ApiError::Bad("缺少十人能力事件或赛前预测".into()));
    }
    let overrides = source.overrides.iter().collect::<BTreeMap<_, _>>();
    db.prepare_cached("INSERT INTO match_decisions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)")?
        .execute(params![
            run,
            g.platform_id,
            g.game_id,
            revision,
            serde_json::to_string(&result.decision)?,
            source.manual,
            source.registered,
            serde_json::to_string(&overrides)?,
            rated
        ])?;
    seasons::assign(db, run, g)?;
    for d in &result.deltas {
        if let Some(c) = &d.contribution {
            if !(1.0..=10.0).contains(&c.score) || !c.raw.is_finite() {
                return Err(ApiError::Internal);
            }
            db.prepare_cached("INSERT INTO match_contributions VALUES(?1,?2,?3,?4,?5)")?
                .execute(params![
                    run,
                    g.platform_id,
                    g.game_id,
                    d.participant_id,
                    serde_json::to_string(c)?
                ])?;
        }
        if !rated {
            continue;
        }
        if !legacy {
            let e = d.event.as_ref().ok_or(ApiError::Internal)?;
            if [
                e.mu_before,
                e.mu_after,
                e.sigma_before,
                e.sigma_after,
                e.personal_residual,
                e.outcome_residual,
                e.personal_delta,
                e.outcome_delta,
            ]
            .iter()
            .any(|v| !v.is_finite())
                || d.score_after
                    .zip(d.score_before)
                    .and_then(|(a, b)| a.checked_sub(b))
                    != d.delta
                || d.delta.is_none()
            {
                return Err(ApiError::Bad("能力明细缺失或不一致".into()));
            }
        }
        db.prepare_cached("INSERT INTO rating_events VALUES(?1,?2,?3,?4,?5,?6)")?
            .execute(params![
                run,
                g.platform_id,
                g.game_id,
                d.participant_id,
                d.subject_id,
                serde_json::to_string(d)?
            ])?;
    }
    Ok(())
}

pub fn store(
    db: &Connection,
    run: &str,
    input: &Snapshot,
    output: &ReplayOutput,
    legacy: bool,
) -> Result<()> {
    if input.games.len() != output.games.len() {
        return Err(ApiError::Internal);
    }
    let current_season = input.seasons.last().map_or(0, |s| s.id);
    if output.seasons.keys().copied().ne(input
        .seasons
        .iter()
        .filter_map(|s| (s.id > 0).then_some(s.id)))
        || (current_season > 0 && output.seasons.get(&current_season) != Some(&output.ratings))
    {
        return Err(ApiError::Internal);
    }
    seasons::store_schedule(db, run, &input.seasons)?;
    let mut season_samples = BTreeMap::<i64, Samples<'_>>::new();
    let mut guest_samples = Samples::new();
    let claims: HashMap<_, _> = input
        .registration_claims
        .iter()
        .map(|(id, key)| (key, id))
        .collect();
    let mut people: HashMap<_, _> = input.profiles.iter().map(|p| (p.id.as_str(), p)).collect();
    for (src, result) in input.games.iter().zip(&output.games) {
        let g = &src.game;
        let key = (g.platform_id.clone(), g.game_id);
        let revision = input.revisions.get(&key).ok_or(ApiError::Internal)?;
        save_game(db, run, *revision, src, result, legacy)?;
        if result.decision.status != RatingStatus::Rated {
            continue;
        }
        let season_id = season_for(&input.seasons, g.estimated_end_ms());
        if season_id == 0 && !input.seasons.is_empty() {
            return Err(ApiError::Bad("预赛季不能生成正式能力事件".into()));
        }
        if let Some(id) = claims.get(&key) {
            db.execute(
                "INSERT INTO rating_registration_claims VALUES(?1,?2,?3)",
                params![run, id, g.game_id],
            )?;
        }
        let samples = season_samples.entry(season_id).or_default();
        for d in &result.deltas {
            let p = g
                .participants
                .iter()
                .find(|p| p.participant_id == d.participant_id)
                .ok_or(ApiError::Internal)?;
            samples.entry(&d.subject_id).or_default().push((g, p));
            if !people.contains_key(d.subject_id.as_str()) {
                guest_samples.entry(&d.subject_id).or_default().push((g, p));
            }
        }
    }

    let mut samples = season_samples.remove(&current_season).unwrap_or_default();
    for (id, rating) in &output.ratings {
        let history = samples.remove(id.as_str()).unwrap_or_default();
        if !legacy
            && (history.len() != rating.games_count || rating.wins + rating.losses != history.len())
        {
            return Err(ApiError::Internal);
        }
        let stats = if legacy {
            let json: Option<String> = db
                .query_row(
                    "SELECT stats_json FROM player_ratings WHERE player_id=?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            json.map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or_default()
        } else {
            stats::aggregate(history.iter().copied())
        };
        if let Some(p) = people.remove(id.as_str()) {
            save_subject(db, run, p, true, rating, &stats)?;
        } else {
            // 历史访客可能在本季没有计分局，仍需保留主体用于历史战绩与分组先验。
            let history = guest_samples.remove(id.as_str()).unwrap_or_default();
            let (game, _) = history.last().ok_or(ApiError::Internal)?;
            let label = if id.starts_with("guest:temporary:") {
                "单局临时访客".to_owned()
            } else if let Some((_, seat)) = history.iter().rev().find(|(_, seat)| {
                // 最近一局可能是借号局，只采用该稳定访客本人账号的名称。
                id.strip_prefix("guest:") == Some(seat.puuid.as_str())
                    && !seat.game_name.trim().is_empty()
            }) {
                let name = seat.game_name.trim();
                let tag = seat.tag_line.trim();
                if tag.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}#{tag}")
                }
            } else {
                "访客".to_owned()
            };
            let guest = PlayerProfile {
                id: id.clone(),
                display_name: label,
                created_at: history[0].0.game_creation_ms,
                updated_at: game.game_creation_ms,
                ..Default::default()
            };
            save_subject(db, run, &guest, false, rating, &stats)?;
        }
        if current_season > 0 {
            season_storage::save_snapshot(db, run, current_season, id, rating, &stats)?;
        }
    }
    if !samples.is_empty() || !people.is_empty() || !guest_samples.is_empty() {
        return Err(ApiError::Internal);
    }
    for (&season_id, ratings) in &output.seasons {
        if season_id == current_season {
            continue;
        }
        let mut samples = season_samples.remove(&season_id).unwrap_or_default();
        for (id, rating) in ratings {
            let stats = stats::aggregate(samples.remove(id.as_str()).unwrap_or_default());
            if stats.games_count != rating.games_count
                || stats.wins != rating.wins
                || stats.losses != rating.losses
            {
                return Err(ApiError::Internal);
            }
            season_storage::save_snapshot(db, run, season_id, id, rating, &stats)?;
        }
        if !samples.is_empty() {
            return Err(ApiError::Internal);
        }
    }
    if !season_samples.is_empty() {
        return Err(ApiError::Internal);
    }
    Ok(())
}

type Samples<'a> = HashMap<&'a str, Vec<(&'a MatchIngestPayload, &'a IngestParticipant)>>;

pub fn comparison(db: &Connection, before: &str, after: &str) -> Result<RunDiff> {
    let mut diff = RunDiff {
        seasons: seasons::summaries(db, after)?,
        ..Default::default()
    };
    let mut players = BTreeMap::new();
    for p in db::profiles(db, before)? {
        diff.before_ranked += usize::from(p.rating.rank.is_some());
        players.insert(p.id.clone(), (Some(p), None));
    }
    for p in db::profiles(db, after)? {
        diff.after_ranked += usize::from(p.rating.rank.is_some());
        let id = p.id.clone();
        players.entry(id).or_default().1 = Some(p);
    }
    for (old, new) in players.into_values() {
        let display_name = new
            .as_ref()
            .or(old.as_ref())
            .ok_or(ApiError::Internal)?
            .display_name
            .clone();
        let accounts = |p: &PlayerProfile| {
            p.accounts
                .iter()
                .map(|a| a.puuid.clone())
                .collect::<HashSet<_>>()
        };
        let identity_changed = old.as_ref().map(accounts) != new.as_ref().map(accounts);
        let a = old.unwrap_or_default().rating;
        let b = new.unwrap_or_default().rating;
        if a != b || identity_changed {
            diff.players.push(PlayerChange {
                display_name,
                before_rank: a.rank,
                after_rank: b.rank,
                before_score: a.display_score,
                after_score: b.display_score,
                before_games: a.games_count,
                after_games: b.games_count,
                before_mvp: a.mvp_count,
                after_mvp: b.mvp_count,
                before_svp: a.svp_count,
                after_svp: b.svp_count,
                before_streak_points: a.streak_points,
                after_streak_points: b.streak_points,
                identity_changed,
            });
        }
    }
    diff.players
        .sort_by_key(|p| p.after_rank.unwrap_or(usize::MAX));
    let count = |run: &str| {
        db.query_row(
            "SELECT count(*) FROM match_decisions WHERE run_id=?1 AND rated=1",
            [run],
            |r| db::read_count(r, 0),
        )
    };
    diff.before_matches = count(before)?;
    diff.after_matches = count(after)?;
    let sql="SELECT n.platform_id,n.game_id,coalesce(o.rated,0),n.rated,n.decision_json,
        (n.overrides_json!=coalesce(o.overrides_json,'{}') OR (o.rated AND n.rated AND EXISTS (
             SELECT 1 FROM rating_events e LEFT JOIN rating_events f ON f.run_id=o.run_id AND f.platform_id=e.platform_id AND f.game_id=e.game_id AND f.participant_id=e.participant_id
             WHERE e.run_id=n.run_id AND e.platform_id=n.platform_id AND e.game_id=n.game_id AND e.subject_id IS NOT f.subject_id))) AS identities,
        n.revision_id!=o.revision_id AS revised
        FROM match_decisions n LEFT JOIN match_decisions o ON o.run_id=?1 AND o.platform_id=n.platform_id AND o.game_id=n.game_id
        WHERE n.run_id=?2 AND (n.rated!=coalesce(o.rated,0) OR identities OR revised OR n.manual_override IS NOT o.manual_override OR
            (n.rated AND json_extract(n.decision_json,'$.contributionQuality') IS NOT json_extract(o.decision_json,'$.contributionQuality')))
        ORDER BY n.platform_id,n.game_id";
    for (platform_id, game_id, was_rated, is_rated, json, identity, revision) in
        rows(db, sql, params![before, after], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<bool>>(5)?.unwrap_or_default(),
                r.get::<_, Option<bool>>(6)?.unwrap_or_default(),
            ))
        })?
    {
        let mut reason = serde_json::from_str::<MatchDecision>(&json)?.explanation();
        if identity {
            reason.push_str("、参赛身份有变");
        }
        if revision {
            reason.push_str("、战报已修订");
        }
        diff.matches.push(DecisionChange {
            platform_id,
            game_id,
            was_rated,
            is_rated,
            reason,
        });
    }
    // 资格未变也要让管理员看到即将关闭的冲突。自动结算、回退不会顺带处理草案。
    let manual: bool = db.query_row(
        "SELECT kind='manual' FROM rating_runs WHERE id=?1",
        [after],
        |r| r.get(0),
    )?;
    if manual {
        for change in pending(db)? {
            let Change::ConflictReview((platform_id, game_id), Some(_)) = change else {
                continue;
            };
            let note = "保留原战报，关闭已复核的补传冲突";
            if let Some(item) = diff
                .matches
                .iter_mut()
                .find(|item| item.platform_id == platform_id && item.game_id == game_id)
            {
                item.reason.push('；');
                item.reason.push_str(note);
            } else {
                let rated:bool=db.query_row("SELECT rated FROM match_decisions WHERE run_id=?1 AND platform_id=?2 AND game_id=?3", params![after,platform_id,game_id],|r|r.get(0))?;
                diff.matches.push(DecisionChange {
                    platform_id,
                    game_id,
                    was_rated: rated,
                    is_rated: rated,
                    reason: note.into(),
                });
            }
        }
    }
    Ok(diff)
}

/// 更新战绩查询索引。实际参赛者优先于账号归属；访客与借出的账号不会算在原主人的历史里。
pub fn index_members(db: &Connection, run: &str) -> Result<()> {
    db.execute("UPDATE match_participants AS t SET resolved_player_id=(
        SELECT s.subject_id FROM rating_subjects s WHERE s.run_id=?1 AND s.is_member=1 AND s.subject_id=coalesce(
           (SELECT subject_id FROM match_identity_overrides i WHERE i.platform_id=t.platform_id AND i.game_id=t.game_id AND i.participant_id=t.participant_id),
           (SELECT subject_id FROM subject_accounts a WHERE a.run_id=?1 AND a.puuid=t.puuid)))",[run])?;
    Ok(())
}

/// 按计分时间倒序读取指定批次的战报，负数 limit 表示全部。
pub fn rated_history(
    db: &Connection,
    run: &str,
    id: &str,
    champion: Option<i32>,
    limit: i64,
) -> Result<Vec<(MatchIngestPayload, usize)>> {
    let season_id = seasons::load(db, run)?.last().map(|s| s.id);
    rated_history_for(db, run, id, champion, limit, season_id)
}

/// `None` 只用于未启用赛季的批次；预赛季没有能力事件。
pub fn rated_history_for(
    db: &Connection,
    run: &str,
    id: &str,
    champion: Option<i32>,
    limit: i64,
    season_id: Option<i64>,
) -> Result<Vec<(MatchIngestPayload, usize)>> {
    if season_id == Some(0) {
        return Ok(Vec::new());
    }
    let season_filter = if season_id.is_some() {
        " AND EXISTS(SELECT 1 FROM match_season_assignments a WHERE a.run_id=e.run_id
                 AND a.platform_id=e.platform_id AND a.game_id=e.game_id AND a.season_id=?5)"
    } else {
        ""
    };
    let mut history = Vec::new();
    let mut stmt = db.prepare_cached(&format!(
            "SELECT r.payload_json,e.participant_id FROM rating_events e
             JOIN match_decisions d USING(run_id,platform_id,game_id)
             JOIN match_revisions r ON r.id=d.revision_id
             JOIN matches m ON m.platform_id=e.platform_id AND m.game_id=e.game_id
             JOIN match_participants t ON t.platform_id=e.platform_id AND t.game_id=e.game_id AND t.participant_id=e.participant_id
             WHERE e.run_id=?1 AND e.subject_id=?2 AND (?3 IS NULL OR t.champion_id=?3){season_filter}
             ORDER BY m.game_creation_ms DESC,m.game_id DESC,m.platform_id DESC LIMIT ?4",
        ))?;
    let mut records = if let Some(season_id) = season_id {
        stmt.query(params![run, id, champion, limit, season_id])?
    } else {
        stmt.query(params![run, id, champion, limit])?
    };
    while let Some(row) = records.next()? {
        let g: MatchIngestPayload = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let slot: i32 = row.get(1)?;
        let index = g
            .participants
            .iter()
            .position(|p| p.participant_id == slot)
            .ok_or(ApiError::Internal)?;
        history.push((g, index));
    }
    Ok(history)
}

/// 治疗量、补刀等仅影响统计的证据允许直接补齐。仅重建涉事玩家的统计，
/// 不修改任何贡献、能力事件或 V1 迁移基线。
pub fn refresh_stats(db: &Connection, run: &str, subjects: &HashSet<String>) -> Result<()> {
    if subjects.is_empty() {
        return Ok(());
    }
    let schedule = seasons::load(db, run)?;
    let current = schedule.last().map(|s| s.id);
    for id in subjects {
        if schedule.is_empty() {
            season_storage::refresh_subject_stats(db, run, id, None, true)?;
            continue;
        }
        for season in schedule.iter().filter(|s| s.id > 0) {
            season_storage::refresh_subject_stats(
                db,
                run,
                id,
                Some(season.id),
                Some(season.id) == current,
            )?;
        }
    }
    Ok(())
}

/// 只有补充展示字段或经发布批准的战报才会替换查询投影，旧修订永久保留。
pub fn select_revision(db: &Connection, revision: i64, g: &MatchIngestPayload) -> Result<()> {
    db.execute(
        "UPDATE match_revisions SET active=0 WHERE platform_id=?1 AND game_id=?2 AND active=1",
        params![g.platform_id, g.game_id],
    )?;
    if db.execute(
        "UPDATE match_revisions SET active=1 WHERE id=?1 AND platform_id=?2 AND game_id=?3",
        params![revision, g.platform_id, g.game_id],
    )? != 1
    {
        return Err(ApiError::Internal);
    }
    db.execute(
        "UPDATE matches SET raw_detail_json=?1, game_type=?2 WHERE platform_id=?3 AND game_id=?4",
        params![
            serde_json::to_string(g)?,
            g.game_type,
            g.platform_id,
            g.game_id
        ],
    )?;
    let mut stmt=db.prepare_cached("UPDATE match_participants SET puuid=?1,win=?2,kills=?3,deaths=?4,assists=?5,gold_earned=?6,damage_to_champions=?7 WHERE platform_id=?8 AND game_id=?9 AND participant_id=?10")?;
    for p in &g.participants {
        if stmt.execute(params![
            p.puuid,
            p.win,
            p.kills,
            p.deaths,
            p.assists,
            p.gold_earned,
            p.total_damage_to_champions,
            g.platform_id,
            g.game_id,
            p.participant_id
        ])? != 1
        {
            return Err(ApiError::Internal);
        }
    }
    Ok(())
}

fn restore_people(db: &Connection, run: &str) -> Result<()> {
    db.execute("DELETE FROM roster_people", [])?;
    db.execute("INSERT INTO roster_people SELECT subject_id,display_name,note,created_at,updated_at FROM rating_subjects WHERE run_id=?1 AND is_member=1",[run])?;
    db.execute("INSERT INTO roster_accounts SELECT puuid,subject_id,json_extract(account_json,'$.platformId'),json_extract(account_json,'$.gameName'),json_extract(account_json,'$.tagLine'),json_extract(account_json,'$.isPrimary'),json_extract(account_json,'$.updatedAt') FROM subject_accounts WHERE run_id=?1",[run])?;
    Ok(())
}

/// 以候选自己的战报修订核对胜负，不能读取仍在生效的旧投影。
/// 同时检查两个查询入口的贡献副本和每局的整数分池，损坏时拒绝切榜。
fn invalid_v3_pool(db: &Connection, run: &str) -> Result<bool> {
    let invalid = db.query_row(
        "WITH movements AS (
           SELECT e.platform_id, e.game_id, json_extract(p.value,'$.win') AS won,
                  json_extract(e.delta_json,'$.delta') AS movement,
                  json_extract(e.delta_json,'$.event.v3.teamPool') AS pool,
                  json_extract(e.delta_json,'$.event.v3.commonBase') AS base,
                  json_extract(e.delta_json,'$.event.v3.adjustment') AS adjustment,
                  (json_extract(e.delta_json,'$.contribution') IS c.contribution_json
                    AND (c.contribution_json IS NULL OR json_type(c.contribution_json,'$.v3') IS 'object')) AS consistent
           FROM match_decisions d JOIN match_revisions r ON r.id=d.revision_id
           JOIN json_each(r.payload_json,'$.participants') p
           JOIN rating_events e ON e.run_id=d.run_id AND e.platform_id=d.platform_id
               AND e.game_id=d.game_id AND e.participant_id=json_extract(p.value,'$.participantId')
           LEFT JOIN match_contributions c ON c.run_id=e.run_id AND c.platform_id=e.platform_id
               AND c.game_id=e.game_id AND c.participant_id=e.participant_id
           WHERE d.run_id=?1 AND d.rated=1
         ) SELECT EXISTS(
           SELECT 1 FROM movements GROUP BY platform_id,game_id
           HAVING count(*)!=10 OR sum(won)!=5 OR min(consistent)!=1
              OR count(movement)!=10 OR count(pool)!=10 OR count(base)!=10 OR count(adjustment)!=10
              OR max(abs(movement))>52 OR max(abs(adjustment))>0.30
              OR min(base)<0 OR max(base)>40 OR min(base)!=max(base)
              OR min(pool)!=max(pool) OR min(pool)!=round(5*min(base))
              OR min(iif(won,movement,-movement))<0 OR sum(movement)!=0
              OR sum(movement) FILTER (WHERE won)!=min(pool))",
        [run],
        |r| r.get(0),
    )?;
    Ok(invalid)
}

/// 最后一次比较父批次和输入版本、检查明细完整性、刷新正式投影和指针在同一写事务。
pub fn activate(db: &Connection, run: &str, reason: &str) -> Result<()> {
    check_reason(reason)?;
    let current = active(db)?;
    let (kind, rule): (String, String) = db
        .query_row(
            "SELECT kind,rule_version FROM rating_runs
             WHERE id=?1 AND parent_id=?2 AND input_revision=?3 AND status='ready'",
            params![run, current.id, current.revision],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(ApiError::Conflict)?;
    let config = db::rule(db, &rule)?;
    if rule_algorithm(&rule) != Some(config.algorithm) || config.validate().is_err() {
        return Err(ApiError::Bad("候选评分规则与版本不一致，未发布".into()));
    }
    let manual = kind == "manual";
    let restore = kind == "restore";
    // 不能只校验“已有的十人事件”：整场缺失、缺贡献或快照与场次不符也必须拒发。
    let invalid:bool=db.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM matches m LEFT JOIN match_decisions d
             ON d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id
           WHERE d.run_id IS NULL)
         OR EXISTS(
           SELECT 1 FROM match_decisions d JOIN match_revisions r ON r.id=d.revision_id
           WHERE d.run_id=?1 AND (d.platform_id!=r.platform_id OR d.game_id!=r.game_id
             OR d.rated IS NOT (json_extract(d.decision_json,'$.status')='rated')
             OR (SELECT count(*) FROM rating_events e WHERE e.run_id=d.run_id
               AND e.platform_id=d.platform_id AND e.game_id=d.game_id)!=10*d.rated
             OR (d.rated AND (json_extract(d.decision_json,'$.prediction') IS NULL
               OR (SELECT count(*) FROM match_contributions c WHERE c.run_id=d.run_id
                 AND c.platform_id=d.platform_id AND c.game_id=d.game_id)
                != CASE json_extract(d.decision_json,'$.contributionQuality')
                     WHEN 'full' THEN 10 WHEN 'without_turrets' THEN 10 WHEN 'outcome_only' THEN 0 ELSE -1 END))))
         OR EXISTS(
           SELECT 1 FROM rating_events e LEFT JOIN rating_snapshots s USING(run_id,subject_id)
           LEFT JOIN match_participants t USING(platform_id,game_id,participant_id)
           WHERE e.run_id=?1 AND (s.subject_id IS NULL OR t.participant_id IS NULL
             OR json_extract(e.delta_json,'$.subjectId') IS NOT e.subject_id
             OR json_extract(e.delta_json,'$.event') IS NULL))",
        [run], |r|r.get(0))?;
    if invalid {
        return Err(ApiError::Bad("候选批次不完整，未发布".into()));
    }
    season_storage::validate(db, run, &config)?;
    if config.algorithm == RatingAlgorithm::V3 && invalid_v3_pool(db, run)? {
        return Err(ApiError::Bad("V3 候选分池或贡献明细不一致，未发布".into()));
    }
    seasons::validate_transition(db, &current.id, run, &kind)?;
    if restore {
        restore_people(db, run)?;
    }
    let automated = kind == "recalculation";
    if manual || automated {
        for (id, game) in rows(
            db,
            "SELECT registration_id,game_id FROM rating_registration_claims WHERE run_id=?1",
            [run],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )? {
            lobby::consume(db, &id, game)?;
        }
    }
    if manual || restore || automated {
        for (id,json) in rows(db,"SELECT r.id,r.payload_json FROM match_decisions d JOIN match_revisions r ON d.revision_id=r.id WHERE d.run_id=?1 AND r.active=0",[run],|r|Ok((r.get(0)?,r.get::<_,String>(1)?)))? {
            select_revision(db,id,&serde_json::from_str(&json)?)?;
        }
        db.execute("DELETE FROM match_identity_overrides", [])?;
        db.execute("INSERT INTO match_identity_overrides SELECT d.platform_id,d.game_id,cast(j.key AS INTEGER),j.value FROM match_decisions d,json_each(d.overrides_json) j WHERE d.run_id=?1",[run])?;
        index_members(db, run)?;
    }
    db.execute("UPDATE matches AS m SET is_valid_custom=d.rated,manual_override=d.manual_override,
         matched_roster_count=json_extract(d.decision_json,'$.blueRoster')+json_extract(d.decision_json,'$.redRoster')
         FROM match_decisions d WHERE d.run_id=?1 AND d.platform_id=m.platform_id AND d.game_id=m.game_id",[run])?;
    if manual {
        for change in pending(db)? {
            if let Change::ConflictReview((platform, game), Some(last)) = change {
                db.execute("UPDATE ingest_conflicts SET resolved_at=?1 WHERE platform_id=?2 AND game_id=?3 AND id<=?4 AND resolved_at IS NULL",
                    params![now(),platform,game,last])?;
            }
        }
        db.execute(
            "UPDATE rating_change_sets SET published_run=?1 WHERE published_run IS NULL",
            [run],
        )?;
    }
    db.execute(
        "UPDATE rating_runs SET status='published' WHERE id=?1",
        [run],
    )?;
    db.execute("UPDATE rating_publications SET active_run_id=?1,updated_at=?2,roster_revision=roster_revision+?3",params![run,now(),manual || restore || automated])?;
    db.execute(
        "UPDATE rating_runs SET status='stale' WHERE status IN ('ready','queued','running')",
        [],
    )?;
    let role = if kind == "automatic" || automated {
        "system"
    } else {
        "admin"
    };
    db::audit(db, role, &format!("publish:{run}"), reason)
}
