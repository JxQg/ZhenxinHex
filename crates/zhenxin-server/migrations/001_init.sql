PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS players (
    id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS player_accounts (
    puuid TEXT PRIMARY KEY, player_id TEXT NOT NULL REFERENCES players(id) ON DELETE CASCADE,
    platform_id TEXT NOT NULL, game_name TEXT NOT NULL, tag_line TEXT NOT NULL,
    is_primary INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS one_primary ON player_accounts(player_id) WHERE is_primary = 1;
CREATE INDEX IF NOT EXISTS owner ON player_accounts(player_id);
CREATE TABLE IF NOT EXISTS matches (
    platform_id TEXT NOT NULL, game_id INTEGER NOT NULL, game_creation_ms INTEGER NOT NULL,
    game_duration INTEGER NOT NULL, game_mode TEXT NOT NULL, game_type TEXT NOT NULL,
    queue_id INTEGER NOT NULL, map_id INTEGER NOT NULL, raw_detail_json TEXT NOT NULL,
    matched_roster_count INTEGER NOT NULL DEFAULT 0, is_valid_custom INTEGER NOT NULL DEFAULT 0,
    manual_override INTEGER, uploaded_by TEXT, created_at INTEGER NOT NULL,
    PRIMARY KEY (platform_id, game_id)
);
CREATE TABLE IF NOT EXISTS match_participants (
    platform_id TEXT NOT NULL, game_id INTEGER NOT NULL, participant_id INTEGER NOT NULL,
    puuid TEXT NOT NULL, resolved_player_id TEXT, team_id INTEGER NOT NULL, champion_id INTEGER NOT NULL,
    win INTEGER NOT NULL, kills INTEGER NOT NULL, deaths INTEGER NOT NULL, assists INTEGER NOT NULL,
    gold_earned INTEGER NOT NULL, damage_to_champions INTEGER NOT NULL,
    PRIMARY KEY (platform_id, game_id, participant_id),
    FOREIGN KEY (platform_id, game_id) REFERENCES matches(platform_id, game_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS participant_account ON match_participants(puuid);
CREATE INDEX IF NOT EXISTS participant_player ON match_participants(resolved_player_id, champion_id);
CREATE TABLE IF NOT EXISTS player_ratings (
    player_id TEXT PRIMARY KEY REFERENCES players(id) ON DELETE CASCADE,
    mu REAL NOT NULL, sigma REAL NOT NULL, display_score INTEGER NOT NULL, confidence TEXT NOT NULL,
    games_count INTEGER NOT NULL, wins INTEGER NOT NULL, losses INTEGER NOT NULL, last_delta INTEGER NOT NULL,
    stats_json TEXT NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS match_rating_deltas (
    platform_id TEXT NOT NULL, game_id INTEGER NOT NULL,
    player_id TEXT NOT NULL REFERENCES players(id) ON DELETE CASCADE,
    score_before INTEGER NOT NULL, score_after INTEGER NOT NULL, delta INTEGER NOT NULL,
    mu_after REAL NOT NULL, sigma_after REAL NOT NULL,
    PRIMARY KEY (platform_id, game_id, player_id),
    FOREIGN KEY (platform_id, game_id) REFERENCES matches(platform_id, game_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS delta_player ON match_rating_deltas(player_id);
CREATE TABLE IF NOT EXISTS server_settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
