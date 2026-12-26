//! Offline, aggregate-only audit of a **closed, migrated copy**. Never use Database::open:
//! it bootstraps publications and changes the state of unfinished runs.
use crate::{
    db,
    error::{ApiError, Result},
    legacy_v1::{self as v1, ReplayMatchInput},
    publication::{self, LEGACY},
    scoring::{self, GameInput, GameResult},
};
use rusqlite::{Connection, OpenFlags, MAIN_DB};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
use zhenxin_core::{
    ContributionQuality, IngestParticipant, MatchIngestPayload, PlayerProfile, RatingStatus,
    ScoringConfig,
};

/// A consistent single-file copy only. immutable prevents even SQLite's read-only WAL
/// housekeeping from creating files next to the copy. Never accept a user-supplied URI.
fn open_copy(path: &Path) -> Result<Connection> {
    let invalid = || ApiError::Bad("需要已关闭的本地单文件隔离副本".into());
    if path
        .to_str()
        .ok_or_else(invalid)?
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        return Err(invalid());
    }
    let path = std::path::absolute(path).map_err(|_| invalid())?;
    let name = path.to_str().ok_or_else(invalid)?;
    #[cfg(windows)]
    let name = name.replace('\\', "/");
    #[cfg(windows)]
    if name.get(2..).is_some_and(|tail| tail.contains(':')) {
        return Err(invalid()); // Not an NTFS alternate data stream.
    }
    if name.starts_with("//") {
        return Err(invalid());
    }
    // Reject symlinked directories as well as symlinked files (including junctions
    // on Windows). Check ancestors first so a link target is not probed.
    let ancestors: Vec<_> = path.ancestors().collect();
    for entry in ancestors.into_iter().rev() {
        let metadata = entry.symlink_metadata().map_err(|_| invalid())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(invalid());
            }
        }
        if metadata.is_symlink()
            || (entry == path && !metadata.is_file())
            || (entry != path && !metadata.is_dir())
        {
            return Err(invalid());
        }
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match Path::new(&sidecar).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(invalid()),
        }
    }
    let name = name
        .replace('%', "%25")
        .replace('\\', "%5C")
        .replace('?', "%3F")
        .replace('#', "%23");
    let uri = format!("file:/{}?mode=ro&immutable=1", name.trim_start_matches('/'));
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    if !conn.is_readonly(MAIN_DB)? {
        return Err(ApiError::Internal);
    }
    conn.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;",
    )?;
    Ok(conn)
}

/// No paths, identifiers, display names, raw games, free-form strings or timestamps
/// are part of the JSON schema or returned errors.
pub fn audit(path: &Path) -> Result<Value> {
    audit_copy(path).map_err(|_| ApiError::Bad("无法读取或复算该隔离副本".into()))
}

fn audit_copy(path: &Path) -> Result<Value> {
    let mut conn = open_copy(path)?;
    let db = conn.transaction()?;
    let cfg = publication::candidate_config(&db)?;
    cfg.validate().map_err(ApiError::Bad)?;
    let snapshot = publication::snapshot(&db, cfg, true, None)?;
    let total = db.query_row("SELECT count(*) FROM matches", [], |r| db::read_count(r, 0))?;
    if snapshot.games.len() != total {
        return Err(ApiError::Internal);
    }
    let (legacy_cfg, verification) = verify_legacy(&db)?;
    let comparison = compare(
        &snapshot.games,
        &snapshot.accounts,
        &snapshot.profiles,
        &snapshot.config,
        &legacy_cfg,
    )?;
    Ok(json!({"schema":1,"v1_verification":verification,"comparison":comparison}))
}

#[derive(Default)]
struct Checks {
    equal: usize,
    different: usize,
    stored_only: usize,
}

impl Checks {
    fn check(&mut self, matches: Option<bool>) {
        match matches {
            Some(true) => self.equal += 1,
            Some(false) => self.different += 1,
            None => self.stored_only += 1,
        }
    }

