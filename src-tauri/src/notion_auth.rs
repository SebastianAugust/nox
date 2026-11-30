//! "Connect Notion": OAuth for a public Notion integration, and the one place
//! that decides which Notion token a request uses.
//!
//! OAuth (Authorization Code, loopback redirect; Notion has no PKCE):
//!   - Bas creates his own public integration once (docs/NOTION_SETUP.md) and
//!     pastes its client id and secret into Nox. Both go to Windows
//!     Credential Manager; no command ever returns them.
//!   - Connect opens the system browser at Notion's consent page with a
//!     random `state` and listens once on a fixed port for
//!     `http://localhost:47821/callback` (Notion matches redirect URIs
//!     exactly and refuses IP addresses, so the port is fixed and the host
//!     is `localhost`; the listener binds 127.0.0.1 and, when it can, ::1).
//!   - The code is exchanged here, in Rust, with HTTP Basic auth
//!     (client id:secret). The access token and the refresh token (when
//!     Notion sends one) live only in Credential Manager.
//!   - Nothing here logs, and errors are `ApiError` kinds: no token, secret,
//!     code or URL ever reaches the frontend or a log.
//!
//! Token choice for every Notion request (`with_token`): the OAuth token
//! when there is one, else the manual internal-integration token. When
//! Notion rejects the OAuth token (401/403), Nox refreshes it once (or, with
//! no refresh token, asks `/users/me` whether the token itself is dead). A
//! refused refresh or a dead token ends the login ("log in again") and the
//! request falls back to the manual token when one is saved. A request
//! rejected after a successful refresh is an access problem (page not
//! shared, missing capability), not a dead login, and is returned as is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};

use crate::db;
use crate::http::{self, ApiError};
use crate::secrets;

const AUTH_URL: &str = "https://api.notion.com/v1/oauth/authorize";
const TOKEN_URL: &str = "https://api.notion.com/v1/oauth/token";
const REVOKE_URL: &str = "https://api.notion.com/v1/oauth/revoke";
const API_URL: &str = "https://api.notion.com/v1";
/// The OAuth endpoints are documented for this version; the data API keeps
/// the version `notion.rs` was written against.
const OAUTH_VERSION: &str = "2026-03-11";
const API_VERSION: &str = "2022-06-28";

/// Fixed: Notion compares the redirect URI exactly, port included.
pub const PORT: u16 = 47821;
pub const CALLBACK_PATH: &str = "/callback";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_SEARCH_PAGES: usize = 10;

pub fn redirect_uri() -> String {
    format!("http://localhost:{PORT}{CALLBACK_PATH}")
}

/// Where requests go; tests point these at a local mock server.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub token: String,
    pub revoke: String,
    pub api: String,
}

fn live() -> Endpoints {
    Endpoints { token: TOKEN_URL.into(), revoke: REVOKE_URL.into(), api: API_URL.into() }
}

// ── Where tokens are kept ──

/// Credential Manager in the app, a map in tests.
pub trait Store: Sync {
    fn get(&self, name: &str) -> Option<String>;
    fn set(&self, name: &str, value: &str) -> Result<(), ApiError>;
    fn forget(&self, name: &str);
}

struct Vault;

impl Store for Vault {
    fn get(&self, name: &str) -> Option<String> {
        secrets::get(name)
    }
    fn set(&self, name: &str, value: &str) -> Result<(), ApiError> {
        secrets::store(name, value).map_err(|_| ApiError::Invalid)
    }
    fn forget(&self, name: &str) {
        let _ = secrets::forget(name);
    }
}

/// The public integration's credentials (from Bas's own integration).
struct Client {
    id: String,
    secret: String,
}

fn client_of(store: &impl Store) -> Option<Client> {
    Some(Client { id: store.get(secrets::NOTION_CLIENT_ID)?, secret: store.get(secrets::NOTION_CLIENT_SECRET)? })
}

fn plain(v: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&v.len()) && v.chars().all(|c| c.is_ascii_graphic())
}

/// Check the two setup fields. A pasted integration token in the client id
/// field is refused (it would never work there, and it is a secret).
fn check_client(id: &str, secret: &str) -> Result<(String, String), ApiError> {
    let (id, secret) = (id.trim(), secret.trim());
    if !plain(id, 8, 100) || !plain(secret, 8, 200) || id.starts_with("secret_") || id.starts_with("ntn_") || id == secret {
        return Err(ApiError::Invalid);
    }
    Ok((id.to_string(), secret.to_string()))
}

// ── State shown in the UI (settings, never secrets) ──

const STATE_KEY: &str = "notion_auth_state";
const WORKSPACE_KEY: &str = "notion_auth_workspace";
const ACCOUNT_KEY: &str = "notion_auth_account";

async fn set_state(app: &AppHandle, state: &str, who: Option<(&str, &str)>) {
    db::write_setting_async(app, STATE_KEY, state).await;
    if let Some((workspace, account)) = who {
        db::write_setting_async(app, WORKSPACE_KEY, workspace).await;
        db::write_setting_async(app, ACCOUNT_KEY, account).await;
    }
    let _ = app.emit("notion:auth", ());
}

fn needs_login(connected: bool, state: Option<&str>) -> bool {
    !connected && state == Some("expired")
}

static LOGIN_RUNNING: AtomicBool = AtomicBool::new(false);
/// One refresh at a time: Notion rotates the refresh token, so two parallel
/// refreshes would make the second one fail and end a good login.
static REFRESHING: Mutex<()> = Mutex::const_new(());

// ── Authorization URL and the redirect ──

fn auth_url(client_id: &str, redirect: &str, state: &str) -> Result<reqwest::Url, ApiError> {
    reqwest::Url::parse_with_params(
        AUTH_URL,
        &[("client_id", client_id), ("response_type", "code"), ("owner", "user"), ("redirect_uri", redirect), ("state", state)],
    )
    .map_err(|_| ApiError::Invalid)
}

