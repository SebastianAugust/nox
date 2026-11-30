//! Cloud AI provider: Gemini (Google), through `generateContent` over HTTPS.
//! API reference: https://aistudio.google.com/api-reference/generate-content
//! (formerly ai.google.dev/api/generate-content; read 2026-11-30).
//!
//! Only this module touches the API key (`gemini_api_key` in Credential
//! Manager). It goes into the `x-goog-api-key` header and nowhere else: never
//! into a URL, an error, an event, a log or the database, and no command
//! returns it. Errors carry a kind and at most a status or a wait in seconds.
//!
//! Every call passes four gates before anything is sent, all in Rust:
//! 1. the provider is Gemini and this feature may use the cloud
//!    (`ai_provider`, `ai_cloud_<feature>`), else `aiOff`;
//! 2. a key is saved, else `noToken`;
//! 3. no pause is running (after a 429 or 402) and Nox's own pacing of
//!    `PER_MINUTE` calls per minute holds, else `cooldown` / `noCredit`;
//! 4. today's count in `ai_usage` is below `ai_daily_limit`, else
//!    `dailyLimit`. The count goes up before the request is sent.
//!
//! The frontend (`src/lib/ai*.ts`) falls back to the plain parser or a
//! static line on any error, so nothing depends on the provider.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use tauri::{async_runtime::JoinHandle, ipc::Channel, AppHandle, Manager, State};

use crate::http::{self, ApiError};
use crate::secrets;

pub const GEMINI_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
/// A fixed, stable flash-lite model with a free tier; never a "-latest" alias.
pub const DEFAULT_MODEL: &str = "gemini-3.5-flash-lite";
const TIMEOUT: Duration = Duration::from_secs(30);
/// Nox's own pacing, well under the free tier's per-minute limits.
pub const PER_MINUTE: usize = 10;
pub const DEFAULT_DAILY_LIMIT: u32 = 200;
const MAX_DAILY_LIMIT: u32 = 5_000;
/// After a 402 (no credit), how long before Nox tries again on its own.
/// Saving a key clears it sooner.
const NO_CREDIT_PAUSE_SECS: u64 = 30 * 60;
/// A 429 without any hint of when to come back.
const RATE_PAUSE_SECS: u64 = 60;
const MAX_TURNS: usize = 16;
const MAX_TEXT: usize = 12_000;

// ── Requests ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    Chat,
    Capture,
    Briefing,
    Steps,
    /// "Test connection" in Settings.
    Test,
}

impl Feature {
    /// The "send to cloud" switch for this feature.
    fn setting(self) -> Option<&'static str> {
        match self {
            Feature::Chat => Some("ai_cloud_chat"),
            Feature::Capture => Some("ai_cloud_capture"),
            Feature::Briefing => Some("ai_cloud_briefing"),
            Feature::Steps => Some("ai_cloud_steps"),
            Feature::Test => None,
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct Turn {
    /// "user" or "assistant".
    pub role: String,
    pub text: String,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GenRequest {
    pub feature: Feature,
    #[serde(default)]
    pub system: String,
    pub messages: Vec<Turn>,
    /// A JSON Schema: the answer must be JSON matching it.
    #[serde(default)]
    pub schema: Option<Value>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f64>,
}

fn validate(req: &GenRequest) -> Result<(), ApiError> {
    let ok = !req.messages.is_empty()
        && req.messages.len() <= MAX_TURNS
        && req.system.len() <= MAX_TEXT
        && req.messages.iter().all(|m| {
            (m.role == "user" || m.role == "assistant") && !m.text.trim().is_empty() && m.text.len() <= MAX_TEXT
        })
        && req.messages.last().is_some_and(|m| m.role == "user");
    ok.then_some(()).ok_or(ApiError::Invalid)
}

/// A model name safe to put in the URL path (`gemini-3.5-flash-lite`).
pub fn valid_model(name: &str) -> bool {
    (3..=80).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.' || c == '_')
}

/// The generateContent body. Assistant turns are Gemini's "model" role. A
/// schema becomes `responseMimeType: application/json` + `responseJsonSchema`.
pub fn body_for(req: &GenRequest) -> Value {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": if m.role == "assistant" { "model" } else { "user" },
                "parts": [{ "text": m.text }],
            })
        })
        .collect();
    let mut config = json!({ "maxOutputTokens": req.max_tokens.unwrap_or(1024).clamp(16, 4096) });
    if let Some(t) = req.temperature {
        config["temperature"] = json!(t.clamp(0.0, 2.0));
    }
    if let Some(schema) = &req.schema {
        config["responseMimeType"] = json!("application/json");
        config["responseJsonSchema"] = schema.clone();
    }
    let mut body = json!({ "contents": contents, "generationConfig": config });
    if !req.system.trim().is_empty() {
        body["systemInstruction"] = json!({ "parts": [{ "text": req.system }] });
    }
    body
}

// ── Responses ────────────────────────────────────────────────────────────────

/// The answer text in one response (or one streamed chunk): the first
/// candidate's text parts, leaving out thought summaries. None when the chunk
/// carries no text (a final usage-only chunk).
pub fn chunk_text(v: &Value) -> Option<String> {
    let parts = v["candidates"][0]["content"]["parts"].as_array()?;
    let text: String = parts
        .iter()
        .filter(|p| p["thought"].as_bool() != Some(true))
        .filter_map(|p| p["text"].as_str())
        .collect();
    (!text.is_empty()).then_some(text)
}

/// The full answer, or `badResponse` when Gemini blocked the prompt or sent
/// nothing usable.
pub fn text_of(v: &Value) -> Result<String, ApiError> {
    if v["promptFeedback"]["blockReason"].is_string() {
        return Err(ApiError::BadResponse);
    }
    chunk_text(v).filter(|t| !t.trim().is_empty()).ok_or(ApiError::BadResponse)
}