    fn finish(&self, replay_only: usize) -> Value {
        json!({"equal":self.equal, "different":self.different, "stored_only":self.stored_only,
            "replay_only":replay_only, "consistent":self.different+self.stored_only+replay_only==0})
    }
}

fn inputs(games: &[MatchIngestPayload]) -> Vec<ReplayMatchInput<'_>> {
    games
        .iter()
        .map(|payload| ReplayMatchInput {
            payload,
            is_valid_custom: true,
        })
        .collect()
}

/// This check is intentionally independent of the V2 cohort, pending edits, active
/// revisions, and current roster. V1 can include e.g. 4v4 games.
fn verify_legacy(db: &Connection) -> Result<(ScoringConfig, Value)> {
    let runs = db::rows(
        db,
        "SELECT id, status FROM rating_runs WHERE rule_version=?1 AND kind='bootstrap'",
        [LEGACY],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    if runs.is_empty() {
        let orphaned: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM players) OR EXISTS(SELECT 1 FROM player_accounts)
              OR EXISTS(SELECT 1 FROM player_ratings) OR EXISTS(SELECT 1 FROM match_rating_deltas)
              OR EXISTS(SELECT 1 FROM rating_rule_versions WHERE id=?1)",
            [LEGACY],
            |r| r.get(0),
        )?;
        if orphaned {
            return Err(ApiError::Internal);
        }
        return Ok((
            ScoringConfig {
                min_duration_secs: 300, // V1 default; eligibility is frozen for the comparison.
                ..ScoringConfig::default()
            },
            json!({"available":false,"consistent":null}),
        ));
    }
    let [(run, status)] = runs.as_slice() else {
        return Err(ApiError::Internal);
    };
    if status != "published" {
        return Err(ApiError::Internal);
    }
    let cfg = db::rule(db, LEGACY)?;
    // V1 allowed a wider parameter range than V2. Do not apply V2 validation here.
    if !(0.0..=0.30).contains(&cfg.perf_weight)
        || !cfg.display_scale.is_finite()
        || cfg.display_scale <= 0.0
        || cfg.tau < 0.0
        || !cfg.tau.powi(2).is_finite()
    {
        return Err(ApiError::Internal);
    }
    let ids = db::rows(db, "SELECT id FROM players ORDER BY id", [], |r| {
        r.get::<_, String>(0)
    })?;
    let accounts = db::rows(db, "SELECT puuid,player_id FROM player_accounts", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?
    .into_iter()
    .collect();
    let mut games = Vec::new();
    let mut stmt = db.prepare("SELECT d.platform_id,d.game_id,m.payload_json FROM match_decisions d
        LEFT JOIN match_revisions m ON m.id=d.revision_id AND m.game_id=d.game_id AND m.platform_id=d.platform_id
        WHERE d.run_id=?1 AND d.rated=1")?;
    let mut rows = stmt.query([run])?;
    while let Some(row) = rows.next()? {
        let game: MatchIngestPayload = serde_json::from_str(&row.get::<_, String>(2)?)?;
        if game.platform_id != row.get::<_, String>(0)? || game.game_id != row.get::<_, i64>(1)? {
            return Err(ApiError::Internal);
        }
        games.push(game);
    }
    let replay = v1::replay_all_matches(&ids, &accounts, &inputs(&games), &cfg);
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-9;
    let mut events: HashMap<_, _> = replay
        .deltas
        .into_iter()
        .map(|d| ((d.platform_id.clone(), d.game_id, d.player_id.clone()), d))
        .collect();
    let mut checks = Checks::default();
    let mut stmt = db.prepare(
        "SELECT platform_id,game_id,player_id,score_before,score_after,delta,mu_after,sigma_after
         FROM match_rating_deltas",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let key = (r.get(0)?, r.get(1)?, r.get(2)?);
        let found = if let Some(d) = events.remove(&key) {
            Some(
                d.score_before == r.get::<_, i32>(3)?
                    && d.score_after == r.get::<_, i32>(4)?
                    && d.delta == r.get::<_, i32>(5)?
                    && near(d.mu_after, r.get(6)?)
                    && near(d.sigma_after, r.get(7)?),
            )
        } else {
            None
        };
        checks.check(found);
    }
    let deltas = checks.finish(events.len());
    let mut ratings = replay.ratings;
    let mut checks = Checks::default();
    let mut stmt = db.prepare(
        "SELECT player_id,mu,sigma,display_score,games_count,wins,losses,last_delta,confidence
         FROM player_ratings",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let found = if let Some(p) = ratings.remove(&r.get::<_, String>(0)?) {
            Some(
                near(p.mu, r.get(1)?)
                    && near(p.sigma, r.get(2)?)
                    && p.display_score == r.get::<_, i32>(3)?
                    && p.games_count == db::read_count(r, 4)?
                    && p.wins == db::read_count(r, 5)?
                    && p.losses == db::read_count(r, 6)?
                    && p.last_delta == r.get::<_, i32>(7)?
                    && serde_json::to_value(p.confidence)? == r.get::<_, String>(8)?,
            )
        } else {
            None
        };
        checks.check(found);
    }
    let players = checks.finish(ratings.len());
    Ok((
        cfg,
        json!({"available":true,"rated_games":games.len(),"players":players,"deltas":deltas,
        "consistent":players["consistent"]==true && deltas["consistent"]==true}),
    ))
}