/// Read the redirect's request line. `Ok(None)`: not the redirect (a favicon,
/// another path), keep waiting. Errors: Bas cancelled (`unauthorized`), or a
/// wrong/missing state (`invalid`).
fn parse_callback(request: &str, state: &str) -> Result<Option<String>, ApiError> {
    let line = request.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let (Some("GET"), Some(path)) = (parts.next(), parts.next()) else {
        return Ok(None);
    };
    if !(path == CALLBACK_PATH || path.starts_with(&format!("{CALLBACK_PATH}?"))) {
        return Ok(None);
    }
    let url = reqwest::Url::parse(&format!("http://localhost{path}")).map_err(|_| ApiError::Invalid)?;
    let get = |k: &str| url.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.to_string());
    if !get("state").is_some_and(|s| crate::google::same(&s, state)) {
        return Err(ApiError::Invalid);
    }
    if get("error").is_some() {
        return Err(ApiError::Unauthorized);
    }
    match get("code") {
        Some(code) if plain(&code, 1, 512) => Ok(Some(code)),
        _ => Err(ApiError::Invalid),
    }
}

const PAGE_OK: &str = "<!doctype html><meta charset=utf-8><title>Nox</title><body style=\"font-family:sans-serif;padding:2rem\">\
<h1>Nox is connected to Notion.</h1><p>You can close this tab. / Nox sudah terhubung ke Notion. Tab ini boleh ditutup.</p>";
const PAGE_FAIL: &str = "<!doctype html><meta charset=utf-8><title>Nox</title><body style=\"font-family:sans-serif;padding:2rem\">\
<h1>Nox did not connect.</h1><p>Go back to Nox and try again. / Kembali ke Nox dan coba lagi.</p>";

async fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// 127.0.0.1 always; ::1 too when it is free (a browser may try `localhost`
/// over IPv6 first). A taken port means another program holds it: `offline`.
async fn bind(port: u16) -> Result<Vec<TcpListener>, ApiError> {
    let v4 = TcpListener::bind(("127.0.0.1", port)).await.map_err(|_| ApiError::Offline)?;
    let mut out = vec![v4];
    if let Ok(v6) = TcpListener::bind(("::1", port)).await {
        out.push(v6);
    }
    Ok(out)
}

/// What wakes the login wait: a browser connection, or Cancel.
pub enum Wake {
    Conn(TcpStream),
    Cancel,
}

/// The running login's wake-up line, so Cancel / Change setup can end it.
/// With a wrong client id Notion shows its own error page and never
/// redirects, so without this the wait would hold the port for 5 minutes.
static CANCEL: std::sync::Mutex<Option<mpsc::Sender<Wake>>> = std::sync::Mutex::new(None);

fn cancel_login() {
    let tx = CANCEL.lock().ok().and_then(|mut slot| slot.take());
    if let Some(tx) = tx {
        let _ = tx.try_send(Wake::Cancel);
    }
}

