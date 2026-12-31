-- 旧批次没有赛季行。赛季边界、归属、能力与评分批次一同发布，不修改原战报。
CREATE TABLE IF NOT EXISTS rating_run_seasons (
    run_id TEXT NOT NULL REFERENCES rating_runs(id),
    season_id INTEGER NOT NULL CHECK (season_id >= 0),
    start_ms INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms INTEGER CHECK (end_ms > start_ms),
    scheduled_end_ms INTEGER CHECK (scheduled_end_ms IS NULL OR
        (season_id = 0 AND end_ms IS NOT NULL AND scheduled_end_ms > end_ms)),
    min_duration_secs INTEGER NOT NULL CHECK (min_duration_secs BETWEEN 420 AND 86400),
    updated_at INTEGER NOT NULL, reason TEXT NOT NULL,
    PRIMARY KEY (run_id,season_id), UNIQUE (run_id,start_ms)
);
CREATE VIEW IF NOT EXISTS seasons AS
    SELECT s.* FROM rating_run_seasons s JOIN rating_publications p ON p.active_run_id=s.run_id;

CREATE TABLE IF NOT EXISTS match_season_assignments (
    run_id TEXT NOT NULL, platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    season_id INTEGER NOT NULL, ended_ms INTEGER NOT NULL CHECK (ended_ms > 0),
    PRIMARY KEY (run_id,platform_id,game_id),
    FOREIGN KEY (run_id,platform_id,game_id) REFERENCES match_decisions(run_id,platform_id,game_id),
    FOREIGN KEY (run_id,season_id) REFERENCES rating_run_seasons(run_id,season_id)
);
CREATE INDEX IF NOT EXISTS matches_by_season ON match_season_assignments(run_id,season_id,ended_ms);

CREATE TABLE IF NOT EXISTS season_rating_snapshots (
    run_id TEXT NOT NULL, season_id INTEGER NOT NULL CHECK (season_id > 0), subject_id TEXT NOT NULL,
    rating_json TEXT NOT NULL, stats_json TEXT NOT NULL,
    PRIMARY KEY (run_id,season_id,subject_id),
    FOREIGN KEY (run_id,season_id) REFERENCES rating_run_seasons(run_id,season_id)
);