/// Seconds until the next midnight in Pacific time, when Gemini's daily
/// quotas reset ("RPD quotas reset at midnight Pacific time").
pub fn secs_to_pacific_midnight(now: chrono::DateTime<Utc>) -> u64 {
    let la = chrono_tz::America::Los_Angeles;
    let local = now.with_timezone(&la);
    let next = local.date_naive().succ_opt().and_then(|d| d.and_hms_opt(0, 0, 0));
    let Some(midnight) = next.and_then(|n| la.from_local_datetime(&n).earliest()) else {
        return 3_600;
    };
    (midnight.with_timezone(&Utc) - now).num_seconds().max(60) as u64
}

/// `retryDelay` ("17s") from a 429 body's RetryInfo detail.
fn retry_delay_of(body: &Value) -> Option<u64> {
    body["error"]["details"].as_array()?.iter().find_map(|d| {
        let s = d["retryDelay"].as_str()?;
        s.trim_end_matches('s').parse::<f64>().ok().map(|n| n.ceil().max(1.0) as u64)
    })
}

/// Map a failed answer to an error, plus how long to pause all calls.
/// The body is read only to tell cases apart; nothing of it is kept.
pub fn map_error(status: u16, body: &str, retry_after: Option<u64>, now: chrono::DateTime<Utc>) -> (ApiError, Option<u64>) {
    let lower = body.to_lowercase();
    match status {
        400 if lower.contains("api key")
            || lower.contains("api_key")
            || lower.contains("failed_precondition")
            || lower.contains("failed precondition") =>
        {
            (ApiError::Unauthorized, None)
        }
        // "models/x is not found for API version v1beta, or is not supported
        // for generateContent": the model, not the key.
        400 if lower.contains("model") => (ApiError::ModelUnsupported { status }, None),
        401 | 403 => (ApiError::Unauthorized, None),
        402 => (ApiError::NoCredit, Some(NO_CREDIT_PAUSE_SECS)),
        404 => (ApiError::ModelUnsupported { status }, None),
        429 => {
            let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let daily = lower.contains("quota_exceeded") || lower.contains("per day") || lower.contains("perday");
            let secs = retry_after
                .or_else(|| retry_delay_of(&json))
                .unwrap_or_else(|| if daily { secs_to_pacific_midnight(now) } else { RATE_PAUSE_SECS })
                .clamp(1, 24 * 3_600);
            (ApiError::Cooldown { seconds: secs }, Some(secs))
        }
        500..=599 => (ApiError::ProviderDown { status }, None),
        _ => (http::from_status(status), None),
    }
}

// ── Models ───────────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub display_name: String,
    /// Passes the allow-list (`is_stable_model`): shown by default.
    pub stable: bool,
}

/// Words in a model id that mark a model Nox cannot use for text: images,
/// speech, music, embeddings, robotics, research agents, video, live audio.
/// Applies even with "Show all models".
const NOT_TEXT: [&str; 19] = [
    "image", "imagen", "tts", "audio", "music", "lyria", "embedding", "embed", "robotics", "research", "veo",
    "aqa", "live", "transcribe", "translate", "genie", "computer-use", "learnlm", "nano-banana",
];

/// The allow-list for the default dropdown: a numbered stable Gemini text
/// model, `gemini-<n>[.<n>]-flash`, `-flash-lite` or `-pro`, optionally with a
/// three-digit version (`-001`). Code names (`gemini-4-hydrogen`), previews,
/// `-latest` aliases, `-customtools` and anything new and unusual fail it, so
/// they never appear on their own.
pub fn is_stable_model(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("gemini-") else { return false };
    let Some((version, tail)) = rest.split_once('-') else { return false };
    let numbered = |s: &str| !s.is_empty() && s.len() <= 3 && s.chars().all(|c| c.is_ascii_digit());
    let version_ok = match version.split_once('.') {
        Some((major, minor)) => numbered(major) && numbered(minor),
        None => numbered(version),
    };
    let base = match tail.rsplit_once('-') {
        Some((b, v)) if v.len() == 3 && v.chars().all(|c| c.is_ascii_digit()) => b,
        _ => tail,
    };
    version_ok && matches!(base, "flash" | "flash-lite" | "pro")
}

pub fn is_text_model(id: &str, methods: &[&str]) -> bool {
    methods.contains(&"generateContent") && valid_model(id) && !NOT_TEXT.iter().any(|w| id.contains(w))
}

/// The text models in one `models.list` page, by id. The method list is
/// `supportedGenerationMethods` (older examples call it `supportedActions`).
pub fn text_models(page: &Value) -> Vec<ModelInfo> {
    let Some(models) = page["models"].as_array() else { return Vec::new() };
    models
        .iter()
        .filter_map(|m| {
            let id = m["name"].as_str()?.trim_start_matches("models/");
            let methods: Vec<&str> = m["supportedGenerationMethods"]
                .as_array()
                .or(m["supportedActions"].as_array())?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            is_text_model(id, &methods).then(|| ModelInfo {
                id: id.to_string(),
                display_name: m["displayName"].as_str().unwrap_or(id).chars().take(80).collect(),
                stable: is_stable_model(id),
            })
        })
        .collect()
}

// ── Pacing and pauses (in memory) ────────────────────────────────────────────

#[derive(Default)]
struct Pacing {
    /// After a 429 or 402: no calls until then.
    paused_until: Option<(Instant, ApiError)>,
    recent: VecDeque<Instant>,
}

#[derive(Default)]
pub struct AiState {
    pacing: Mutex<Pacing>,
    streams: Mutex<HashMap<u32, JoinHandle<()>>>,
}