/// Wait on the listeners for the redirect with the right state. `register`
/// gets a sender that can cancel the wait (`invalid`).
async fn wait_for_code(
    listeners: Vec<TcpListener>,
    state: &str,
    timeout: Duration,
    register: impl FnOnce(mpsc::Sender<Wake>),
) -> Result<String, ApiError> {
    let (tx, mut rx) = mpsc::channel::<Wake>(4);
    register(tx.clone());
    let tasks: Vec<_> = listeners
        .into_iter()
        .map(|l| {
            let tx = tx.clone();
            tauri::async_runtime::spawn(async move {
                while let Ok((s, _)) = l.accept().await {
                    if tx.send(Wake::Conn(s)).await.is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    let result = async {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let wake = tokio::time::timeout(left, rx.recv()).await.map_err(|_| ApiError::Timeout)?.ok_or(ApiError::Offline)?;
            let Wake::Conn(mut stream) = wake else {
                return Err(ApiError::Invalid);
            };
            let mut buf = vec![0u8; 8192];
            let mut len = 0;
            while len < buf.len() {
                let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf[len..])).await {
                    Ok(Ok(n)) => n,
                    _ => 0,
                };
                if n == 0 {
                    break;
                }
                len += n;
                if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buf[..len]).to_string();
            match parse_callback(&request, state) {
                Ok(Some(code)) => {
                    reply(&mut stream, "200 OK", PAGE_OK).await;
                    return Ok(code);
                }
                Ok(None) => reply(&mut stream, "404 Not Found", "").await,
                Err(e) => {
                    reply(&mut stream, "400 Bad Request", PAGE_FAIL).await;
                    return Err(e);
                }
            }
        }
    }
    .await;
    for t in tasks {
        t.abort();
    }
    result
}

// ── Token endpoint ──

#[derive(Debug, PartialEq)]
struct Tokens {
    access: String,
    refresh: Option<String>,
    workspace: String,
    /// The person who connected: email, else name.
    account: String,
}

/// POST to an OAuth endpoint with Basic auth (client id:secret).
/// `invalid_client`/401: the setup is wrong (`invalid`); any other 400/403:
/// Notion refused the code or refresh token (`unauthorized`).
async fn post_oauth(url: &str, c: &Client, body: &Value) -> Result<Value, ApiError> {
    // Where the exchange happens (locally today) is decided in token_exchange.rs.
    let (status, v) = crate::token_exchange::notion_post(url, &c.id, &c.secret, OAUTH_VERSION, body).await?;
    if (200..300).contains(&status) {
        return Ok(v);
    }
    if status == 401 || v["error"].as_str() == Some("invalid_client") {
        return Err(ApiError::Invalid);
    }
    if status == 400 || status == 403 {
        return Err(ApiError::Unauthorized);
    }
    Err(http::from_status(status))
}

fn tokens_of(v: &Value) -> Result<Tokens, ApiError> {
    let access = v["access_token"].as_str().filter(|s| plain(s, 1, 2000)).ok_or(ApiError::BadResponse)?;
    let user = &v["owner"]["user"];
    let account = user["person"]["email"].as_str().or(user["name"].as_str()).unwrap_or("");
    Ok(Tokens {
        access: access.to_string(),
        refresh: v["refresh_token"].as_str().filter(|s| plain(s, 1, 2000)).map(str::to_string),
        workspace: v["workspace_name"].as_str().unwrap_or("").chars().take(200).collect(),
        account: account.chars().take(254).collect(),
    })
}

async fn exchange(ep: &Endpoints, c: &Client, code: &str, redirect: &str) -> Result<Tokens, ApiError> {
    let body = json!({ "grant_type": "authorization_code", "code": code, "redirect_uri": redirect });
    tokens_of(&post_oauth(&ep.token, c, &body).await?)
}

async fn refresh(ep: &Endpoints, c: &Client, refresh_token: &str) -> Result<Tokens, ApiError> {
    let body = json!({ "grant_type": "refresh_token", "refresh_token": refresh_token });
    tokens_of(&post_oauth(&ep.token, c, &body).await?)
}

async fn revoke(ep: &Endpoints, c: &Client, token: &str) -> Result<(), ApiError> {
    post_oauth(&ep.revoke, c, &json!({ "token": token })).await.map(|_| ())
}

/// Is this token itself still accepted? `/users/me` needs no page access,
/// so a 401/403 there means the token is dead, not a page unshared.
async fn token_alive(ep: &Endpoints, token: &str) -> Result<bool, ApiError> {
    let response = http::client()
        .get(format!("{}/users/me", ep.api))
        .bearer_auth(token)
        .header("Notion-Version", API_VERSION)
        .send()
        .await?;
    match response.status().as_u16() {
        200..=299 => Ok(true),
        401 | 403 => Ok(false),
        s => Err(http::from_status(s)),
    }
}

fn store_tokens(store: &impl Store, t: &Tokens) -> Result<(), ApiError> {
    store.set(secrets::NOTION_OAUTH_TOKEN, &t.access)?;
    match &t.refresh {
        Some(r) => store.set(secrets::NOTION_OAUTH_REFRESH, r),
        None => {
            store.forget(secrets::NOTION_OAUTH_REFRESH);
            Ok(())
        }
    }
}

fn drop_oauth(store: &impl Store) {
    store.forget(secrets::NOTION_OAUTH_TOKEN);
    store.forget(secrets::NOTION_OAUTH_REFRESH);
}

// ── Choosing the token ──

/// What happened to the login while running a request.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Login {
    Unchanged,
    /// Notion refused the OAuth token for good; it was deleted.
    Ended,
}

/// The OAuth token was rejected: refresh it (or check it is dead). `Ok(Some)`:
/// a new token to retry with. `Ok(None)`: the login ended. `Err`: the token
/// may be fine (offline, a page not shared): return the error, keep the login.
async fn recover(store: &impl Store, ep: &Endpoints, rejected: &str, original: ApiError) -> Result<Option<String>, ApiError> {
    let _guard = REFRESHING.lock().await;
    // Another request refreshed while this one waited: use its token.
    if let Some(now) = store.get(secrets::NOTION_OAUTH_TOKEN) {
        if now != rejected {
            return Ok(Some(now));
        }
    } else {
        return Ok(None);
    }
    if let (Some(rt), Some(c)) = (store.get(secrets::NOTION_OAUTH_REFRESH), client_of(store)) {
        return match refresh(ep, &c, &rt).await {
            Ok(t) => {
                store_tokens(store, &t)?;
                Ok(Some(t.access))
            }
            Err(ApiError::Unauthorized) => Ok(None),
            Err(e) => Err(e),
        };
    }
    match token_alive(ep, rejected).await {
        Ok(false) => Ok(None),
        Ok(true) => Err(original),
        Err(e) => Err(e),
    }
}

/// Run `f` with the best token: OAuth first, then the manual token.
pub async fn run_with<S, T, F, Fut>(store: &S, ep: &Endpoints, f: F) -> (Result<T, ApiError>, Login)
where
    S: Store,
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let manual = || store.get(secrets::NOTION_TOKEN);
    let Some(token) = store.get(secrets::NOTION_OAUTH_TOKEN) else {
        return match manual() {
            Some(m) => (f(m).await, Login::Unchanged),
            None => (Err(ApiError::NoToken), Login::Unchanged),
        };
    };
    let first = f(token.clone()).await;
    let original = match first {
        Err(ApiError::Unauthorized) => ApiError::Unauthorized,
        r => return (r, Login::Unchanged),
    };
    match recover(store, ep, &token, original).await {
        // After a successful refresh, a second rejection is about access.
        Ok(Some(fresh)) => (f(fresh).await, Login::Unchanged),
        Err(e) => (Err(e), Login::Unchanged),
        Ok(None) => {
            drop_oauth(store);
            match manual() {
                Some(m) => (f(m).await, Login::Ended),
                None => (Err(ApiError::Unauthorized), Login::Ended),
            }
        }
    }
}

/// For `notion.rs`: run a Notion request with the right token, and record a
/// login that ended so the UI can say "log in again".
pub async fn with_token<T, F, Fut>(app: &AppHandle, f: F) -> Result<T, ApiError>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let (result, login) = run_with(&Vault, &live(), f).await;
    if login == Login::Ended {
        set_state(app, "expired", None).await;
    }
    result
}

// ── Databases the integration can see ──

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SharedDatabase {
    id: String,
    title: String,
}