fn mean(sum: f64, n: usize) -> Option<f64> {
    (n != 0).then_some(sum / n as f64)
}

#[derive(Default)]
struct Metrics {
    n: usize,
    blue_wins: usize,
    predicted: f64,
    squared: f64,
    loss: f64,
    favorites: usize,
    upsets: usize,
}

impl Metrics {
    fn observe(&mut self, p: f64, blue_win: bool) {
        self.n += 1;
        self.blue_wins += usize::from(blue_win);
        self.predicted += p;
        self.squared += (p - f64::from(blue_win)).powi(2);
        let q = p.clamp(1e-15, 1.0 - 1e-15);
        self.loss -= if blue_win { q.ln() } else { (-q).ln_1p() };
        if !(0.4..=0.6).contains(&p) {
            self.favorites += 1;
            self.upsets += usize::from((p > 0.5) != blue_win);
        }
    }

    fn report(&self) -> Value {
        json!({"games":self.n,"blue_win_rate":mean(self.blue_wins as f64,self.n),
            "mean_prediction":mean(self.predicted,self.n),"brier":mean(self.squared,self.n),"log_loss":mean(self.loss,self.n),
            "favorites":self.favorites,"upsets":self.upsets,"upset_rate":mean(self.upsets as f64,self.favorites)})
    }
}

#[derive(Default)]
struct Impact {
    wins: usize,
    losses: usize,
    wins_down: usize,
    losses_up: usize,
    personal: f64,
    outcome: f64,
    clipped: usize,
}

impl Impact {
    fn add(
        &mut self,
        win: bool,
        delta: i32,
        personal: f64,
        outcome: f64,
        clipped: bool,
    ) -> Result<()> {
        self.wins += usize::from(win);
        self.losses += usize::from(!win);
        self.wins_down += usize::from(win && delta < 0);
        self.losses_up += usize::from(!win && delta > 0);
        self.personal += personal.abs();
        self.outcome += outcome.abs();
        self.clipped += usize::from(clipped);
        if !(self.personal + self.outcome).is_finite() {
            return Err(ApiError::Internal);
        }
        Ok(())
    }

    fn report(&self) -> Value {
        let total = self.personal + self.outcome;
        let n = self.wins + self.losses;
        json!({"events":n,"wins":self.wins,"losses":self.losses,
            "wins_down":self.wins_down,"wins_down_rate":mean(self.wins_down as f64,self.wins),
            "losses_up":self.losses_up,"losses_up_rate":mean(self.losses_up as f64,self.losses),
            "abs_personal_points":self.personal,"abs_outcome_points":self.outcome,
            "personal_share":(total>0.0).then_some(self.personal/total),"outcome_share":(total>0.0).then_some(self.outcome/total),
            "clipped":self.clipped,"clipped_rate":mean(self.clipped as f64,n)})
    }
}

