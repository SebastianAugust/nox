-- Now playing and lyrics (queue step 06).
--
-- lyrics_cache: one row per track Nox looked up on LRCLIB, so a song is never
-- fetched again on the next play. key: SHA-256 (hex) of the normalised
-- "artist|title|duration in seconds", so the table cannot be read back as a
-- list of titles. kind: 'synced' (LRC text), 'plain' (text) or 'none' (no
-- lyrics found; lyrics is NULL). A 'none' row is trusted for 7 days, then
-- the track may be looked up once more. fetched_at: UTC "YYYY-MM-DD HH:MM:SS".
CREATE TABLE IF NOT EXISTS lyrics_cache (
  key TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('synced', 'plain', 'none')),
  lyrics TEXT,
  fetched_at TEXT NOT NULL
);

-- Read what is playing from Windows (on), look up lyrics (on), shift lyrics
-- by this many milliseconds (positive = lines show earlier), and the small
-- strip under the pet (off).
INSERT OR IGNORE INTO settings (key, value) VALUES ('nowplaying_enabled', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('lyrics_enabled', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('lyrics_offset_ms', '0');
INSERT OR IGNORE INTO settings (key, value) VALUES ('nowplaying_in_pet', 'false');
