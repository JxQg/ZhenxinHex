-- 001 的明细是 V1 输入，不作为 V2 生效视图。所有新表在启动事务内创建。
-- 与旧版的 players/账号隔离。旧评分表引用 players ON DELETE CASCADE，不能再对其做名单编辑。
CREATE TABLE IF NOT EXISTS roster_people (
    id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS roster_accounts (
    puuid TEXT PRIMARY KEY, player_id TEXT NOT NULL REFERENCES roster_people(id) ON DELETE CASCADE,
    platform_id TEXT NOT NULL, game_name TEXT NOT NULL, tag_line TEXT NOT NULL,
    is_primary INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS roster_one_primary ON roster_accounts(player_id) WHERE is_primary=1;
CREATE INDEX IF NOT EXISTS roster_owner ON roster_accounts(player_id);
CREATE TABLE IF NOT EXISTS rating_rule_versions (
    id TEXT PRIMARY KEY, config_json TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rating_runs (
    id TEXT PRIMARY KEY, parent_id TEXT REFERENCES rating_runs(id),
    rule_version TEXT NOT NULL REFERENCES rating_rule_versions(id),
    input_revision INTEGER NOT NULL, created_at INTEGER NOT NULL, finished_at INTEGER,
    status TEXT NOT NULL CHECK (status IN ('queued','running','ready','published','failed','stale')),
    kind TEXT NOT NULL, reason TEXT NOT NULL, error TEXT,
    rollback_target TEXT REFERENCES rating_runs(id), diff_json TEXT
);
CREATE INDEX IF NOT EXISTS runs_by_time ON rating_runs(created_at DESC);
CREATE TABLE IF NOT EXISTS rating_publications (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), active_run_id TEXT NOT NULL REFERENCES rating_runs(id),
    input_revision INTEGER NOT NULL DEFAULT 0, roster_revision INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
-- 这里的快照不依赖可删除的 players，删除名单成员不能破坏既往发布版本。
CREATE TABLE IF NOT EXISTS rating_subjects (
    run_id TEXT NOT NULL REFERENCES rating_runs(id), subject_id TEXT NOT NULL,
    is_member INTEGER NOT NULL, display_name TEXT NOT NULL, note TEXT NOT NULL,
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    PRIMARY KEY(run_id,subject_id)
);
CREATE TABLE IF NOT EXISTS subject_accounts (
    run_id TEXT NOT NULL, puuid TEXT NOT NULL, subject_id TEXT NOT NULL, account_json TEXT NOT NULL,
    PRIMARY KEY(run_id,puuid), FOREIGN KEY(run_id,subject_id) REFERENCES rating_subjects(run_id,subject_id)
);
CREATE INDEX IF NOT EXISTS accounts_by_subject ON subject_accounts(run_id,subject_id);
CREATE TABLE IF NOT EXISTS rating_snapshots (
    run_id TEXT NOT NULL, subject_id TEXT NOT NULL, rating_json TEXT NOT NULL, stats_json TEXT NOT NULL,
    PRIMARY KEY(run_id,subject_id), FOREIGN KEY(run_id,subject_id) REFERENCES rating_subjects(run_id,subject_id)
);
CREATE VIEW IF NOT EXISTS rating_standings AS
    SELECT run_id,subject_id, json_extract(rating_json,'$.rank') AS rank,
           json_extract(rating_json,'$.displayScore') AS display_score
    FROM rating_snapshots JOIN rating_subjects USING(run_id,subject_id) WHERE is_member=1;

CREATE TABLE IF NOT EXISTS lobby_registrations (
    id TEXT PRIMARY KEY, platform_id TEXT NOT NULL, puuids_json TEXT NOT NULL,
    created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, role TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('open','matched','cancelled','ambiguous')),
    game_id INTEGER, UNIQUE(platform_id,game_id)
);
CREATE INDEX IF NOT EXISTS registration_candidates ON lobby_registrations(platform_id,puuids_json,created_at);
CREATE TABLE IF NOT EXISTS rating_registration_claims (
    run_id TEXT NOT NULL REFERENCES rating_runs(id), registration_id TEXT NOT NULL REFERENCES lobby_registrations(id),
    game_id INTEGER NOT NULL, PRIMARY KEY(run_id,registration_id)
);
CREATE TABLE IF NOT EXISTS match_revisions (
    id INTEGER PRIMARY KEY, platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    payload_json TEXT NOT NULL, created_at INTEGER NOT NULL, active INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY(platform_id,game_id) REFERENCES matches(platform_id,game_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS current_revision ON match_revisions(platform_id,game_id) WHERE active=1;
CREATE TABLE IF NOT EXISTS match_identity_overrides (
    platform_id TEXT NOT NULL, game_id INTEGER NOT NULL, participant_id INTEGER NOT NULL,
    subject_id TEXT NOT NULL, PRIMARY KEY(platform_id,game_id,participant_id),
    FOREIGN KEY(platform_id,game_id,participant_id) REFERENCES match_participants(platform_id,game_id,participant_id)
);
CREATE TABLE IF NOT EXISTS ingest_conflicts (
    id INTEGER PRIMARY KEY, platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    reason TEXT NOT NULL, payload_json TEXT NOT NULL, created_at INTEGER NOT NULL,
    resolved_at INTEGER, UNIQUE(platform_id,game_id,payload_json)
);
CREATE INDEX IF NOT EXISTS open_conflicts ON ingest_conflicts(platform_id,game_id,id) WHERE resolved_at IS NULL;
CREATE TABLE IF NOT EXISTS backfill_attempts (
    platform_id TEXT NOT NULL, game_id INTEGER NOT NULL, attempts INTEGER NOT NULL,
    PRIMARY KEY(platform_id,game_id)
);
CREATE TABLE IF NOT EXISTS rating_change_sets (
    id INTEGER PRIMARY KEY, change_key TEXT NOT NULL, change_json TEXT NOT NULL,
    created_at INTEGER NOT NULL, reason TEXT NOT NULL, published_run TEXT REFERENCES rating_runs(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS pending_changes ON rating_change_sets(change_key) WHERE published_run IS NULL;
CREATE TABLE IF NOT EXISTS match_decisions (
    run_id TEXT NOT NULL REFERENCES rating_runs(id), platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    revision_id INTEGER NOT NULL REFERENCES match_revisions(id), decision_json TEXT NOT NULL,
    manual_override INTEGER, registered INTEGER NOT NULL, overrides_json TEXT NOT NULL,
    rated INTEGER NOT NULL, PRIMARY KEY(run_id,platform_id,game_id)
);
CREATE TABLE IF NOT EXISTS rating_events (
    run_id TEXT NOT NULL, platform_id TEXT NOT NULL, game_id INTEGER NOT NULL, participant_id INTEGER NOT NULL,
    subject_id TEXT NOT NULL, delta_json TEXT NOT NULL,
    PRIMARY KEY(run_id,platform_id,game_id,participant_id), UNIQUE(run_id,platform_id,game_id,subject_id),
    FOREIGN KEY(run_id,platform_id,game_id) REFERENCES match_decisions(run_id,platform_id,game_id)
);
CREATE INDEX IF NOT EXISTS events_by_subject ON rating_events(run_id,subject_id);
CREATE TABLE IF NOT EXISTS match_contributions (
    run_id TEXT NOT NULL, platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    participant_id INTEGER NOT NULL, contribution_json TEXT NOT NULL,
    PRIMARY KEY(run_id,platform_id,game_id,participant_id),
    FOREIGN KEY(run_id,platform_id,game_id) REFERENCES match_decisions(run_id,platform_id,game_id)
);
CREATE TABLE IF NOT EXISTS admin_audit_log (
    id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, role TEXT NOT NULL,
    action TEXT NOT NULL, reason TEXT NOT NULL
);