struct Sample {
    blue_win: bool,
    session: usize,
    groups: Vec<&'static str>,
}

#[derive(Default)]
struct Model {
    all: Metrics,
    groups: BTreeMap<&'static str, Metrics>,
    deciles: [Metrics; 10],
    sessions: Vec<Metrics>,
    impact: Impact,
}

impl Model {
    fn predict(&mut self, s: &Sample, p: f64) -> Result<()> {
        if !(0.0..=1.0).contains(&p) {
            return Err(ApiError::Internal);
        }
        self.all.observe(p, s.blue_win);
        self.deciles[((p * 10.0) as usize).min(9)].observe(p, s.blue_win);
        if s.session == self.sessions.len() {
            self.sessions.push(Metrics::default());
        }
        self.sessions
            .get_mut(s.session)
            .ok_or(ApiError::Internal)?
            .observe(p, s.blue_win);
        for group in &s.groups {
            self.groups.entry(group).or_default().observe(p, s.blue_win);
        }
        Ok(())
    }

    fn report(&self) -> Value {
        let groups: BTreeMap<_, _> = self.groups.iter().map(|(k, v)| (k, v.report())).collect();
        json!({"overall":self.all.report(),"groups":groups,
            "blue_probability_deciles":self.deciles.iter().map(Metrics::report).collect::<Vec<_>>(),
            "sessions":self.sessions.iter().map(Metrics::report).collect::<Vec<_>>(),
            "impact":(self.impact.wins+self.impact.losses>0).then(||self.impact.report())})
    }
}

#[derive(Default)]
struct Styles {
    scores: BTreeMap<&'static str, Vec<f64>>,
    mvp_changes: usize,
    svp_changes: usize,
    unavailable: usize,
}

impl Styles {
    fn observe(&mut self, g: &MatchIngestPayload, result: &GameResult) -> Result<()> {
        let previous = v1::score_match_participants(g);
        let mut changed = [false; 2];
        for p in &g.participants {
            let old = previous.get(&p.participant_id).ok_or(ApiError::Internal)?;
            let d = result
                .deltas
                .iter()
                .find(|d| d.participant_id == p.participant_id)
                .ok_or(ApiError::Internal)?;
            let badge = d.contribution.as_ref().and_then(|c| c.badge.as_deref());
            changed[0] |= old.is_mvp != (badge == Some("MVP"));
            changed[1] |= old.is_svp != (badge == Some("SVP"));
            let Some(c) = &d.contribution else {
                self.unavailable += 1;
                continue;
            };
            // Overlapping observable play patterns, not hero classes. No assumptions
            // about missing ally protection or whether total healing was self-healing.
            let team = || g.participants.iter().filter(|q| q.team_id == p.team_id);
            let high_share = |field: fn(&IngestParticipant) -> i32| {
                let total = team().map(|q| i64::from(field(q))).sum::<i64>();
                total > 0 && i64::from(field(p)) * 10 >= total * 3
            };
            let damage = high_share(|q| q.total_damage_to_champions);
            let taken = high_share(|q| q.total_damage_taken);
            let turrets = result.decision.contribution_quality == ContributionQuality::Full
                && high_share(|q| q.damage_to_turrets);
            let healing = team().all(|q| q.capture.total_heal.available() && q.total_heal >= 0)
                && high_share(|q| q.total_heal);
            let protection = p.capture.total_heals_on_teammates.unwrap_or_default() > 0
                || p.capture
                    .total_damage_shielded_on_teammates
                    .unwrap_or_default()
                    > 0;
            for (label, include) in [
                ("all", true),
                ("high_damage", damage),
                ("high_damage_low_kp", damage && old.kill_participation < 0.5),
                ("high_taken", taken),
                ("high_taken_high_deaths", taken && high_share(|q| q.deaths)),
                ("high_turrets", turrets),
                ("ally_protection_recorded", protection),
                ("high_total_heal", healing),
                ("high_kp", old.kill_participation >= 0.8),
            ] {
                if include {
                    self.scores.entry(label).or_default().push(c.score);
                }
            }
        }
        self.mvp_changes += usize::from(changed[0]);
        self.svp_changes += usize::from(changed[1]);
        Ok(())
    }

