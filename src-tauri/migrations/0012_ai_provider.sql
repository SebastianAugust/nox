-- AI provider layer (queue step 07). The Gemini API key lives in Credential
-- Manager (`gemini_api_key`), never here.

-- Calls Nox made to a cloud AI provider, per local day ("YYYY-MM-DD"). Only a
-- count: no text, no prompt, no answer. Rust checks it against
-- `ai_daily_limit` before every call.
CREATE TABLE IF NOT EXISTS ai_usage (
  day TEXT PRIMARY KEY,
  calls INTEGER NOT NULL DEFAULT 0
);

-- ai_provider: 'gemini' | 'ollama' | 'off'. Gemini is the default (Bas's
-- choice; without a key it simply falls back to the plain parser).
-- ai_gemini_model: a fixed stable model name, never a "-latest" alias.
-- ai_cloud_<feature>: whether that feature may send text to a cloud provider.
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_provider', 'gemini');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_gemini_model', 'gemini-3.5-flash-lite');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_daily_limit', '200');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_cloud_chat', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_cloud_capture', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_cloud_briefing', 'true');
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai_cloud_steps', 'true');