impl AiState {
    fn pacing(&self) -> std::sync::MutexGuard<'_, Pacing> {
        self.pacing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Refuse while paused or past the per-minute pace; else count this call.
    pub fn admit(&self, now: Instant) -> Result<(), ApiError> {
        let mut p = self.pacing();
        if let Some((until, err)) = &p.paused_until {
            if *until > now {
                return Err(match err {
                    ApiError::Cooldown { .. } => ApiError::Cooldown { seconds: (*until - now).as_secs().max(1) },
                    other => other.clone(),
                });
            }
            p.paused_until = None;
        }
        while p.recent.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
            p.recent.pop_front();
        }
        if p.recent.len() >= PER_MINUTE {
            let oldest = *p.recent.front().unwrap_or(&now);
            let wait = Duration::from_secs(60).saturating_sub(now.duration_since(oldest));
            return Err(ApiError::Cooldown { seconds: wait.as_secs().max(1) });
        }
        p.recent.push_back(now);
        Ok(())
    }

    fn pause(&self, now: Instant, secs: u64, err: ApiError) {
        self.pacing().paused_until = Some((now + Duration::from_secs(secs), err));
    }

    /// A new key: try again at once.
    fn clear(&self) {
        self.pacing().paused_until = None;
    }

    /// Seconds left in a pause, and what it is for.
    fn paused(&self, now: Instant) -> Option<(u64, ApiError)> {
        let p = self.pacing();
        let (until, err) = p.paused_until.as_ref()?;
        (*until > now).then(|| ((*until - now).as_secs().max(1), err.clone()))
    }
}

// ── Daily count ──────────────────────────────────────────────────────────────

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Count one call for `day`, unless `limit` calls were already made.
pub async fn take_call(pool: &SqlitePool, day: &str, limit: u32) -> Result<(), ApiError> {
    let done = sqlx::query(
        "INSERT INTO ai_usage (day, calls) VALUES (?, 1)
         ON CONFLICT(day) DO UPDATE SET calls = calls + 1 WHERE calls < ?",
    )
    .bind(day)
    .bind(limit.max(1))
    .execute(pool)
    .await
    .map_err(|_| ApiError::BadResponse)?;
    if done.rows_affected() == 0 {
        return Err(ApiError::DailyLimit);
    }
    Ok(())
}

pub async fn calls_on(pool: &SqlitePool, day: &str) -> u32 {
    sqlx::query_scalar::<_, i64>("SELECT calls FROM ai_usage WHERE day = ?")
        .bind(day)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0) as u32
}

// ── One call ─────────────────────────────────────────────────────────────────

/// Everything a call needs. Built from settings and Credential Manager in
/// the app, by hand in tests. Not `Debug`, so the key cannot be printed.
pub struct Ctx<'a> {
    pub base: &'a str,
    pub key: Option<String>,
    pub model: String,
    pub limit: u32,
    /// Provider is Gemini and this feature may go to the cloud.
    pub allowed: bool,
    pub pool: &'a SqlitePool,
    pub state: &'a AiState,
    pub timeout: Duration,
}

async fn admit(ctx: &Ctx<'_>) -> Result<String, ApiError> {
    if !ctx.allowed {
        return Err(ApiError::AiOff);
    }
    let key = ctx.key.clone().filter(|k| !k.is_empty()).ok_or(ApiError::NoToken)?;
    if !valid_model(&ctx.model) {
        return Err(ApiError::Invalid);
    }
    ctx.state.admit(Instant::now())?;
    take_call(ctx.pool, &today(), ctx.limit).await?;
    Ok(key)
}

async fn post(ctx: &Ctx<'_>, key: &str, url: String, body: &Value) -> Result<reqwest::Response, ApiError> {
    let response = http::client()
        .post(url)
        .header("x-goog-api-key", key)
        .timeout(ctx.timeout)
        .json(body)
        .send()
        .await?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(response);
    }
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let text = response.text().await.unwrap_or_default();
    let (err, pause) = map_error(status, &text, retry_after, Utc::now());
    if let Some(secs) = pause {
        ctx.state.pause(Instant::now(), secs, err.clone());
    }
    Err(err)
}

/// One whole answer (text, or JSON text when a schema is given).
pub async fn generate(ctx: &Ctx<'_>, req: &GenRequest) -> Result<String, ApiError> {
    validate(req)?;
    let key = admit(ctx).await?;
    let url = format!("{}/models/{}:generateContent", ctx.base, ctx.model);
    let response = post(ctx, &key, url, &body_for(req)).await?;
    let v: Value = response.json().await?;
    text_of(&v)
}

/// What a streamed answer sends to the window.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AiEvent {
    Text { text: String },
    Error { error: ApiError },
    End,
}

/// Take each complete server-sent event's `data:` JSON out of `buffer`.
pub fn drain_sse(buffer: &mut Vec<u8>) -> Vec<Value> {
    let mut out = Vec::new();
    loop {
        let end = buffer
            .windows(2)
            .position(|w| w == b"\n\n")
            .map(|p| (p, 2))
            .into_iter()
            .chain(buffer.windows(4).position(|w| w == b"\r\n\r\n").map(|p| (p, 4)))
            .min_by_key(|(p, _)| *p);
        let Some((pos, len)) = end else { break };
        let event: Vec<u8> = buffer.drain(..pos + len).collect();
        let text = String::from_utf8_lossy(&event);
        let data: String = text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            out.push(v);
        }
    }
    out
}