    fn report(self) -> Value {
        let scores:BTreeMap<_,_>=self.scores.into_iter().map(|(name,mut scores)|{
            scores.sort_by(f64::total_cmp);
            let n=scores.len();
            let percentile=|k|scores[(n-1)*k/10usize];
            (name,json!({"events":n,"mean":mean(scores.iter().sum(),n),"p10":percentile(1usize),"p50":percentile(5),"p90":percentile(9)}))
        }).collect();
        json!({"contribution":scores,"missing_events":self.unavailable,"mvp_set_changes":self.mvp_changes,"svp_set_changes":self.svp_changes})
    }
}

/// Freeze cohort labels before updating prior appearances. Replace account keys in
/// the V1 copy only: identity overrides may vary per game, unlike V1's global map.
#[derive(Default)]
struct Cohort {
    samples: Vec<Sample>,
    games: Vec<MatchIngestPayload>,
    appearances: HashMap<String, usize>,
    lineups: HashSet<[Vec<String>; 2]>,
    styles: Styles,
}

impl Cohort {
    fn add(&mut self, source: &MatchIngestPayload, result: &GameResult) -> Result<()> {
        let mut game = source.clone();
        let mut teams = [Vec::new(), Vec::new()];
        let mut newcomer = false;
        let mut guest = false;
        for p in &mut game.participants {
            let d = result
                .deltas
                .iter()
                .find(|d| d.participant_id == p.participant_id)
                .ok_or(ApiError::Internal)?;
            p.puuid.clone_from(&d.subject_id);
            teams[usize::from(p.team_id == 200)].push(p.puuid.clone());
            guest |= !d.is_roster_member;
            let count = self.appearances.entry(p.puuid.clone()).or_default();
            newcomer |= *count < 10;
            *count += 1;
        }
        for side in &mut teams {
            side.sort();
        }
        teams.sort();
        let first = self.lineups.insert(teams);
        let blue_win = game
            .participants
            .iter()
            .find(|p| p.team_id == 100)
            .ok_or(ApiError::Internal)?
            .win;
        let repeat = result
            .decision
            .prediction
            .as_ref()
            .ok_or(ApiError::Internal)?
            .repeat_factor
            < 1.0;
        let mut groups = vec![
            if guest { "with_guest" } else { "roster_only" },
            if newcomer {
                "with_provisional"
            } else {
                "all_established"
            },
            if first { "first_lineup" } else { "seen_lineup" },
            if repeat {
                "consecutive"
            } else {
                "not_consecutive"
            },
        ];
        groups.push(match result.decision.contribution_quality {
            ContributionQuality::Full => "full",
            ContributionQuality::WithoutTurrets => "without_turrets",
            ContributionQuality::OutcomeOnly => "outcome_fallback",
            ContributionQuality::Unavailable => return Err(ApiError::Internal),
        });
        let gap = self.games.last().is_some_and(|prev| {
            game.game_creation_ms.saturating_sub(prev.game_creation_ms) > 3 * 60 * 60 * 1000
        });
        let session = self
            .samples
            .last()
            .map_or(0, |s| s.session + usize::from(gap));
        self.styles.observe(source, result)?;
        self.samples.push(Sample {
            blue_win,
            session,
            groups,
        });
        self.games.push(game);
        Ok(())
    }
}