fn title_of(v: &Value) -> String {
    v["title"]
        .as_array()
        .map(|parts| parts.iter().filter_map(|p| p["plain_text"].as_str()).collect::<String>())
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

async fn search_databases(ep: &Endpoints, token: &str) -> Result<Vec<SharedDatabase>, ApiError> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_SEARCH_PAGES {
        let mut body = json!({ "page_size": 100, "filter": { "property": "object", "value": "database" } });
        if let Some(c) = &cursor {
            body["start_cursor"] = json!(c);
        }
        let response = http::client()
            .post(format!("{}/search", ep.api))
            .bearer_auth(token)
            .header("Notion-Version", API_VERSION)
            .json(&body)
            .send()
            .await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(http::from_status(status));
        }
        let v: Value = response.json().await.map_err(ApiError::from)?;
        for d in v["results"].as_array().ok_or(ApiError::BadResponse)? {
            let Some(id) = d["id"].as_str() else { continue };
            if d["archived"].as_bool() == Some(true) || d["in_trash"].as_bool() == Some(true) {
                continue;
            }
            let hex: String = id.chars().filter(|c| *c != '-').collect::<String>().to_ascii_lowercase();
            if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                out.push(SharedDatabase { id: hex, title: title_of(d) });
            }
        }
        match (v["has_more"].as_bool(), v["next_cursor"].as_str()) {
            (Some(true), Some(next)) => cursor = Some(next.to_string()),
            _ => break,
        }
    }
    Ok(out)
}

// ── Commands ──

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NotionAuthStatus {
    /// The one-time setup (client id + secret) is saved.
    has_client: bool,
    /// An OAuth token is saved.
    connected: bool,
    /// The last login ended: show "log in again".
    needs_login: bool,
    workspace: Option<String>,
    account: Option<String>,
    /// The manual internal-integration token is saved (Advanced).
    manual_token: bool,
    /// The redirect URI to register in the integration (not a secret).
    redirect_uri: String,
}

/// What the Integrations page shows. Never a secret value.
#[tauri::command]
pub async fn notion_auth_status(app: AppHandle) -> NotionAuthStatus {
    let connected = secrets::get(secrets::NOTION_OAUTH_TOKEN).is_some();
    let state = db::read_setting_async(&app, STATE_KEY).await;
    let nonempty = |v: Option<String>| v.filter(|s| !s.is_empty());
    NotionAuthStatus {
        has_client: client_of(&Vault).is_some(),
        connected,
        needs_login: needs_login(connected, state.as_deref()),
        workspace: nonempty(db::read_setting_async(&app, WORKSPACE_KEY).await),
        account: nonempty(db::read_setting_async(&app, ACCOUNT_KEY).await),
        manual_token: secrets::get(secrets::NOTION_TOKEN).is_some(),
        redirect_uri: redirect_uri(),
    }
}

/// The one-time setup. Write-only; never returned.
#[tauri::command]
pub fn notion_set_client(client_id: String, client_secret: String) -> Result<(), ApiError> {
    let (id, secret) = check_client(&client_id, &client_secret)?;
    Vault.set(secrets::NOTION_CLIENT_ID, &id)?;
    Vault.set(secrets::NOTION_CLIENT_SECRET, &secret)
}

/// Undo the setup (disconnecting first). The manual token is left alone.
#[tauri::command]
pub async fn notion_clear_client(app: AppHandle) -> Result<(), ApiError> {
    // A login still waiting on the browser (e.g. Notion showed an error for a
    // wrong client id) ends first.
    cancel_login();
    notion_disconnect(app).await?;
    Vault.forget(secrets::NOTION_CLIENT_ID);
    Vault.forget(secrets::NOTION_CLIENT_SECRET);
    Ok(())
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    workspace: Option<String>,
}

