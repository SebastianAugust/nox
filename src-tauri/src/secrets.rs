//! API tokens in Windows Credential Manager.
//!
//! The frontend can store, remove and ask "is one saved?", but no command ever
//! returns a token to JavaScript. Tokens are read only here, by the Rust code
//! that calls the API, and never written to the database, a log or an error.

use keyring::Entry;

/// Credential Manager "service" the entries are filed under.
const SERVICE: &str = "com.lenovo.nox";

/// The only names the frontend may touch.
pub const NOTION_TOKEN: &str = "notion_token";
pub const TELEGRAM_TOKEN: &str = "telegram_bot_token";
const ALLOWED: [&str; 2] = [NOTION_TOKEN, TELEGRAM_TOKEN];

const MAX_LEN: usize = 512;

/// Google OAuth: the client id and secret Bas pasted, and the refresh token.
/// Only `google.rs` reads or writes these; the secret_* commands cannot, and
/// no command returns them.
pub const GOOGLE_CLIENT_ID: &str = "google_client_id";
pub const GOOGLE_CLIENT_SECRET: &str = "google_client_secret";
pub const GOOGLE_REFRESH_TOKEN: &str = "google_refresh_token";
const GOOGLE: [&str; 3] = [GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET, GOOGLE_REFRESH_TOKEN];

/// Notion OAuth ("Connect Notion"): the public integration's client id and
/// secret Bas pasted, and the access/refresh tokens. Only `notion_auth.rs`
/// reads or writes these; the secret_* commands cannot, and no command
/// returns them.
pub const NOTION_CLIENT_ID: &str = "notion_client_id";
pub const NOTION_CLIENT_SECRET: &str = "notion_client_secret";
pub const NOTION_OAUTH_TOKEN: &str = "notion_oauth_token";
pub const NOTION_OAUTH_REFRESH: &str = "notion_oauth_refresh";
const NOTION_OAUTH: [&str; 4] = [NOTION_CLIENT_ID, NOTION_CLIENT_SECRET, NOTION_OAUTH_TOKEN, NOTION_OAUTH_REFRESH];

/// The Gemini API key. Only `ai.rs` reads or writes it; the secret_*
/// commands cannot, and no command returns it.
pub const GEMINI_API_KEY: &str = "gemini_api_key";

/// Calendar feed URLs (`calendar_feed_<id>`) are secrets too, but only the
/// calendar module touches them; the secret_* commands cannot.
fn is_calendar(name: &str) -> bool {
    name.strip_prefix("calendar_feed_")
        .is_some_and(|n| !n.is_empty() && n.len() <= 7 && n.chars().all(|c| c.is_ascii_digit()))
}

fn entry(name: &str) -> Result<Entry, String> {
    if !ALLOWED.contains(&name) && !is_calendar(name) && !GOOGLE.contains(&name) && !NOTION_OAUTH.contains(&name) && name != GEMINI_API_KEY {
        return Err("unknown secret".into());
    }
    Entry::new(SERVICE, name).map_err(|_| "credential store unavailable".into())
}

/// For the frontend commands: the two API tokens only.
fn token_entry(name: &str) -> Result<Entry, String> {
    if !ALLOWED.contains(&name) {
        return Err("unknown secret".into());
    }
    entry(name)
}

/// Store a secret from Rust (calendar feed URLs, Google OAuth).
pub fn store(name: &str, value: &str) -> Result<(), String> {
    entry(name)?.set_password(value).map_err(|_| "could not save to Credential Manager".into())
}

/// Remove a secret from Rust; a missing one is fine.
pub fn forget(name: &str) -> Result<(), String> {
    match entry(name)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("could not remove from Credential Manager".into()),
    }
}

/// The stored token, for Rust callers only. `None` when not set or unreadable.
pub fn get(name: &str) -> Option<String> {
    entry(name)
        .ok()?
        .get_password()
        .ok()
        .filter(|v| !v.is_empty())
}

#[tauri::command]
pub fn secret_set(name: String, value: String) -> Result<(), String> {
    let value = value.trim();
    // Tokens are a single printable word. Rejecting anything else also keeps a
    // Telegram token safe to place in its URL path.
    if value.is_empty()
        || value.len() > MAX_LEN
        || !value.chars().all(|c| c.is_ascii_graphic())
    {
        return Err("invalid token".into());
    }
    token_entry(&name)?
        .set_password(value)
        .map_err(|_| "could not save to Credential Manager".into())
}

#[tauri::command]
pub fn secret_exists(name: String) -> Result<bool, String> {
    token_entry(&name)?;
    Ok(get(&name).is_some())
}

#[tauri::command]
pub fn secret_delete(name: String) -> Result<(), String> {
    match token_entry(&name)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("could not remove from Credential Manager".into()),
    }
}