/// A streamed answer (`streamGenerateContent?alt=sse`). Without SSE framing
/// (a plain JSON array of chunks), the texts are sent once at the end.
pub async fn stream(ctx: &Ctx<'_>, req: &GenRequest, send: impl Fn(AiEvent)) {
    let fail = |error: ApiError| send(AiEvent::Error { error });
    if let Err(e) = validate(req) {
        return fail(e);
    }
    let key = match admit(ctx).await {
        Ok(k) => k,
        Err(e) => return fail(e),
    };
    let url = format!("{}/models/{}:streamGenerateContent?alt=sse", ctx.base, ctx.model);
    let mut response = match post(ctx, &key, url, &body_for(req)).await {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let mut buffer = Vec::new();
    let (mut sent, mut events) = (false, 0usize);
    loop {
        match response.chunk().await {
            Ok(Some(bytes)) => {
                buffer.extend_from_slice(&bytes);
                for v in drain_sse(&mut buffer) {
                    events += 1;
                    if v["promptFeedback"]["blockReason"].is_string() {
                        return fail(ApiError::BadResponse);
                    }
                    if let Some(text) = chunk_text(&v) {
                        sent = true;
                        send(AiEvent::Text { text });
                    }
                }
            }
            Ok(None) => break,
            Err(e) => return fail(e.into()),
        }
    }
    if events == 0 {
        // Not SSE: maybe one JSON array (or object) of chunks.
        let v: Value = serde_json::from_slice(&buffer).unwrap_or(Value::Null);
        let chunks = v.as_array().cloned().unwrap_or_else(|| vec![v]);
        for c in &chunks {
            if let Some(text) = chunk_text(c) {
                sent = true;
                send(AiEvent::Text { text });
            }
        }
    }
    if sent {
        send(AiEvent::End);
    } else {
        fail(ApiError::BadResponse);
    }
}

/// Every text model the key can use, by id.
pub async fn list_models(base: &str, key: &str, timeout: Duration) -> Result<Vec<ModelInfo>, ApiError> {
    let mut all = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..5 {
        let mut query = vec![("pageSize", "1000".to_string())];
        if let Some(t) = &token {
            query.push(("pageToken", t.clone()));
        }
        let response = http::client()
            .get(format!("{base}/models"))
            .header("x-goog-api-key", key)
            .query(&query)
            .timeout(timeout)
            .send()
            .await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let text = response.text().await.unwrap_or_default();
            return Err(map_error(status, &text, None, Utc::now()).0);
        }
        let page: Value = response.json().await?;
        all.extend(text_models(&page));
        token = page["nextPageToken"].as_str().filter(|t| !t.is_empty() && t.len() < 500).map(str::to_string);
        if token.is_none() {
            break;
        }
    }
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all.dedup_by(|a, b| a.id == b.id);
    Ok(all)
}

// ── Commands ─────────────────────────────────────────────────────────────────

struct Settings {
    provider: String,
    model: String,
    limit: u32,
}

pub fn parse_limit(v: Option<&str>) -> u32 {
    v.and_then(|s| s.trim().parse::<u32>().ok())
        .map(|n| n.clamp(1, MAX_DAILY_LIMIT))
        .unwrap_or(DEFAULT_DAILY_LIMIT)
}

async fn settings(app: &AppHandle) -> Settings {
    let get = |k: &'static str| crate::db::read_setting_async(app, k);
    let model = get("ai_gemini_model").await.filter(|m| valid_model(m)).unwrap_or_else(|| DEFAULT_MODEL.into());
    Settings {
        provider: get("ai_provider").await.unwrap_or_else(|| "gemini".into()),
        model,
        limit: parse_limit(get("ai_daily_limit").await.as_deref()),
    }
}

async fn allowed(app: &AppHandle, s: &Settings, feature: Feature) -> bool {
    if feature == Feature::Test {
        return true; // Settings' own button, with the key Bas just saved
    }
    if s.provider != "gemini" {
        return false;
    }
    match feature.setting() {
        Some(key) => crate::db::read_setting_async(app, key).await.as_deref() != Some("false"),
        None => true,
    }
}

async fn with_ctx<T>(
    app: &AppHandle,
    state: &AiState,
    feature: Feature,
    model: Option<String>,
    f: impl AsyncFnOnce(&Ctx<'_>) -> T,
) -> Option<T> {
    let s = settings(app).await;
    let allowed = allowed(app, &s, feature).await;
    let model = model.filter(|m| valid_model(m)).unwrap_or(s.model);
    crate::db::with_pool(app, async |pool| {
        let ctx = Ctx {
            base: GEMINI_BASE,
            key: secrets::get(secrets::GEMINI_API_KEY),
            model,
            limit: s.limit,
            allowed,
            pool,
            state,
            timeout: TIMEOUT,
        };
        Some(f(&ctx).await)
    })
    .await
}

#[tauri::command]
pub async fn ai_generate(app: AppHandle, state: State<'_, AiState>, request: GenRequest) -> Result<String, ApiError> {
    let feature = request.feature;
    with_ctx(&app, &state, feature, None, async |ctx| generate(ctx, &request).await)
        .await
        .unwrap_or(Err(ApiError::BadResponse))
}

#[tauri::command]
pub async fn ai_stream(
    app: AppHandle,
    state: State<'_, AiState>,
    request_id: u32,
    request: GenRequest,
    on_event: Channel<AiEvent>,
) -> Result<(), ApiError> {
    let handle = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let state = handle.state::<AiState>();
        let send = |e: AiEvent| {
            let _ = on_event.send(e);
        };
        let ran = with_ctx(&handle, &state, request.feature, None, async |ctx| stream(ctx, &request, send).await).await;
        if ran.is_none() {
            let _ = on_event.send(AiEvent::Error { error: ApiError::BadResponse });
        }
        state.streams.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
    });
    state.streams.lock().unwrap_or_else(|e| e.into_inner()).insert(request_id, task);
    Ok(())
}