/// Open the browser, wait for the redirect, exchange the code, store the token.
#[tauri::command]
pub async fn notion_connect(app: AppHandle) -> Result<Connected, ApiError> {
    // A login left waiting (the dashboard was reloaded, say) gives way to the
    // new one instead of blocking it for 5 minutes.
    if LOGIN_RUNNING.load(Ordering::SeqCst) {
        cancel_login();
        for _ in 0..40 {
            if !LOGIN_RUNNING.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    if LOGIN_RUNNING.swap(true, Ordering::SeqCst) {
        return Err(ApiError::Invalid);
    }
    let register = |tx| {
        if let Ok(mut slot) = CANCEL.lock() {
            *slot = Some(tx);
        }
    };
    let r = connect_inner(&Vault, &live(), PORT, open_browser, LOGIN_TIMEOUT, register).await;
    if let Ok(mut slot) = CANCEL.lock() {
        *slot = None;
    }
    LOGIN_RUNNING.store(false, Ordering::SeqCst);
    let t = r?;
    set_state(&app, "ok", Some((&t.workspace, &t.account))).await;
    Ok(Connected { workspace: Some(t.workspace).filter(|w| !w.is_empty()) })
}

fn open_browser(url: &str) -> Result<(), ApiError> {
    // The system browser, without a shell (the URL contains '&').
    std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(|_| ())
        .map_err(|_| ApiError::Invalid)
}

async fn connect_inner(
    store: &impl Store,
    ep: &Endpoints,
    port: u16,
    open: impl Fn(&str) -> Result<(), ApiError>,
    timeout: Duration,
    register: impl FnOnce(mpsc::Sender<Wake>),
) -> Result<Tokens, ApiError> {
    let c = client_of(store).ok_or(ApiError::NoToken)?;
    let listeners = bind(port).await?;
    let redirect = format!("http://localhost:{port}{CALLBACK_PATH}");
    let state = crate::google::random_b64(24)?;
    open(auth_url(&c.id, &redirect, &state)?.as_str())?;
    let code = wait_for_code(listeners, &state, timeout, register).await?;
    let t = exchange(ep, &c, &code, &redirect).await?;
    store_tokens(store, &t)?;
    Ok(t)
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Disconnected {
    /// Notion confirmed the revoke (false offline; the local token is gone
    /// either way).
    revoked: bool,
}

async fn disconnect_inner(store: &impl Store, ep: &Endpoints) -> bool {
    let mut revoked = false;
    if let (Some(token), Some(c)) = (store.get(secrets::NOTION_OAUTH_TOKEN), client_of(store)) {
        revoked = revoke(ep, &c, &token).await.is_ok();
    }
    drop_oauth(store);
    revoked
}

/// Stop a login that is waiting on the browser. Nothing happens when none is.
#[tauri::command]
pub fn notion_cancel_login() {
    cancel_login();
}

/// Revoke with Notion (best effort), then delete the OAuth token here. The
/// manual token, if any, takes over.
#[tauri::command]
pub async fn notion_disconnect(app: AppHandle) -> Result<Disconnected, ApiError> {
    let revoked = disconnect_inner(&Vault, &live()).await;
    set_state(&app, "", Some(("", ""))).await;
    Ok(Disconnected { revoked })
}

/// The databases the current token can see (to check that the assignments
/// and courses databases were shared, and to pick them).
#[tauri::command]
pub async fn notion_list_databases(app: AppHandle) -> Result<Vec<SharedDatabase>, ApiError> {
    with_token(&app, |t| async move { search_databases(&live(), &t).await }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener as StdListener;
    use std::sync::{Arc, Mutex as StdMutex};

    type Log = Arc<StdMutex<Vec<String>>>;

    /// A tiny HTTP server: the first route whose "METHOD /path" prefix
    /// matches answers (a route listed more than once is used up in order);
    /// every request is logged in full (head and body).
    fn mock(routes: Vec<(&'static str, u16, String)>) -> (String, Log) {
        let listener = StdListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Log = Arc::new(StdMutex::new(Vec::new()));
        let seen = log.clone();
        let routes = Arc::new(StdMutex::new(routes));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, len) = loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break (buf.len(), 0);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let line = text.lines().next().unwrap_or("").to_string();
                let mut parts = line.split_whitespace();
                let key = format!("{} {}", parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                seen.lock().unwrap().push(text.clone());
                let mut routes = routes.lock().unwrap();
                let found = routes.iter().position(|(p, _, _)| key.starts_with(p));
                let (status, reply) = match found {
                    Some(i) => {
                        let (p, s, b) = routes[i].clone();
                        if routes.iter().filter(|(q, _, _)| *q == p).count() > 1 {
                            routes.remove(i);
                        }
                        (s, b)
                    }
                    None => (404, "{}".into()),
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        (base, log)
    }

    fn ep(base: &str) -> Endpoints {
        Endpoints { token: format!("{base}/v1/oauth/token"), revoke: format!("{base}/v1/oauth/revoke"), api: format!("{base}/v1") }
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(f)
    }

    #[derive(Default)]
    struct Mem(StdMutex<HashMap<String, String>>);

    impl Mem {
        fn with(pairs: &[(&str, &str)]) -> Mem {
            Mem(StdMutex::new(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()))
        }
    }

    impl Store for Mem {
        fn get(&self, name: &str) -> Option<String> {
            self.0.lock().unwrap().get(name).cloned()
        }
        fn set(&self, name: &str, value: &str) -> Result<(), ApiError> {
            self.0.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn forget(&self, name: &str) {
            self.0.lock().unwrap().remove(name);
        }
    }

    const ID: &str = "1f2d872b-594c-80a1-b5a4-0037f1a2c3d4";
    const SECRET: &str = "secret_FAKEclientSECRETforTESTS";

    fn client_pairs() -> Vec<(&'static str, &'static str)> {
        vec![(secrets::NOTION_CLIENT_ID, ID), (secrets::NOTION_CLIENT_SECRET, SECRET)]
    }

    fn token_reply(access: &str, refresh: Option<&str>) -> String {
        json!({ "access_token": access, "token_type": "bearer", "refresh_token": refresh, "bot_id": "b",
                "workspace_id": "w", "workspace_name": "Bas's Notion", "workspace_icon": null, "duplicated_template_id": null,
                "owner": { "type": "user", "user": { "object": "user", "id": "u", "name": "Bas", "person": { "email": "bas@example.com" } } } })
        .to_string()
    }

    /// A fake Notion request: the token it was given decides the answer.
    fn request(ok: &'static [&'static str]) -> impl Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, ApiError>>>> {
        move |t: String| Box::pin(async move { if ok.contains(&t.as_str()) { Ok(format!("data via {t}")) } else { Err(ApiError::Unauthorized) } })
    }

    #[test]
    fn the_consent_url_has_owner_user_the_redirect_and_the_state() {
        let url = auth_url(ID, &redirect_uri(), "ST").unwrap();
        let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert!(url.as_str().starts_with(AUTH_URL));
        assert_eq!(q["client_id"], ID);
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["owner"], "user");
        assert_eq!(q["state"], "ST");
        assert_eq!(q["redirect_uri"], "http://localhost:47821/callback");
        // No secret in a URL the browser (and its history) sees.
        assert!(!url.as_str().contains("secret"));
    }

    #[test]
    fn the_redirect_needs_the_callback_path_and_the_right_state() {
        assert_eq!(parse_callback("GET /callback?code=abc-1&state=xyz HTTP/1.1\r\n", "xyz"), Ok(Some("abc-1".into())));
        assert_eq!(parse_callback("GET /callback?code=abc&state=forged HTTP/1.1\r\n", "xyz"), Err(ApiError::Invalid));
        assert_eq!(parse_callback("GET /callback?code=abc HTTP/1.1\r\n", "xyz"), Err(ApiError::Invalid));
        // Cancel on the consent page.
        assert_eq!(parse_callback("GET /callback?error=access_denied&state=xyz HTTP/1.1\r\n", "xyz"), Err(ApiError::Unauthorized));
        assert_eq!(parse_callback("GET /callback?state=xyz HTTP/1.1\r\n", "xyz"), Err(ApiError::Invalid));
        // Not the redirect: keep waiting.
        assert_eq!(parse_callback("GET /favicon.ico HTTP/1.1\r\n", "xyz"), Ok(None));
        assert_eq!(parse_callback("GET /?code=abc&state=xyz HTTP/1.1\r\n", "xyz"), Ok(None));
        assert_eq!(parse_callback("POST /callback?code=abc&state=xyz HTTP/1.1\r\n", "xyz"), Ok(None));
    }

    fn free_port() -> u16 {
        StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn browser_hits(port: u16, requests: Vec<String>) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            for req in requests {
                let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.write_all(req.as_bytes()).unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
            }
        });
    }

    #[test]
    fn the_loopback_listener_skips_other_requests_and_rejects_a_wrong_state() {
        run(async {
            let port = free_port();
            let ls = bind(port).await.unwrap();
            browser_hits(port, vec!["GET /favicon.ico HTTP/1.1\r\n\r\n".into(), "GET /callback?state=good&code=abc HTTP/1.1\r\n\r\n".into()]);
            assert_eq!(wait_for_code(ls, "good", Duration::from_secs(10), |_| {}).await, Ok("abc".into()));

            let port = free_port();
            let ls = bind(port).await.unwrap();
            browser_hits(port, vec!["GET /callback?state=forged&code=abc HTTP/1.1\r\n\r\n".into()]);
            assert_eq!(wait_for_code(ls, "good", Duration::from_secs(10), |_| {}).await, Err(ApiError::Invalid));

            let ls = bind(free_port()).await.unwrap();
            assert_eq!(wait_for_code(ls, "good", Duration::from_millis(200), |_| {}).await, Err(ApiError::Timeout));
        });
    }

    #[test]
    fn cancel_ends_a_wait_that_notion_never_redirects_and_frees_the_port() {
        // A wrong client id: Notion shows its own error page, no redirect comes.
        run(async {
            let port = free_port();
            let ls = bind(port).await.unwrap();
            let started = Instant::now();
            let cancel = |tx: mpsc::Sender<Wake>| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    let _ = tx.try_send(Wake::Cancel);
                });
            };
            assert_eq!(wait_for_code(ls, "good", Duration::from_secs(60), cancel).await, Err(ApiError::Invalid));
            assert!(started.elapsed() < Duration::from_secs(5), "ended by Cancel, not the timeout");
            // The port is free again for the next try (with the corrected setup).
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(bind(port).await.is_ok());
        });
    }

    #[test]
    fn cancel_login_without_a_running_login_does_nothing() {
        cancel_login();
        notion_cancel_login();
    }

    #[test]
    fn a_taken_port_is_reported_not_a_hang() {
        let held = StdListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert_eq!(run(bind(port)).err(), Some(ApiError::Offline));
    }

    #[test]
    fn exchanges_the_code_with_basic_auth_and_the_redirect() {
        let (base, log) = mock(vec![("POST /v1/oauth/token", 200, token_reply("ntn_access", Some("ntn_refresh")))]);
        let c = Client { id: ID.into(), secret: SECRET.into() };
        let t = run(exchange(&ep(&base), &c, "the-code", "http://localhost:47821/callback")).unwrap();
        assert_eq!(
            t,
            Tokens { access: "ntn_access".into(), refresh: Some("ntn_refresh".into()), workspace: "Bas's Notion".into(), account: "bas@example.com".into() }
        );
        let req = log.lock().unwrap()[0].clone();
        use base64::Engine;
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("{ID}:{SECRET}"));
        assert!(req.to_lowercase().contains(&format!("authorization: basic {}", basic.to_lowercase())), "{req}");
        assert!(req.to_lowercase().contains("notion-version: 2026-03-11"));
        let body: Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body, json!({ "grant_type": "authorization_code", "code": "the-code", "redirect_uri": "http://localhost:47821/callback" }));
        // The secret travels only in the Authorization header, never the body.
        assert!(!body.to_string().contains(SECRET));
    }

    #[test]
    fn maps_token_endpoint_errors() {
        let c = Client { id: ID.into(), secret: SECRET.into() };
        let cases = [
            (400, json!({ "error": "invalid_grant", "error_description": "Invalid code." }), ApiError::Unauthorized),
            (400, json!({ "error": "invalid_request" }), ApiError::Unauthorized),
            (401, json!({ "error": "invalid_client" }), ApiError::Invalid),
            (400, json!({ "error": "invalid_client" }), ApiError::Invalid),
            (403, json!({ "error": "test_env_error" }), ApiError::Unauthorized),
            (500, json!({ "error": "internal_server_error" }), ApiError::Http { status: 500 }),
        ];
        for (status, reply, want) in cases {
            let (base, _) = mock(vec![("POST /v1/oauth/token", status, reply.to_string())]);
            let got = run(exchange(&ep(&base), &c, "code", "http://localhost:1/callback"));
            assert_eq!(got, Err(want.clone()), "{status} {reply}");
            // Errors carry a kind only: no secret, code or body.
            let shown = format!("{got:?} {}", serde_json::to_string(got.as_ref().unwrap_err()).unwrap());
            assert!(!shown.contains(SECRET) && !shown.contains("code") && !shown.contains("Invalid code"), "{shown}");
        }
        let (base, _) = mock(vec![("POST /v1/oauth/token", 200, json!({ "token_type": "bearer" }).to_string())]);
        assert_eq!(run(exchange(&ep(&base), &c, "code", "x")), Err(ApiError::BadResponse));
    }

    #[test]
    fn a_login_without_a_refresh_token_is_kept_and_its_old_refresh_token_dropped() {
        let store = Mem::with(&[(secrets::NOTION_OAUTH_REFRESH, "old")]);
        let t = tokens_of(&serde_json::from_str(&token_reply("a", None)).unwrap()).unwrap();
        store_tokens(&store, &t).unwrap();
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN).as_deref(), Some("a"));
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH), None);
    }

    #[test]
    fn the_full_connect_flow_opens_the_browser_exchanges_and_stores() {
        let (base, log) = mock(vec![("POST /v1/oauth/token", 200, token_reply("ntn_access", Some("ntn_refresh")))]);
        let store = Mem::with(&client_pairs());
        let port = free_port();
        let opened: Arc<StdMutex<Option<String>>> = Arc::default();
        let seen = opened.clone();
        let open = move |url: &str| {
            *seen.lock().unwrap() = Some(url.to_string());
            // The "browser": follow the consent page straight to the redirect.
            let state = reqwest::Url::parse(url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
            browser_hits(port, vec![format!("GET /callback?code=c0de&state={state} HTTP/1.1\r\n\r\n")]);
            Ok(())
        };
        let t = run(connect_inner(&store, &ep(&base), port, open, Duration::from_secs(10), |_| {})).unwrap();
        assert_eq!(t.workspace, "Bas's Notion");
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN).as_deref(), Some("ntn_access"));
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH).as_deref(), Some("ntn_refresh"));
        let url = opened.lock().unwrap().clone().unwrap();
        assert!(url.contains(&format!("redirect_uri=http%3A%2F%2Flocalhost%3A{port}%2Fcallback")));
        assert!(log.lock().unwrap()[0].contains("\"code\":\"c0de\""));
    }

    #[test]
    fn connect_needs_the_setup_first() {
        let store = Mem::default();
        let r = run(connect_inner(&store, &ep("http://127.0.0.1:1"), free_port(), |_| Ok(()), Duration::from_millis(100), |_| {}));
        assert_eq!(r.err(), Some(ApiError::NoToken));
    }

    #[test]
    fn checks_the_setup_fields() {
        assert_eq!(check_client(&format!(" {ID} "), SECRET), Ok((ID.into(), SECRET.into())));
        assert_eq!(check_client("", SECRET), Err(ApiError::Invalid));
        assert_eq!(check_client(ID, ""), Err(ApiError::Invalid));
        assert_eq!(check_client("secret_pastedInTheWrongField", SECRET), Err(ApiError::Invalid));
        assert_eq!(check_client("ntn_an_internal_token_here", SECRET), Err(ApiError::Invalid));
        assert_eq!(check_client(ID, "has a space in it"), Err(ApiError::Invalid));
        assert_eq!(check_client(SECRET, SECRET), Err(ApiError::Invalid));
    }

    // ── Choosing the token ──

    #[test]
    fn uses_the_oauth_token_first_then_the_manual_one() {
        let store = Mem::with(&[(secrets::NOTION_OAUTH_TOKEN, "oauth"), (secrets::NOTION_TOKEN, "manual")]);
        let (r, login) = run(run_with(&store, &ep("http://127.0.0.1:1"), request(&["oauth", "manual"])));
        assert_eq!((r, login), (Ok("data via oauth".into()), Login::Unchanged));

        let store = Mem::with(&[(secrets::NOTION_TOKEN, "manual")]);
        let (r, _) = run(run_with(&store, &ep("http://127.0.0.1:1"), request(&["manual"])));
        assert_eq!(r, Ok("data via manual".into()));

        let (r, _) = run(run_with(&Mem::default(), &ep("http://127.0.0.1:1"), request(&[])));
        assert_eq!(r, Err(ApiError::NoToken));
    }

    #[test]
    fn a_rejected_token_is_refreshed_once_and_the_request_retried() {
        let (base, log) = mock(vec![("POST /v1/oauth/token", 200, token_reply("fresh", Some("rt2")))]);
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "stale"), (secrets::NOTION_OAUTH_REFRESH, "rt1")]);
        let store = Mem::with(&pairs);
        let (r, login) = run(run_with(&store, &ep(&base), request(&["fresh"])));
        assert_eq!((r, login), (Ok("data via fresh".into()), Login::Unchanged));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN).as_deref(), Some("fresh"));
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH).as_deref(), Some("rt2"), "the rotated refresh token is kept");
        let req = log.lock().unwrap()[0].clone();
        assert!(req.contains("\"grant_type\":\"refresh_token\"") && req.contains("\"refresh_token\":\"rt1\""));
    }

    #[test]
    fn a_refused_refresh_ends_the_login_and_falls_back_to_the_manual_token() {
        let (base, _) = mock(vec![("POST /v1/oauth/token", 400, json!({ "error": "invalid_grant" }).to_string())]);
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "stale"), (secrets::NOTION_OAUTH_REFRESH, "rt1"), (secrets::NOTION_TOKEN, "manual")]);
        let store = Mem::with(&pairs);
        let (r, login) = run(run_with(&store, &ep(&base), request(&["manual"])));
        assert_eq!((r, login), (Ok("data via manual".into()), Login::Ended));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN), None);
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH), None);
        assert_eq!(store.get(secrets::NOTION_TOKEN).as_deref(), Some("manual"), "the manual token is never touched");
        assert_eq!(store.get(secrets::NOTION_CLIENT_SECRET).as_deref(), Some(SECRET), "the setup stays for the next login");
    }

    #[test]
    fn without_a_manual_token_an_ended_login_says_unauthorized() {
        let (base, _) = mock(vec![("POST /v1/oauth/token", 400, json!({ "error": "invalid_grant" }).to_string())]);
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "stale"), (secrets::NOTION_OAUTH_REFRESH, "rt1")]);
        let (r, login) = run(run_with(&Mem::with(&pairs), &ep(&base), request(&[])));
        assert_eq!((r, login), (Err(ApiError::Unauthorized), Login::Ended));
    }

    #[test]
    fn without_a_refresh_token_users_me_decides_whether_the_login_ended() {
        // Dead token: /users/me says 401 → the login ended.
        let (base, log) = mock(vec![("GET /v1/users/me", 401, json!({ "code": "unauthorized" }).to_string())]);
        let store = Mem::with(&[(secrets::NOTION_OAUTH_TOKEN, "dead"), (secrets::NOTION_TOKEN, "manual")]);
        let (r, login) = run(run_with(&store, &ep(&base), request(&["manual"])));
        assert_eq!((r, login), (Ok("data via manual".into()), Login::Ended));
        assert!(log.lock().unwrap()[0].to_lowercase().contains("authorization: bearer dead"));

        // Live token, the request was refused for another reason (a page not
        // shared, a missing capability): keep the login, return the error.
        let (base, _) = mock(vec![("GET /v1/users/me", 200, json!({ "object": "user", "type": "bot" }).to_string())]);
        let store = Mem::with(&[(secrets::NOTION_OAUTH_TOKEN, "alive"), (secrets::NOTION_TOKEN, "manual")]);
        let (r, login) = run(run_with(&store, &ep(&base), request(&[])));
        assert_eq!((r, login), (Err(ApiError::Unauthorized), Login::Unchanged));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN).as_deref(), Some("alive"));
    }

    #[test]
    fn offline_while_refreshing_keeps_the_login() {
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "stale"), (secrets::NOTION_OAUTH_REFRESH, "rt1")]);
        let store = Mem::with(&pairs);
        // Nothing listens on port 1.
        let (r, login) = run(run_with(&store, &ep("http://127.0.0.1:1"), request(&[])));
        assert_eq!((r, login), (Err(ApiError::Offline), Login::Unchanged));
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH).as_deref(), Some("rt1"));
    }

    #[test]
    fn a_second_rejection_after_a_good_refresh_is_returned_without_ending_the_login() {
        let (base, _) = mock(vec![("POST /v1/oauth/token", 200, token_reply("fresh", Some("rt2")))]);
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "stale"), (secrets::NOTION_OAUTH_REFRESH, "rt1")]);
        let store = Mem::with(&pairs);
        let (r, login) = run(run_with(&store, &ep(&base), request(&[])));
        assert_eq!((r, login), (Err(ApiError::Unauthorized), Login::Unchanged));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN).as_deref(), Some("fresh"));
    }

    #[test]
    fn other_errors_pass_through_without_a_refresh() {
        let store = Mem::with(&[(secrets::NOTION_OAUTH_TOKEN, "oauth")]);
        let f = |_t: String| async { Err::<(), _>(ApiError::NotFound) };
        let (r, login) = run(run_with(&store, &ep("http://127.0.0.1:1"), f));
        assert_eq!((r, login), (Err(ApiError::NotFound), Login::Unchanged));
    }

    #[test]
    fn disconnect_revokes_and_deletes_only_the_oauth_tokens() {
        let (base, log) = mock(vec![("POST /v1/oauth/revoke", 200, json!({ "request_id": "r" }).to_string())]);
        let mut pairs = client_pairs();
        pairs.extend([(secrets::NOTION_OAUTH_TOKEN, "oauth"), (secrets::NOTION_OAUTH_REFRESH, "rt"), (secrets::NOTION_TOKEN, "manual")]);
        let store = Mem::with(&pairs);
        assert!(run(disconnect_inner(&store, &ep(&base))));
        assert!(log.lock().unwrap()[0].contains("\"token\":\"oauth\""));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN), None);
        assert_eq!(store.get(secrets::NOTION_OAUTH_REFRESH), None);
        assert_eq!(store.get(secrets::NOTION_TOKEN).as_deref(), Some("manual"));

        // Offline: deleted here anyway.
        let mut pairs = client_pairs();
        pairs.push((secrets::NOTION_OAUTH_TOKEN, "oauth"));
        let store = Mem::with(&pairs);
        assert!(!run(disconnect_inner(&store, &ep("http://127.0.0.1:1"))));
        assert_eq!(store.get(secrets::NOTION_OAUTH_TOKEN), None);
    }

    #[test]
    fn lists_shared_databases_across_pages() {
        let p1 = json!({ "results": [
            { "object": "database", "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "title": [{ "plain_text": "Assign" }, { "plain_text": "ments" }] },
            { "object": "database", "id": "ffffffff-bbbb-cccc-dddd-eeeeeeeeeeee", "archived": true, "title": [] }
        ], "has_more": true, "next_cursor": "c2" });
        let p2 = json!({ "results": [{ "object": "database", "id": "11111111222233334444555555555555", "title": [{ "plain_text": "Courses" }] }], "has_more": false, "next_cursor": null });
        let (base, log) = mock(vec![("POST /v1/search", 200, p1.to_string()), ("POST /v1/search", 200, p2.to_string())]);
        let dbs = run(search_databases(&ep(&base), "tok")).unwrap();
        assert_eq!(
            dbs,
            vec![
                SharedDatabase { id: "aaaaaaaabbbbccccddddeeeeeeeeeeee".into(), title: "Assignments".into() },
                SharedDatabase { id: "11111111222233334444555555555555".into(), title: "Courses".into() },
            ]
        );
        let log = log.lock().unwrap();
        assert!(log[0].contains("\"value\":\"database\""));
        assert!(log[1].contains("\"start_cursor\":\"c2\""));
    }

    #[test]
    fn log_in_again_only_after_a_login_ended() {
        assert!(needs_login(false, Some("expired")));
        assert!(!needs_login(true, Some("expired")));
        assert!(!needs_login(false, Some("")));
        assert!(!needs_login(false, None));
    }

    #[test]
    fn nothing_in_this_module_or_notion_rs_logs() {
        for (name, src) in [("notion_auth.rs", include_str!("notion_auth.rs")), ("notion.rs", include_str!("notion.rs"))] {
            let code = src.split("#[cfg(test)]").next().unwrap();
            for banned in ["println!", "eprintln!", "dbg!", "log::", "tracing::", "print!("] {
                assert!(!code.contains(banned), "{banned} in {name}");
            }
        }
    }
}