fn v2_model(cohort: &Cohort, replay: &scoring::ReplayOutput, cfg: &ScoringConfig) -> Result<Value> {
    let mut model = Model::default();
    let mut rated = replay
        .games
        .iter()
        .filter(|g| g.decision.status == RatingStatus::Rated);
    let mut weights = 0.0;
    for (game, s) in cohort.games.iter().zip(&cohort.samples) {
        let result = rated.next().ok_or(ApiError::Internal)?;
        if game.game_id != result.game_id
            || game.platform_id != result.platform_id
            || result.deltas.len() != 10
        {
            return Err(ApiError::Internal);
        }
        let pred = result
            .decision
            .prediction
            .as_ref()
            .ok_or(ApiError::Internal)?;
        if !pred.outcome_weight.is_finite()
            || !(cfg.outcome_min..=cfg.outcome_max).contains(&pred.outcome_weight)
        {
            return Err(ApiError::Internal);
        }
        model.predict(s, pred.blue_win_probability)?;
        weights += pred.outcome_weight;
        for d in &result.deltas {
            let e = d.event.as_ref().ok_or(ApiError::Internal)?;
            let p = game
                .participants
                .iter()
                .find(|p| p.participant_id == d.participant_id && p.puuid == d.subject_id)
                .ok_or(ApiError::Internal)?;
            let clipped =
                (e.personal_delta + e.outcome_delta).abs() > cfg.max_delta_mu * cfg.display_scale;
            model.impact.add(
                p.win,
                d.delta.ok_or(ApiError::Internal)?,
                e.personal_delta,
                e.outcome_delta,
                clipped,
            )?;
        }
    }
    if rated.next().is_some() {
        return Err(ApiError::Internal);
    }
    let mut report = model.report();
    report["mean_outcome_weight"] = json!(mean(weights, model.all.n));
    Ok(report)
}

fn legacy_model(
    cohort: &Cohort,
    replay: &v1::ReplayOutput,
    cfg: &ScoringConfig,
    fixed: bool,
) -> Result<Value> {
    let mut model = Model::default();
    let mut state = HashMap::<&str, (f64, f64)>::new();
    let mut deltas = replay.deltas.iter().peekable();
    for (game, s) in cohort.games.iter().zip(&cohort.samples) {
        let prior = |p: &IngestParticipant| {
            state
                .get(p.puuid.as_str())
                .copied()
                .unwrap_or((v1::DEFAULT_MU, v1::DEFAULT_SIGMA))
        };
        let [blue, red] = [100, 200].map(|side| {
            game.participants
                .iter()
                .filter(|p| p.team_id == side)
                .map(prior)
                .collect::<Vec<_>>()
        });
        // Measure the V1 room forecast, not the differently scaled settlement probability.
        model.predict(s, v1::predict_win_prob(&blue, &red))?;
        // For attribution only, split the original movement at this same prior into
        // the unmodified outcome term and the V1 performance multiplier's increment.
        let strength = |team: &[(f64, f64)]| {
            team.iter().fold((0.0, 0.0), |(m, v), (mu, sigma)| {
                (m + mu, v + sigma.hypot(cfg.tau).powi(2) + v1::BETA.powi(2))
            })
        };
        let ((wm, wv), (lm, lv)) = if s.blue_win {
            (strength(&blue), strength(&red))
        } else {
            (strength(&red), strength(&blue))
        };
        let c = (wv + lv).sqrt();
        let pw = 1.0 / (1.0 + (-(wm - lm) / c).exp());
        let mut count = 0;
        while let Some(d) =
            deltas.next_if(|d| d.game_id == game.game_id && d.platform_id == game.platform_id)
        {
            let p = game
                .participants
                .iter()
                .find(|p| p.puuid == d.player_id)
                .ok_or(ApiError::Internal)?;
            let (mu, sigma) = state
                .insert(&d.player_id, (d.mu_after, d.sigma_after))
                .unwrap_or((v1::DEFAULT_MU, v1::DEFAULT_SIGMA));
            let residual = if p.win {
                1.0 - pw
            } else if fixed {
                pw - 1.0
            } else {
                -pw
            };
            let outcome = sigma.hypot(cfg.tau).powi(2) / c * residual;
            let extra = if cfg.perf_weight == 0.0 {
                0.0
            } else {
                d.mu_after - mu - outcome
            };
            model.impact.add(
                p.win,
                d.delta,
                extra * cfg.display_scale,
                outcome * cfg.display_scale,
                false,
            )?;
            count += 1;
        }
        if count
            != game
                .participants
                .iter()
                .filter(|p| replay.ratings.contains_key(&p.puuid))
                .count()
        {
            return Err(ApiError::Internal);
        }
    }
    if deltas.next().is_some() {
        return Err(ApiError::Internal);
    }
    Ok(model.report())
}

