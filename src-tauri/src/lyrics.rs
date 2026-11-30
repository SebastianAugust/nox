//! Lyrics from LRCLIB (lrclib.net), a free community lyrics database with no
//! key or account. API: https://lrclib.net/docs (read 2026-11-30).
//!
//! Privacy: only the track's title, artist and duration (whole seconds) are
//! sent, and only while `lyrics_enabled` is on; the album, the player, the
//! position and anything else never leave the machine. The request carries
//! the shared client's User-Agent `Nox/<version>`.
//!
//! Each track is looked up once: the answer (synced, plain or none) is kept
//! in `lyrics_cache` (migration 0011) under a hash of artist + title +
//! duration. "None" is trusted for 7 days, then the track may be looked up
//! one more time. Errors (offline, rate limited, …) are not cached. Calls are
//! serialized, so two windows asking for a new track at once make one request,
//! and requests to LRCLIB are always one at a time, as its docs ask.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::http::{self, ApiError};

const BASE_URL: &str = "https://lrclib.net";
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long a "no lyrics" answer is trusted.
const NONE_TTL_DAYS: i64 = 7;
/// LRCLIB matches /api/get on the duration within ±2 s.
const NEAR_SECS: f64 = 2.0;
/// A search result this far off in duration is another version of the song:
/// its words may still fit, its timing does not, so only plain text is used.
const PLAIN_ONLY_SECS: f64 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Synced,
    Plain,
    None,
    /// Lyrics are switched off; nothing was looked up.
    Off,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Synced => "synced",
            Kind::Plain => "plain",
            Kind::None | Kind::Off => "none",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        match s {
            "synced" => Some(Kind::Synced),
            "plain" => Some(Kind::Plain),
            "none" => Some(Kind::None),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lyrics {
    pub kind: Kind,
    /// LRC text for synced, the words for plain, None otherwise.
    pub text: Option<String>,
}

impl Lyrics {
    fn none() -> Self {
        Lyrics { kind: Kind::None, text: None }
    }
    fn of(kind: Kind, text: &str) -> Self {
        Lyrics { kind, text: Some(text.to_string()) }
    }
}

/// One lookup at a time (see the module comment).
#[derive(Default)]
pub struct LyricsLock(pub tokio::sync::Mutex<()>);

// ── Pure parts (tested) ──────────────────────────────────────────────────────

fn normalise(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The duration LRCLIB is asked for: whole seconds.
pub fn duration_secs(duration_sec: f64) -> Option<u32> {
    let secs = duration_sec.round();
    (secs.is_finite() && (1.0..=3600.0).contains(&secs)).then_some(secs as u32)
}

/// The cache key: SHA-256 of "artist|title|seconds" after trimming, folding
/// spaces and lowercasing, so the same track from two players is one row.
pub fn cache_key(title: &str, artist: &str, secs: u32) -> String {
    let raw = format!("{}\u{1f}{}\u{1f}{}", normalise(artist), normalise(title), secs);
    Sha256::digest(raw.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn text_of(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Lyrics from one LRCLIB record: synced first, then plain. An instrumental
/// is "none". A record with neither is None (look further).
pub fn from_record(record: &Value) -> Option<Lyrics> {
    if let Some(synced) = text_of(&record["syncedLyrics"]) {
        return Some(Lyrics::of(Kind::Synced, synced));
    }
    if let Some(plain) = text_of(&record["plainLyrics"]) {
        return Some(Lyrics::of(Kind::Plain, plain));
    }
    record["instrumental"].as_bool().unwrap_or(false).then(Lyrics::none)
}

/// The best search result for a track of `secs` seconds: a record within
/// ±2 s (synced preferred); else plain text from the closest record within
/// 15 s; else none.
pub fn pick_search(results: &[Value], secs: u32) -> Lyrics {
    let off = |r: &Value| r["duration"].as_f64().map(|d| (d - secs as f64).abs()).unwrap_or(f64::MAX);
    let near: Vec<&Value> = results.iter().filter(|r| off(r) <= NEAR_SECS).collect();
    if let Some(r) = near.iter().find(|r| text_of(&r["syncedLyrics"]).is_some()) {
        return from_record(r).unwrap_or_else(Lyrics::none);
    }
    if let Some(r) = near.iter().find(|r| text_of(&r["plainLyrics"]).is_some()) {
        return Lyrics::of(Kind::Plain, text_of(&r["plainLyrics"]).unwrap_or_default());
    }
    results
        .iter()
        .filter(|r| off(r) <= PLAIN_ONLY_SECS && text_of(&r["plainLyrics"]).is_some())
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .map(|r| Lyrics::of(Kind::Plain, text_of(&r["plainLyrics"]).unwrap_or_default()))
        .unwrap_or_else(Lyrics::none)
}

// ── LRCLIB ───────────────────────────────────────────────────────────────────

async fn get(base: &str, path: &str, query: &[(&str, String)]) -> Result<Option<Value>, ApiError> {
    let response = http::client()
        .get(format!("{base}{path}"))
        .query(query)
        .timeout(TIMEOUT)
        .send()
        .await?;
    let status = response.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(http::from_status(status));
    }
    // LRCLIB answers malformed queries in plain text; that is not lyrics.
    let text = response.text().await?;
    serde_json::from_str(&text).map(Some).map_err(|_| ApiError::BadResponse)
}

/// Exact match first (`/api/get` with the duration), then a search by title
/// and artist. Only these three fields are ever sent.
pub async fn fetch(base: &str, title: &str, artist: &str, secs: u32) -> Result<Lyrics, ApiError> {
    let exact = get(
        base,
        "/api/get",
        &[
            ("track_name", title.to_string()),
            ("artist_name", artist.to_string()),
            ("duration", secs.to_string()),
        ],
    )
    .await?;
    if let Some(found) = exact.as_ref().and_then(from_record) {
        return Ok(found);
    }
    let results = get(
        base,
        "/api/search",
        &[("track_name", title.to_string()), ("artist_name", artist.to_string())],
    )
    .await?;
    Ok(match results {
        Some(Value::Array(list)) => pick_search(&list, secs),
        _ => Lyrics::none(),
    })
}

// ── Cache ────────────────────────────────────────────────────────────────────

fn stamp(now: chrono::DateTime<chrono::Utc>) -> String {
    now.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A cached answer, unless it is a "none" older than 7 days.
pub async fn cache_get(pool: &SqlitePool, key: &str, now: chrono::DateTime<chrono::Utc>) -> Option<Lyrics> {
    let (kind, text, fetched_at): (String, Option<String>, String) =
        sqlx::query_as("SELECT kind, lyrics, fetched_at FROM lyrics_cache WHERE key = ?")
            .bind(key)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
    let kind = Kind::parse(&kind)?;
    if kind == Kind::None {
        let at = chrono::NaiveDateTime::parse_from_str(&fetched_at, "%Y-%m-%d %H:%M:%S").ok()?.and_utc();
        if now - at > chrono::Duration::days(NONE_TTL_DAYS) {
            return None;
        }
    }
    Some(Lyrics { kind, text })
}

pub async fn cache_put(pool: &SqlitePool, key: &str, lyrics: &Lyrics, now: chrono::DateTime<chrono::Utc>) {
    let _ = sqlx::query("INSERT OR REPLACE INTO lyrics_cache (key, kind, lyrics, fetched_at) VALUES (?, ?, ?, ?)")
        .bind(key)
        .bind(lyrics.kind.as_str())
        .bind(&lyrics.text)
        .bind(stamp(now))
        .execute(pool)
        .await;
}

/// Cache first, then LRCLIB; the answer is cached (errors are not).
pub async fn lookup(
    pool: Option<&SqlitePool>,
    base: &str,
    title: &str,
    artist: &str,
    secs: u32,
) -> Result<Lyrics, ApiError> {
    let key = cache_key(title, artist, secs);
    let now = chrono::Utc::now();
    if let Some(pool) = pool {
        if let Some(hit) = cache_get(pool, &key, now).await {
            return Ok(hit);
        }
    }
    let found = fetch(base, title, artist, secs).await?;
    if let Some(pool) = pool {
        cache_put(pool, &key, &found, now).await;
    }
    Ok(found)
}

/// Lyrics for the current track. `{ kind: "off" }` without any request when
/// lyrics are switched off.
#[tauri::command]
pub async fn lyrics_get(
    app: tauri::AppHandle,
    lock: tauri::State<'_, LyricsLock>,
    title: String,
    artist: String,
    duration_sec: f64,
) -> Result<Lyrics, ApiError> {
    if crate::db::read_setting_async(&app, "lyrics_enabled").await.as_deref() == Some("false") {
        return Ok(Lyrics { kind: Kind::Off, text: None });
    }
    let (title, artist) = (title.trim(), artist.trim());
    let secs = duration_secs(duration_sec).ok_or(ApiError::Invalid)?;
    if title.is_empty() || artist.is_empty() || title.len() > 300 || artist.len() > 300 {
        return Err(ApiError::Invalid);
    }
    let _one_at_a_time = lock.0.lock().await;
    crate::db::with_pool(&app, async |pool| Some(lookup(Some(pool), BASE_URL, title, artist, secs).await))
        .await
        .unwrap_or(Err(ApiError::BadResponse))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // ── A fake LRCLIB on 127.0.0.1 ──

    type Seen = Arc<Mutex<Vec<String>>>;

    /// Answers by path: (path, status, body). Records each request head.
    async fn fake_lrclib(routes: Vec<(&'static str, u16, String)>) -> (String, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                log.lock().unwrap().push(head.clone());
                let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let path = target.split('?').next().unwrap_or("");
                let (status, body) = routes
                    .iter()
                    .find(|(p, _, _)| *p == path)
                    .map(|(_, s, b)| (*s, b.clone()))
                    .unwrap_or((404, String::new()));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (base, seen)
    }

    const NOT_FOUND: &str = r#"{"message":"Failed to find specified track","name":"TrackNotFound","statusCode":404}"#;

    fn record(duration: f64, synced: Option<&str>, plain: Option<&str>) -> Value {
        json!({
            "id": 1, "trackName": "Song", "artistName": "Band", "albumName": "Album",
            "duration": duration, "instrumental": false,
            "plainLyrics": plain, "syncedLyrics": synced
        })
    }

    fn query_keys(head: &str) -> Vec<String> {
        let target = head.split_whitespace().nth(1).unwrap_or("");
        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let mut keys: Vec<String> = query.split('&').filter_map(|kv| kv.split('=').next()).map(String::from).collect();
        keys.sort();
        keys
    }

    #[test]
    fn exact_match_sends_only_title_artist_and_duration() {
        tauri::async_runtime::block_on(async {
            let body = record(200.0, Some("[00:01.00]Hi"), Some("Hi")).to_string();
            let (base, seen) = fake_lrclib(vec![("/api/get", 200, body)]).await;
            let got = fetch(&base, "Song", "Band", 200).await.unwrap();
            assert_eq!(got, Lyrics::of(Kind::Synced, "[00:01.00]Hi"));
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].starts_with("GET /api/get?"));
            assert_eq!(query_keys(&seen[0]), ["artist_name", "duration", "track_name"]);
            assert!(seen[0].contains("duration=200"));
            let ua = seen[0].lines().find(|l| l.to_lowercase().starts_with("user-agent:")).unwrap();
            assert!(ua.contains("Nox/"), "{ua}");
        });
    }

    #[test]
    fn falls_back_to_search_when_the_exact_match_fails() {
        tauri::async_runtime::block_on(async {
            let results = json!([
                record(260.0, Some("[00:01.00]Live"), Some("Live")),
                record(201.0, None, Some("Words")),
            ])
            .to_string();
            let (base, seen) =
                fake_lrclib(vec![("/api/get", 404, NOT_FOUND.into()), ("/api/search", 200, results)]).await;
            let got = fetch(&base, "Song", "Band", 200).await.unwrap();
            assert_eq!(got, Lyrics::of(Kind::Plain, "Words"));
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert!(seen[1].starts_with("GET /api/search?"));
            // The search carries no duration, album or free-text query.
            assert_eq!(query_keys(&seen[1]), ["artist_name", "track_name"]);
        });
    }

    #[test]
    fn nothing_anywhere_is_none() {
        tauri::async_runtime::block_on(async {
            let (base, _) =
                fake_lrclib(vec![("/api/get", 404, NOT_FOUND.into()), ("/api/search", 200, "[]".into())]).await;
            assert_eq!(fetch(&base, "Song", "Band", 200).await.unwrap(), Lyrics::none());
        });
    }

    #[test]
    fn errors_are_reported_not_hidden() {
        tauri::async_runtime::block_on(async {
            let (base, _) = fake_lrclib(vec![("/api/get", 429, "{}".into())]).await;
            assert_eq!(fetch(&base, "Song", "Band", 200).await, Err(ApiError::RateLimited));
            let (base, _) = fake_lrclib(vec![("/api/get", 200, "Failed to deserialize".into())]).await;
            assert_eq!(fetch(&base, "Song", "Band", 200).await, Err(ApiError::BadResponse));
        });
    }

    #[test]
    fn reads_records() {
        assert_eq!(
            from_record(&record(1.0, Some("  [00:01.00]A "), Some("A"))),
            Some(Lyrics::of(Kind::Synced, "[00:01.00]A"))
        );
        assert_eq!(from_record(&record(1.0, Some(""), Some("A"))), Some(Lyrics::of(Kind::Plain, "A")));
        assert_eq!(from_record(&record(1.0, None, None)), None);
        let instrumental = json!({ "instrumental": true, "plainLyrics": null, "syncedLyrics": null });
        assert_eq!(from_record(&instrumental), Some(Lyrics::none()));
    }

    #[test]
    fn picks_search_results_by_duration() {
        let list = [
            record(205.0, Some("[00:01.00]Far"), Some("Far")),
            record(199.0, None, Some("Near plain")),
            record(201.5, Some("[00:01.00]Near"), Some("Near")),
        ];
        assert_eq!(pick_search(&list, 200), Lyrics::of(Kind::Synced, "[00:01.00]Near"));
        assert_eq!(pick_search(&list[..2], 200), Lyrics::of(Kind::Plain, "Near plain"));
        // Only another version: its words, never its timing.
        assert_eq!(pick_search(&list[..1], 200), Lyrics::of(Kind::Plain, "Far"));
        assert_eq!(pick_search(&list[..1], 300), Lyrics::none());
        assert_eq!(pick_search(&[], 200), Lyrics::none());
    }

    #[test]
    fn keys_and_durations() {
        assert_eq!(cache_key(" Song  Title", "BAND", 200), cache_key("song title", "band ", 200));
        assert_ne!(cache_key("Song", "Band", 200), cache_key("Song", "Band", 201));
        assert_eq!(cache_key("a", "b", 1).len(), 64);
        assert!(!cache_key("Song", "Band", 200).contains("song"));
        assert_eq!(duration_secs(199.6), Some(200));
        assert_eq!(duration_secs(0.2), None);
        assert_eq!(duration_secs(4000.0), None);
        assert_eq!(duration_secs(f64::NAN), None);
    }

    async fn migrated_pool() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for m in crate::migrations() {
            sqlx::raw_sql(m.sql).execute(&pool).await.unwrap();
        }
        pool
    }

    #[test]
    fn caches_answers_and_keeps_none_for_seven_days() {
        tauri::async_runtime::block_on(async {
            let pool = migrated_pool().await;
            let now = chrono::Utc::now();
            cache_put(&pool, "k1", &Lyrics::of(Kind::Synced, "[00:01.00]A"), now - chrono::Duration::days(400)).await;
            assert_eq!(cache_get(&pool, "k1", now).await, Some(Lyrics::of(Kind::Synced, "[00:01.00]A")));

            cache_put(&pool, "k2", &Lyrics::none(), now - chrono::Duration::days(6)).await;
            assert_eq!(cache_get(&pool, "k2", now).await, Some(Lyrics::none()));
            cache_put(&pool, "k2", &Lyrics::none(), now - chrono::Duration::days(8)).await;
            assert_eq!(cache_get(&pool, "k2", now).await, None);
            assert_eq!(cache_get(&pool, "missing", now).await, None);
        });
    }

    #[test]
    fn a_cached_track_is_not_fetched_again() {
        tauri::async_runtime::block_on(async {
            let pool = migrated_pool().await;
            let (base, seen) = fake_lrclib(vec![
                ("/api/get", 404, NOT_FOUND.into()),
                ("/api/search", 200, "[]".into()),
            ])
            .await;
            assert_eq!(lookup(Some(&pool), &base, "Song", "Band", 200).await.unwrap(), Lyrics::none());
            assert_eq!(seen.lock().unwrap().len(), 2);
            // Second play: from the cache, no request.
            assert_eq!(lookup(Some(&pool), &base, "song", "band", 200).await.unwrap(), Lyrics::none());
            assert_eq!(seen.lock().unwrap().len(), 2);
            // An error is not cached.
            let (bad, _) = fake_lrclib(vec![("/api/get", 503, "{}".into())]).await;
            assert!(lookup(Some(&pool), &bad, "Other", "Band", 200).await.is_err());
            let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lyrics_cache").fetch_one(&pool).await.unwrap();
            assert_eq!(rows, 1);
        });
    }

    #[test]
    fn migration_seeds_the_settings() {
        tauri::async_runtime::block_on(async {
            let pool = migrated_pool().await;
            for (key, value) in [
                ("nowplaying_enabled", "true"),
                ("lyrics_enabled", "true"),
                ("lyrics_offset_ms", "0"),
                ("nowplaying_in_pet", "false"),
            ] {
                let v: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                    .bind(key)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                assert_eq!(v, value, "{key}");
            }
        });
    }
}