#[tauri::command]
pub fn ai_cancel(state: State<'_, AiState>, request_id: u32) {
    if let Some(task) = state.streams.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id) {
        task.abort();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStatus {
    has_key: bool,
    model: String,
    calls_today: u32,
    daily_limit: u32,
    /// Seconds left in a pause after a 429 / 402, and which.
    paused_secs: Option<u64>,
    paused: Option<ApiError>,
}

/// Never the key: only whether one is saved.
#[tauri::command]
pub async fn ai_status(app: AppHandle, state: State<'_, AiState>) -> Result<AiStatus, ApiError> {
    let s = settings(&app).await;
    let calls = crate::db::with_pool(&app, async |pool| Some(calls_on(pool, &today()).await)).await.unwrap_or(0);
    let paused = state.paused(Instant::now());
    Ok(AiStatus {
        has_key: secrets::get(secrets::GEMINI_API_KEY).is_some(),
        model: s.model,
        calls_today: calls,
        daily_limit: s.limit,
        paused_secs: paused.as_ref().map(|(s, _)| *s),
        paused: paused.map(|(_, e)| e),
    })
}

/// A Gemini key is one printable word; AI Studio keys are about 39 characters.
pub fn check_key(key: &str) -> Result<&str, ApiError> {
    let key = key.trim();
    ((20..=200).contains(&key.len()) && key.chars().all(|c| c.is_ascii_graphic()))
        .then_some(key)
        .ok_or(ApiError::Invalid)
}

#[tauri::command]
pub fn ai_set_key(state: State<'_, AiState>, key: String) -> Result<(), ApiError> {
    let key = check_key(&key)?;
    secrets::store(secrets::GEMINI_API_KEY, key).map_err(|_| ApiError::Invalid)?;
    state.clear();
    Ok(())
}

#[tauri::command]
pub fn ai_clear_key(state: State<'_, AiState>) -> Result<(), ApiError> {
    secrets::forget(secrets::GEMINI_API_KEY).map_err(|_| ApiError::Invalid)?;
    state.clear();
    Ok(())
}

/// The model dropdown: text models only. Needs a key; not counted as a call.
#[tauri::command]
pub async fn ai_models() -> Result<Vec<ModelInfo>, ApiError> {
    let key = secrets::get(secrets::GEMINI_API_KEY).ok_or(ApiError::NoToken)?;
    list_models(GEMINI_BASE, &key, TIMEOUT).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    model: String,
    ms: u64,
}

/// "Test connection": one tiny call with the given (or saved) model.
#[tauri::command]
pub async fn ai_test(app: AppHandle, state: State<'_, AiState>, model: Option<String>) -> Result<TestResult, ApiError> {
    let request = GenRequest {
        feature: Feature::Test,
        system: String::new(),
        messages: vec![Turn { role: "user".into(), text: "Reply with the single word OK.".into() }],
        schema: None,
        max_tokens: Some(256),
        temperature: None,
    };
    with_ctx(&app, &state, Feature::Test, model, async |ctx| {
        let started = Instant::now();
        generate(ctx, &request).await.map(|_| TestResult {
            model: ctx.model.clone(),
            ms: started.elapsed().as_millis() as u64,
        })
    })
    .await
    .unwrap_or(Err(ApiError::BadResponse))
}

/// AI Studio's usage, billing and key pages, in the default browser. Only
/// these fixed addresses; nothing from the frontend reaches the command line.
#[tauri::command]
pub fn ai_open_page(page: String) -> Result<(), ApiError> {
    let url = match page.as_str() {
        "usage" => "https://aistudio.google.com/usage",
        "billing" => "https://aistudio.google.com/billing",
        "keys" => "https://aistudio.google.com/api-keys",
        _ => return Err(ApiError::Invalid),
    };
    std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(|_| ())
        .map_err(|_| ApiError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const KEY: &str = "AIzaFAKEkeyFORtestsONLY_0123456789abcd";

    // ── A fake Gemini on 127.0.0.1 ──

    #[derive(Clone)]
    struct Route {
        path: &'static str,
        status: u16,
        body: String,
        headers: Vec<(&'static str, String)>,
        delay_ms: u64,
    }

    fn route(path: &'static str, status: u16, body: impl Into<String>) -> Route {
        Route { path, status, body: body.into(), headers: Vec::new(), delay_ms: 0 }
    }

    type Seen = Arc<std::sync::Mutex<Vec<String>>>;

    async fn fake_gemini(routes: Vec<Route>) -> (String, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let routes = routes.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break p + 4;
                        }
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    while buf.len() < head_end + len {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    log.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
                    let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let path = target.split('?').next().unwrap_or("").to_string();
                    let r = routes
                        .iter()
                        .find(|r| path.ends_with(r.path))
                        .cloned()
                        .unwrap_or_else(|| route("", 404, "{}"));
                    if r.delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
                    }
                    let extra: String = r.headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                    let ctype = if r.body.starts_with("data:") { "text/event-stream" } else { "application/json" };
                    let reply = format!(
                        "HTTP/1.1 {} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{}",
                        r.status,
                        r.body.len(),
                        r.body
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        (base, seen)
    }

    async fn pool() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        for m in crate::migrations() {
            sqlx::raw_sql(m.sql).execute(&pool).await.unwrap();
        }
        pool
    }

    fn ctx<'a>(base: &'a str, pool: &'a SqlitePool, state: &'a AiState) -> Ctx<'a> {
        Ctx {
            base,
            key: Some(KEY.into()),
            model: DEFAULT_MODEL.into(),
            limit: 200,
            allowed: true,
            pool,
            state,
            timeout: Duration::from_secs(5),
        }
    }

    fn ask(feature: Feature, text: &str) -> GenRequest {
        GenRequest {
            feature,
            system: "You are Nox.".into(),
            messages: vec![Turn { role: "user".into(), text: text.into() }],
            schema: None,
            max_tokens: Some(200),
            temperature: Some(0.0),
        }
    }

    fn answer(text: &str) -> String {
        json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": text }] }, "finishReason": "STOP" }] })
            .to_string()
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(f)
    }

    #[test]
    fn a_json_call_sends_the_key_in_the_header_only_and_the_schema() {
        run(async {
            let (base, seen) = fake_gemini(vec![route(":generateContent", 200, answer(r#"{"intent":"todo"}"#))]).await;
            let (pool, state) = (pool().await, AiState::default());
            let mut req = ask(Feature::Capture, "ingetin besok bayar kos");
            req.schema = Some(json!({ "type": "object", "properties": { "intent": { "type": "string" } } }));
            let got = generate(&ctx(&base, &pool, &state), &req).await.unwrap();
            assert_eq!(got, r#"{"intent":"todo"}"#);
            let seen = seen.lock().unwrap();
            let raw = &seen[0];
            assert!(raw.starts_with("POST /v1beta/models/gemini-3.5-flash-lite:generateContent HTTP/1.1"), "{raw}");
            assert!(raw.to_lowercase().contains(&format!("x-goog-api-key: {}", KEY.to_lowercase())));
            let request_line = raw.lines().next().unwrap();
            assert!(!request_line.contains(KEY) && !request_line.contains("key="));
            let body: Value = serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert_eq!(body["generationConfig"]["responseMimeType"], "application/json");
            assert_eq!(body["generationConfig"]["responseJsonSchema"]["type"], "object");
            assert_eq!(body["systemInstruction"]["parts"][0]["text"], "You are Nox.");
            assert_eq!(body["contents"][0]["parts"][0]["text"], "ingetin besok bayar kos");
            assert_eq!(calls_on(&pool, &today()).await, 1);
        });
    }

    #[test]
    fn an_unusable_answer_is_bad_response() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            for body in [
                "not json".to_string(),
                json!({ "candidates": [] }).to_string(),
                json!({ "promptFeedback": { "blockReason": "SAFETY" } }).to_string(),
                // A thinking model that used every token: no text at all.
                json!({ "candidates": [{ "content": { "role": "model", "parts": [] }, "finishReason": "MAX_TOKENS" }] }).to_string(),
                json!({ "candidates": [{ "content": { "parts": [{ "text": "  " }] }, "finishReason": "STOP" }] }).to_string(),
                json!({ "candidates": [{ "content": { "parts": [{ "text": "plan", "thought": true }] } }] }).to_string(),
            ] {
                let (base, _) = fake_gemini(vec![route(":generateContent", 200, body)]).await;
                assert_eq!(generate(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi")).await, Err(ApiError::BadResponse));
            }
        });
    }

    #[test]
    fn maps_provider_errors() {
        let now = Utc::now();
        let bad_key = json!({ "error": { "code": 400, "message": "API key not valid. Please pass a valid API key.", "status": "INVALID_ARGUMENT" } }).to_string();
        assert_eq!(map_error(400, &bad_key, None, now), (ApiError::Unauthorized, None));
        assert_eq!(map_error(400, r#"{"error":{"status":"FAILED_PRECONDITION"}}"#, None, now).0, ApiError::Unauthorized);
        assert_eq!(map_error(400, r#"{"error":{"status":"INVALID_ARGUMENT"}}"#, None, now).0, ApiError::Http { status: 400 });
        assert_eq!(map_error(401, "", None, now).0, ApiError::Unauthorized);
        assert_eq!(map_error(403, "", None, now).0, ApiError::Unauthorized);
        assert_eq!(map_error(402, "", None, now), (ApiError::NoCredit, Some(NO_CREDIT_PAUSE_SECS)));
        assert_eq!(map_error(404, "", None, now).0, ApiError::ModelUnsupported { status: 404 });
        let unsupported = r#"{"error":{"code":400,"message":"models/gemini-4-hydrogen is not supported for generateContent","status":"INVALID_ARGUMENT"}}"#;
        assert_eq!(map_error(400, unsupported, None, now).0, ApiError::ModelUnsupported { status: 400 });
        assert_eq!(map_error(429, "", Some(30), now), (ApiError::Cooldown { seconds: 30 }, Some(30)));
        let delay = json!({ "error": { "code": 429, "details": [{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "17s" }] } }).to_string();
        assert_eq!(map_error(429, &delay, None, now).0, ApiError::Cooldown { seconds: 17 });
        assert_eq!(map_error(429, "{}", None, now).0, ApiError::Cooldown { seconds: RATE_PAUSE_SECS });
        let daily = map_error(429, r#"{"error":{"code":"quota_exceeded"}}"#, None, now).0;
        assert!(matches!(daily, ApiError::Cooldown { seconds } if seconds > RATE_PAUSE_SECS || seconds >= 60));
        assert_eq!(map_error(500, "", None, now).0, ApiError::ProviderDown { status: 500 });
        assert_eq!(map_error(503, "", None, now).0, ApiError::ProviderDown { status: 503 });
    }

    #[test]
    fn pacific_midnight() {
        // 2026-11-30 07:00 UTC = 23:00 PST, one hour to midnight.
        let now = Utc.with_ymd_and_hms(2026, 11, 30, 7, 0, 0).unwrap();
        assert_eq!(secs_to_pacific_midnight(now), 3_600);
        // 2026-07-01 06:30 UTC = 23:30 PDT.
        let summer = Utc.with_ymd_and_hms(2026, 7, 1, 6, 30, 0).unwrap();
        assert_eq!(secs_to_pacific_midnight(summer), 1_800);
    }

    #[test]
    fn errors_from_the_fake_server_and_no_retry_storm() {
        run(async {
            let pool = pool().await;
            for (status, body, want) in [
                (400, r#"{"error":{"message":"API key not valid"}}"#, ApiError::Unauthorized),
                (401, "{}", ApiError::Unauthorized),
                (403, r#"{"error":{"status":"PERMISSION_DENIED"}}"#, ApiError::Unauthorized),
                (500, "{}", ApiError::ProviderDown { status: 500 }),
                (404, r#"{"error":{"code":404,"message":"models/gemini-x is not found for API version v1beta"}}"#, ApiError::ModelUnsupported { status: 404 }),
                (400, r#"{"error":{"code":400,"message":"models/gemini-x does not support responseJsonSchema"}}"#, ApiError::ModelUnsupported { status: 400 }),
            ] {
                let state = AiState::default();
                let (base, _) = fake_gemini(vec![route(":generateContent", status, body)]).await;
                assert_eq!(generate(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi")).await, Err(want));
            }

            // 402: no credit, and no second request.
            let state = AiState::default();
            let (base, seen) = fake_gemini(vec![route(":generateContent", 402, r#"{"error":{"code":"payment_required"}}"#)]).await;
            let c = ctx(&base, &pool, &state);
            assert_eq!(generate(&c, &ask(Feature::Capture, "a")).await, Err(ApiError::NoCredit));
            assert_eq!(generate(&c, &ask(Feature::Capture, "b")).await, Err(ApiError::NoCredit));
            assert_eq!(seen.lock().unwrap().len(), 1);

            // 429 with Retry-After: paused for that long, nothing sent meanwhile.
            let state = AiState::default();
            let mut r = route(":generateContent", 429, r#"{"error":{"code":"rate_limit_exceeded"}}"#);
            r.headers.push(("Retry-After", "45".into()));
            let (base, seen) = fake_gemini(vec![r]).await;
            let c = ctx(&base, &pool, &state);
            assert_eq!(generate(&c, &ask(Feature::Chat, "a")).await, Err(ApiError::Cooldown { seconds: 45 }));
            assert!(matches!(generate(&c, &ask(Feature::Chat, "b")).await, Err(ApiError::Cooldown { seconds }) if seconds <= 45));
            assert_eq!(seen.lock().unwrap().len(), 1);
            // A new key clears the pause.
            state.clear();
            assert!(state.paused(Instant::now()).is_none());
        });
    }

    #[test]
    fn a_slow_provider_times_out() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            let mut r = route(":generateContent", 200, answer("late"));
            r.delay_ms = 1_500;
            let (base, _) = fake_gemini(vec![r]).await;
            let mut c = ctx(&base, &pool, &state);
            c.timeout = Duration::from_millis(300);
            assert_eq!(generate(&c, &ask(Feature::Chat, "hi")).await, Err(ApiError::Timeout));
        });
    }

    #[test]
    fn the_daily_limit_stops_calls_before_sending() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            let (base, seen) = fake_gemini(vec![route(":generateContent", 200, answer("ok"))]).await;
            let mut c = ctx(&base, &pool, &state);
            c.limit = 2;
            assert!(generate(&c, &ask(Feature::Chat, "1")).await.is_ok());
            assert!(generate(&c, &ask(Feature::Chat, "2")).await.is_ok());
            assert_eq!(generate(&c, &ask(Feature::Chat, "3")).await, Err(ApiError::DailyLimit));
            assert_eq!(seen.lock().unwrap().len(), 2);
            assert_eq!(calls_on(&pool, &today()).await, 2);
            // Another day starts at zero.
            assert!(take_call(&pool, "2000-01-01", 2).await.is_ok());
        });
    }

    #[test]
    fn off_or_without_a_key_nothing_is_sent() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            let (base, seen) = fake_gemini(vec![route(":generateContent", 200, answer("ok"))]).await;
            let mut c = ctx(&base, &pool, &state);
            c.allowed = false;
            assert_eq!(generate(&c, &ask(Feature::Chat, "hi")).await, Err(ApiError::AiOff));
            c.allowed = true;
            c.key = None;
            assert_eq!(generate(&c, &ask(Feature::Chat, "hi")).await, Err(ApiError::NoToken));
            assert!(seen.lock().unwrap().is_empty());
            assert_eq!(calls_on(&pool, &today()).await, 0);
        });
    }

    #[test]
    fn paces_calls_per_minute() {
        let state = AiState::default();
        let t0 = Instant::now();
        for i in 0..PER_MINUTE {
            assert!(state.admit(t0 + Duration::from_secs(i as u64)).is_ok());
        }
        assert!(matches!(state.admit(t0 + Duration::from_secs(20)), Err(ApiError::Cooldown { seconds: 40 })));
        assert!(state.admit(t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn streams_server_sent_events() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            let sse = format!(
                "data: {}\r\n\r\ndata: {}\r\n\r\ndata: {}\r\n\r\n",
                answer("Hai, "),
                answer("ada apa?"),
                json!({ "candidates": [{ "finishReason": "STOP" }], "usageMetadata": {} })
            );
            let (base, seen) = fake_gemini(vec![route(":streamGenerateContent", 200, sse)]).await;
            let events = std::sync::Mutex::new(Vec::new());
            stream(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi"), |e| events.lock().unwrap().push(e)).await;
            assert_eq!(
                events.into_inner().unwrap(),
                vec![AiEvent::Text { text: "Hai, ".into() }, AiEvent::Text { text: "ada apa?".into() }, AiEvent::End]
            );
            assert!(seen.lock().unwrap()[0].contains(":streamGenerateContent?alt=sse"));

            // Plain JSON array instead of SSE.
            let array = format!("[{},{}]", answer("A"), answer("B"));
            let (base, _) = fake_gemini(vec![route(":streamGenerateContent", 200, array)]).await;
            let events = std::sync::Mutex::new(Vec::new());
            stream(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi"), |e| events.lock().unwrap().push(e)).await;
            assert_eq!(events.into_inner().unwrap().len(), 3);

            // An error arrives as one Error event.
            let (base, _) = fake_gemini(vec![route(":streamGenerateContent", 503, "{}")]).await;
            let events = std::sync::Mutex::new(Vec::new());
            stream(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi"), |e| events.lock().unwrap().push(e)).await;
            assert_eq!(events.into_inner().unwrap(), vec![AiEvent::Error { error: ApiError::ProviderDown { status: 503 } }]);
        });
    }

    #[test]
    fn splits_sse_across_chunks() {
        let mut buf = b"data: {\"a\":1}\n\ndata: {\"b\"".to_vec();
        assert_eq!(drain_sse(&mut buf), vec![json!({ "a": 1 })]);
        buf.extend_from_slice(b":2}\n\n");
        assert_eq!(drain_sse(&mut buf), vec![json!({ "b": 2 })]);
        assert!(buf.is_empty());
    }

    #[test]
    fn the_dropdown_lists_only_text_models() {
        let page = json!({ "models": [
            { "name": "models/gemini-3.5-flash-lite", "displayName": "Gemini 3.5 Flash-Lite", "supportedGenerationMethods": ["generateContent", "countTokens"] },
            { "name": "models/gemini-3.8-flash", "displayName": "Gemini 3.8 Flash", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.1-flash-image", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.1-flash-tts-preview", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.8-flash-native-audio", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/lyria-3-music", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-embedding-2", "supportedGenerationMethods": ["embedContent"] },
            { "name": "models/text-embedding-004", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-robotics-er-2", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/deep-research-pro", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.1-flash-live-preview", "supportedGenerationMethods": ["bidiGenerateContent"] },
            { "name": "models/veo-4", "supportedGenerationMethods": ["predictLongRunning"] },
            { "name": "models/gemma-4-12b-it", "displayName": "Gemma 4 12B", "supportedActions": ["generateContent"] },
        ]});
        let ids: Vec<String> = text_models(&page).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["gemini-3.5-flash-lite", "gemini-3.8-flash", "gemma-4-12b-it"]);
        let stable: Vec<String> = text_models(&page).into_iter().filter(|m| m.stable).map(|m| m.id).collect();
        assert_eq!(stable, ["gemini-3.5-flash-lite", "gemini-3.8-flash"]);
    }

    #[test]
    fn the_allow_list_takes_only_numbered_stable_text_models() {
        for id in ["gemini-3.5-flash-lite", "gemini-2.5-flash-lite", "gemini-3.8-flash", "gemini-3.6-flash", "gemini-2.5-pro", "gemini-2.0-flash-001", "gemini-4-flash"] {
            assert!(is_stable_model(id), "{id}");
        }
        for id in [
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-3-flash-preview",
            "gemini-3.1-pro-preview",
            "gemini-2.5-flash-lite-preview-09-2025",
            "gemini-3.5-flash-lite-customtools",
            "gemini-flash-latest",
            "gemini-3.1-flash-image",
            "gemini-3.1-flash-tts-preview",
            "gemini-3.8-omni-flash",
            "gemini-3-antigravity",
            "gemini-exp-1206",
            "gemma-4-12b-it",
            "nano-banana-pro",
            "gemini-3.5-flash-lite-0001",
        ] {
            assert!(!is_stable_model(id), "{id}");
        }
    }

    #[test]
    fn lists_models_across_pages() {
        run(async {
            let page = json!({ "models": [{ "name": "models/gemini-3.5-flash-lite", "supportedGenerationMethods": ["generateContent"] }] });
            let (base, seen) = fake_gemini(vec![route("/models", 200, page.to_string())]).await;
            let models = list_models(&base, KEY, Duration::from_secs(5)).await.unwrap();
            assert_eq!(
                models,
                vec![ModelInfo { id: "gemini-3.5-flash-lite".into(), display_name: "gemini-3.5-flash-lite".into(), stable: true }]
            );
            let raw = &seen.lock().unwrap()[0];
            assert!(raw.starts_with("GET /v1beta/models?pageSize=1000"));
            assert!(!raw.lines().next().unwrap().contains(KEY));
            let (base, _) = fake_gemini(vec![route("/models", 403, "{}")]).await;
            assert_eq!(list_models(&base, KEY, Duration::from_secs(5)).await, Err(ApiError::Unauthorized));
        });
    }

    #[test]
    fn the_key_never_leaks_into_errors_or_events() {
        run(async {
            let (pool, state) = (pool().await, AiState::default());
            // A provider that echoes the key back in its error body.
            let echo = format!(r#"{{"error":{{"message":"API key not valid: {KEY}"}}}}"#);
            let (base, _) = fake_gemini(vec![route(":generateContent", 400, echo.clone()), route(":streamGenerateContent", 400, echo)]).await;
            let err = generate(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi")).await.unwrap_err();
            assert!(!serde_json::to_string(&err).unwrap().contains(KEY));
            assert!(!format!("{err:?}").contains(KEY));
            let events = std::sync::Mutex::new(Vec::new());
            stream(&ctx(&base, &pool, &state), &ask(Feature::Chat, "hi"), |e| events.lock().unwrap().push(e)).await;
            assert!(!serde_json::to_string(&*events.lock().unwrap()).unwrap().contains(KEY));
        });
    }

    #[test]
    fn nothing_in_this_module_logs() {
        let src = include_str!("ai.rs");
        for banned in [format!("{}ln!(", "print"), format!("e{}ln!(", "print"), format!("{}!(", "dbg"), format!("{}::", "log")] {
            assert!(!src.contains(&banned), "ai.rs must not use {banned}");
        }
    }

    #[test]
    fn checks_inputs() {
        assert!(valid_model("gemini-3.5-flash-lite"));
        assert!(!valid_model("../models"));
        assert!(!valid_model("Gemini 3"));
        assert!(check_key(KEY).is_ok());
        assert!(check_key("short").is_err());
        assert!(check_key("AIza with spaces inside of it ok?").is_err());
        assert_eq!(parse_limit(Some("50")), 50);
        assert_eq!(parse_limit(Some("0")), 1);
        assert_eq!(parse_limit(Some("x")), DEFAULT_DAILY_LIMIT);
        assert_eq!(parse_limit(None), DEFAULT_DAILY_LIMIT);
        let mut req = ask(Feature::Chat, "hi");
        assert!(validate(&req).is_ok());
        req.messages.push(Turn { role: "assistant".into(), text: "yo".into() });
        assert_eq!(validate(&req), Err(ApiError::Invalid)); // must end with the user
        req.messages[0].role = "system".into();
        assert_eq!(validate(&req), Err(ApiError::Invalid));
    }

    #[test]
    fn migration_seeds_gemini_as_the_default() {
        run(async {
            let pool = pool().await;
            for (key, value) in [
                ("ai_provider", "gemini"),
                ("ai_gemini_model", DEFAULT_MODEL),
                ("ai_daily_limit", "200"),
                ("ai_cloud_chat", "true"),
                ("ai_cloud_capture", "true"),
                ("ai_cloud_briefing", "true"),
                ("ai_cloud_steps", "true"),
            ] {
                let v: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?").bind(key).fetch_one(&pool).await.unwrap();
                assert_eq!(v, value, "{key}");
            }
            assert!(!DEFAULT_MODEL.contains("latest"));
        });
    }
}