fn rank_changes(
    profiles: &[PlayerProfile],
    legacy: &v1::ReplayOutput,
    dynamic: &scoring::ReplayOutput,
) -> Result<Value> {
    let mut ranked: Vec<_> = profiles
        .iter()
        .filter(|p| legacy.ratings[&p.id].games_count >= v1::MIN_RANKED_GAMES)
        .collect();
    ranked.sort_by_key(|p| {
        let r = &legacy.ratings[&p.id];
        (
            std::cmp::Reverse(r.display_score),
            std::cmp::Reverse(r.games_count),
            &p.display_name,
            &p.id,
        )
    });
    let mut moved = 0;
    let mut max_shift = 0;
    for (i, p) in ranked.iter().enumerate() {
        let rank = dynamic.ratings[&p.id].rank.ok_or(ApiError::Internal)?;
        let shift = rank.abs_diff(i + 1);
        moved += usize::from(shift > 0);
        max_shift = max_shift.max(shift);
    }
    Ok(json!({"ranked":ranked.len(),"changed":moved,"max_shift":max_shift}))
}

fn compare(
    games: &[GameInput],
    accounts: &HashMap<String, String>,
    profiles: &[PlayerProfile],
    cfg: &ScoringConfig,
    legacy_cfg: &ScoringConfig,
) -> Result<Value> {
    let ids: Vec<_> = profiles.iter().map(|p| p.id.clone()).collect();
    let dynamic = scoring::replay(games, accounts, &ids, cfg);
    let mut ordered: Vec<_> = games.iter().map(|g| &g.game).collect();
    ordered.sort_by_key(|g| (g.game_creation_ms, g.game_id, &g.platform_id));
    let mut cohort = Cohort::default();
    let mut constant = Model::default();
    let mut archived = 0;
    let mut review = 0;
    if ordered.len() != dynamic.games.len() {
        return Err(ApiError::Internal);
    }
    for (src, g) in ordered.into_iter().zip(&dynamic.games) {
        if src.platform_id != g.platform_id || src.game_id != g.game_id {
            return Err(ApiError::Internal);
        }
        match g.decision.status {
            RatingStatus::Rated => cohort.add(src, g)?,
            RatingStatus::Archived => archived += 1,
            RatingStatus::Review => review += 1,
        }
    }
    for sample in &cohort.samples {
        constant.predict(sample, 0.5)?;
    }
    let identity = ids.iter().map(|id| (id.clone(), id.clone())).collect();
    let common = inputs(&cohort.games);
    let original = v1::replay_all_matches(&ids, &identity, &common, legacy_cfg);
    let fixed = v1::replay_with_residual_fix(&ids, &identity, &common, legacy_cfg);
    let control = |weight| {
        // Only in this offline ablation: a 100% outcome weight is not a valid
        // publishable rule. Eligibility, guest tracking, clipping and priors are identical.
        let variant = ScoringConfig {
            outcome_min: weight,
            outcome_max: weight,
            ..cfg.clone()
        };
        v2_model(
            &cohort,
            &scoring::replay(games, accounts, &ids, &variant),
            &variant,
        )
    };
    let models = json!({
        "constant_50":constant.report(),
        "v1":legacy_model(&cohort,&original,legacy_cfg,false)?,
        "v1_residual_fix":legacy_model(&cohort,&fixed,legacy_cfg,true)?,
        "outcome_only":control(1.0)?,"fixed_70_30":control(0.30)?,
        "dynamic_v2":v2_model(&cohort,&dynamic,cfg)?
    });
    Ok(
        json!({"input_games":games.len(),"rated_games":common.len(),"archived_games":archived,
        "review_games":review,"distinct_lineups":cohort.lineups.len(),
        "sessions":constant.sessions.len(),"models":models,"rank_changes_v1_to_v2":rank_changes(profiles,&original,&dynamic)?,
        "v2_styles":cohort.styles.report(),"rules":{"dynamic":cfg,"legacy":legacy_cfg}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_connection_cannot_write_even_with_query_only_disabled() {
        #[cfg(unix)]
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        #[cfg(not(unix))]
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("synthetic.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE fixture (n INTEGER); INSERT INTO fixture VALUES (1);")
            .unwrap();
        let db = open_copy(&path).unwrap();
        assert!(db.is_readonly(MAIN_DB).unwrap());
        let query_only: bool = db
            .pragma_query_value(None, "query_only", |r| r.get(0))
            .unwrap();
        assert!(query_only);
        db.execute_batch("PRAGMA query_only=OFF").unwrap();
        let err = db.execute("UPDATE fixture SET n=2", []).unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::ReadOnly));
    }

    #[test]
    fn legacy_forecast_uses_room_scale_and_only_later_games_see_the_residual_fix() {
        let cfg = ScoringConfig {
            tau: 0.2,
            perf_weight: 0.0,
            ..ScoringConfig::default()
        };
        let ids: Vec<_> = (0..10).map(|i| format!("fixture-{i}")).collect();
        let accounts = ids.iter().map(|id| (id.clone(), id.clone())).collect();
        let mut cohort = Cohort::default();
        for i in 0..3 {
            cohort.games.push(MatchIngestPayload {
                game_id: i as i64,
                participants: ids
                    .iter()
                    .enumerate()
                    .map(|(j, id)| IngestParticipant {
                        puuid: id.clone(),
                        team_id: if j < 5 { 100 } else { 200 },
                        win: j < 5,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
            cohort.samples.push(Sample {
                blue_win: true,
                session: i,
                groups: vec![],
            });
        }
        let inputs = inputs(&cohort.games);
        let original = v1::replay_all_matches(&ids, &accounts, &inputs, &cfg);
        let fixed = v1::replay_with_residual_fix(&ids, &accounts, &inputs, &cfg);
        let sigmoid = |x: f64| 1.0 / (1.0 + (-x).exp());
        let mut sigma2 = v1::DEFAULT_SIGMA.powi(2);
        let mut gaps = [0.0; 2];
        for i in 0..3 {
            let room_c =
                (10.0 * (sigma2 + v1::BETA.powi(2))).sqrt() * std::f64::consts::PI / 3.0_f64.sqrt();
            let u = sigma2 + cfg.tau.powi(2);
            let c = (10.0 * (u + v1::BETA.powi(2))).sqrt();
            let old_p = sigmoid(gaps[0] / c);
            for (version, (replay, residual_fixed)) in
                [(&original, false), (&fixed, true)].into_iter().enumerate()
            {
                let model = legacy_model(&cohort, replay, &cfg, residual_fixed).unwrap();
                let actual = model["sessions"][i]["mean_prediction"].as_f64().unwrap();
                assert!((actual - sigmoid(gaps[version] / room_c)).abs() < 1e-12);
                assert_eq!(model["impact"]["abs_personal_points"], 0.0);
            }
            // Each side has equal variance. Their second-game residuals are the
            // first to differ; that can only affect the forecast from game 3 on.
            gaps[0] += 5.0 * u / c;
            gaps[1] += 10.0 * u / c * (1.0 - sigmoid(gaps[1] / c));
            sigma2 = u * (1.0 - u / c.powi(2) / 2.0_f64.sqrt() * old_p * (1.0 - old_p));
        }
        assert!(gaps[0] > gaps[1]);
    }
}
