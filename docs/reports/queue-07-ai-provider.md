# Queue 07: AI provider layer, with Gemini as the default

Status: **done, not tested live against Gemini.** All five gates are green:

- `tsc --noEmit`
- `npm run build`
- `npm test`: 300 tests, 16 of them new
- `cargo check`: no warnings
- `cargo test`: 118 tests, 18 of them new (plus 2 live checks from step 06, still `#[ignore]`)

Nothing was committed or pushed. The other uncommitted work (Notion login, Google fixes,
step 06) was left as it was. Two of those files needed small additions:

- `secrets.rs`: one name allowed
- `notion_auth.rs`: the token POST now calls `token_exchange`

Both are described below. No secret appears in the code, tests, this report or the chat. The
tests use an obviously fake key.

## Step 0: what the Gemini documentation says (read 2026-11-30)

All `ai.google.dev/gemini-api/docs/*` and `ai.google.dev/api/*` URLs now redirect (301) to the
same pages on `aistudio.google.com/docs` and `aistudio.google.com/api-reference`. Those are the
pages that were read.

| Question | Finding | Source |
|---|---|---|
| Endpoint | `POST https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent`; streaming at `…:streamGenerateContent`. Body fields: `contents` (role + parts), `systemInstruction`, `generationConfig` (`maxOutputTokens`, `temperature`, `responseMimeType`, `responseJsonSchema`, `thinkingConfig`). Response: `candidates[].content.parts[].text`, `finishReason`, `promptFeedback.blockReason`, `usageMetadata`. The docs now lead with a newer "Interactions API", but generateContent is still fully documented in the API reference. | [api-reference/generate-content](https://aistudio.google.com/api-reference/generate-content) · [generate-content method](https://aistudio.google.com/api-reference/generate-content/generate-content) |
| `?alt=sse` for streaming | **Not found in the pages read.** Nox asks for `?alt=sse`. If the answer is not SSE (a plain JSON array of chunks), it reads that instead. Not verified live. | same |
| Auth header | `x-goog-api-key: YOUR_API_KEY` (quoted curl). Some examples use `?key=`; Nox never puts the key in a URL. New keys made since 2026-05-28 are "auth keys", and the API "rejects requests from unrestricted standard keys". | [docs/api-key](https://aistudio.google.com/docs/api-key) |
| JSON with a schema | `responseMimeType: "application/json"` plus `responseJsonSchema`. The reference describes `responseSchema` as "an internal detail. Use `responseJsonSchema`". Supported keywords include type, properties, required, enum, items, minItems/maxItems. minLength/maxLength and similar are not enforced, so Nox validates everything itself anyway. | [docs/structured-output](https://aistudio.google.com/docs/structured-output) · generate-content reference |
| Structured JSON on the free tier? | **No statement either way.** The structured-output page does not tie the feature to a tier; it is a model feature. Not verified live. | structured-output, [docs/pricing](https://aistudio.google.com/docs/pricing) |
| Free-tier models | The pricing page lists Gemini 3.8 Flash, 3.6 Flash, **3.5 Flash-Lite** and 4 Hydrogen as "Free of charge" on the free tier. 4 Carbon, Neon and Argon are "Not available" on it. Stable models include `gemini-3.8-flash`, `gemini-3.6-flash`, `gemini-3.5-flash-lite` and `gemini-3.1-flash-lite`. `gemini-2.5-flash` is deprecated: from **2026-12-01** its requests "automatically route to gemini-3.5-flash-lite". | [docs/models](https://aistudio.google.com/docs/models) · [docs/pricing](https://aistudio.google.com/docs/pricing) |
| Free-tier rate limits | **No per-model table.** "Rate limits … can be viewed in Google AI Studio." Limits are "applied per project, not per API key", and "RPD quotas reset at midnight Pacific time". Going over gives 429 RESOURCE_EXHAUSTED. | [docs/rate-limits](https://aistudio.google.com/docs/rate-limits) · [AI Studio rate limits](https://aistudio.google.com/rate-limit) |
| Data use | Pricing, "Used to improve our products": **Yes** on the free tier, **No** on the paid tier, for every free model listed. | [docs/pricing](https://aistudio.google.com/docs/pricing) |
| Errors | `400 invalid_request` / `failed_precondition` (e.g. billing disabled); `401 authentication` (key missing, invalid or expired); **`402 payment_required` ("Your Prepay credit balance is depleted … Don't retry")**; `403 permission_denied`; `404 model_not_found`; `429 rate_limit_exceeded` / `quota_exceeded` (daily); `500`, `503`, `504`. "Do not retry on client errors (like 400, 402, or 403)." | [docs/api-errors](https://aistudio.google.com/docs/api-errors) · [docs/troubleshooting](https://aistudio.google.com/docs/troubleshooting) · [docs/billing](https://aistudio.google.com/docs/billing) |
| Model list | `GET v1beta/models`, `pageSize` (at most 1000), `pageToken`; each model has `name`, `displayName`, `supportedGenerationMethods` (the Python example says `supported_actions`, so Nox accepts both). | [api-reference/models](https://aistudio.google.com/api-reference/models) · [list-models](https://aistudio.google.com/api-reference/models/list-models) |
| Thinking | Gemini 3+ thinks by default and uses `thinkingLevel`; setting it on older models is an error. Default for `gemini-3.5-flash-lite`: "On (minimal)". `temperature` is ignored on 3.6 Flash and newer. | [docs/thinking](https://aistudio.google.com/docs/thinking) |
| Usage and billing pages | `https://aistudio.google.com/usage`, `https://aistudio.google.com/billing`, `https://aistudio.google.com/api-keys` | [docs/billing](https://aistudio.google.com/docs/billing) |

**Decisions that follow from these findings:**

- **Default model: `gemini-3.5-flash-lite`.** It is stable, in the flash-lite class and free.
  It is a fixed name, not `-latest`. It is also where `gemini-2.5-flash` will be routed
  tomorrow.
- **No `thinkingConfig` is sent.** The right field differs per model family, and a wrong one
  is a 400. The default model thinks only "minimal". `maxOutputTokens` (512 for chat, 1024 for
  JSON) leaves room for it. A heavier model picked in the dropdown will be slower.
- **The daily limit defaults to 200 calls**, and Nox paces itself to **10 calls per minute**.
  Google publishes no per-model free numbers, so these are conservative guesses. Bas can see
  his real limits in AI Studio and change the daily limit in Settings.
- **Key type:** if Bas's key were an old unrestricted "standard" key, Google could refuse it.
  Nox then says "Gemini refused the key". His key works with the model list, so this is
  probably fine.

## What was built

### One interface: `AiProvider` (`src/lib/ai.ts`)

- `text`, `json` (with a schema) and `stream` (where available).
- Every existing model call goes through it:
  - pet chat and Telegram chat: `chat`
  - capture: `askJson("capture")`
  - Suggest steps: `askJson("steps")`
  - the briefing opener: `quickReply("briefing")`
- **Gemini** is the default and streams.
- **Ollama** is optional. The existing `ollama.ts` became this provider: `ollamaChat`,
  `ollamaJson`, and the shared `chatSystemPrompt`.
- **Claude** is a skeleton: it rejects with `aiOff`, is not selectable, and has a note on how to
  enable it.
- `aiCore.ts` (pure, tested) holds:
  - `pickProvider`: Ollama for everything; Gemini only where "Send to cloud" is on; Off gives
    none
  - error wording
  - capture's date line
  - parsing the daily limit field

### Gemini in Rust (`src-tauri/src/ai.rs`)

- **Requests** go out through the shared reqwest client:
  - 30 s timeout
  - `x-goog-api-key` header
  - `responseJsonSchema` for JSON
  - SSE streaming, cancellable from the pet's stop button
- **Four gates run before any request**, all in Rust:
  1. the provider and the feature's cloud switch
  2. a key is saved
  3. the pause and the per-minute pace
  4. the daily count in `ai_usage`, raised atomically before sending
- **Error mapping:** see the table in ARCHITECTURE.md → AI provider.
  - **402**: a 30-minute pause; saving a new key ends it.
  - **429**: a pause for Retry-After, else `retryDelay`, else until midnight Pacific for a
    daily quota, else 60 s.
  - Nothing is ever retried automatically.
- **The key:**
  - stored in Credential Manager (`gemini_api_key`), read only in `ai.rs`
  - only `ai.rs` can use that entry: `secret_set`, `secret_exists` and `secret_delete` refuse
    the name
  - never returned, logged or put in a URL
  - Settings writes it with `ai_set_key` and never reads it back
- **Model list:** `ai_models` returns only models with `generateContent`. Image, imagen, tts,
  audio, music/lyria, embedding, robotics, research, veo, aqa, live, transcribe, translate,
  genie and computer-use ids are hidden.

### Settings → AI (`widgets/AiSettings.tsx`)

- **Provider:** Gemini / Ollama / Off.
- **Shown while Gemini is selected** (including the first time; it is the default):
  - The note: *"On Google's free tier, the text you send may be used by Google to improve its
    products; on the paid tier it is not. Don't send sensitive data."* (id: *"Pada tier gratis
    Google, …"*)
  - A write-only key field.
  - The model dropdown, filled from the model list.
  - **Test connection**, which shows which model answered and how fast.
  - "n of limit calls today", the editable daily limit (1-5000), and a pause notice.
  - The four **Send to cloud** switches, each saying exactly what is sent.
  - Links to AI Studio's usage, billing and API keys pages, opened by Rust from a fixed list.

### Privacy

- **chat:** the persona with the name and the current date/time, the last 6 turns, and the new
  message. **The location is left out for a cloud provider**; Ollama still gets it.
- **capture:** the message plus one line with today's date, weekday and time zone.
- **steps:** the title and notes.
- **briefing:** only the opener request with the name. The facts never go.
- **Never sent:** tokens, secrets, raw database rows, Notion or Google data.
- **No new data source** was added to any feature, so nothing had to be marked "uses your
  Notion/Google data".

### Safety rules kept

- The model never computes dates: phrases are copied, and `todoParse` resolves them.
- Validation is as strict as before.
- Everything that creates data still goes through `pending_actions` and a confirmation.
- A provider that is off, offline, out of quota or failing makes capture use the plain parser.

### Token exchange (`src-tauri/src/token_exchange.rs`)

- The one place that decides where an OAuth exchange happens. It is `Exchange::Local` for
  Notion today.
- `notion_auth.rs`'s `post_oauth` now calls `token_exchange::notion_post` instead of posting
  itself. Its error mapping and all its tests are unchanged and pass.
- A server variant can be added there later. The server is not built.

### Migration

`src-tauri/migrations/0012_ai_provider.sql` (the highest was 0011; no older migration changed):

- the table `ai_usage (day, calls)`, a count only
- settings, inserted with `INSERT OR IGNORE`:
  - `ai_provider` = `gemini`
  - `ai_gemini_model` = `gemini-3.5-flash-lite`
  - `ai_daily_limit` = `200`
  - `ai_cloud_chat`, `ai_cloud_capture`, `ai_cloud_briefing`, `ai_cloud_steps` = `true`

These defaults follow Bas's consent. The pre-migration backup runs before it as usual.

## Files changed by this step

New:

- `src-tauri/src/ai.rs`
- `src-tauri/src/token_exchange.rs`
- `src-tauri/migrations/0012_ai_provider.sql`
- `src/lib/ai.ts`, `src/lib/ai.test.ts`
- `src/lib/aiCore.ts`, `src/lib/aiCore.test.ts`
- `src/dashboard/widgets/AiSettings.tsx`
- `docs/reports/queue-07-ai-provider.md`

Changed:

- `src-tauri/src/http.rs`: the error kinds `aiOff`, `dailyLimit`, `cooldown`, `noCredit`,
  `providerDown`
- `src-tauri/src/secrets.rs`: the `gemini_api_key` name (additions only)
- `src-tauri/src/notion_auth.rs`: `post_oauth` goes through `token_exchange` (one function body)
- `src-tauri/src/lib.rs`: the modules, migration 12, state and commands
- `src/lib/ollama.ts`: became the Ollama provider. It has its own system prompt parameter, and
  `quickReply` moved to `ai.ts`.
- `src/lib/capture.ts`, `src/lib/captureCore.ts`: provider and feature, plus the date and zone
  line
- `src/lib/briefingScheduler.ts`, `src/lib/telegram.ts`, `src/App.tsx`: import from `ai.ts`
- `src/dashboard/pages/Settings.tsx`: the AI card
- `src/lib/i18n.ts`:
  - the AI strings (en + id)
  - `set.captureHint` no longer says "local model only"
  - a line break restored before the dictionaries' closing braces; step 06 had appended to
    that line
- `src/styles/dashboard.css`: appended, tokens only
- `docs/ARCHITECTURE.md`: source layout, error kinds, briefing and capture wording, the new
  "AI provider" section, the security note
- `docs/prompts/queue/PROGRESS.md`

## Tests (fake HTTP, no network)

### Rust (`ai.rs`, a fake Gemini on 127.0.0.1)

- A JSON call:
  - the key is only in the `x-goog-api-key` header, not in the request line
  - the schema goes as `responseMimeType` + `responseJsonSchema`
  - the system and user turns are correct
  - the call is counted
- Unusable answers (not JSON, no candidates, a blocked prompt) give `badResponse`.
- Errors: 400 with the API-key text, 401 and 403 give "key"; other 400 gives `http 400`; 402
  gives `noCredit` with **no second request**; 429 with Retry-After gives `cooldown 45` with
  **no request during the pause**, and a new key clears the pause; 500 and 503 give
  `providerDown`.
- 429 waits: `retryDelay` from the body, the daily quota until midnight Pacific (checked in
  winter and summer time), and the 60 s default.
- A timeout.
- **The daily limit:** the third call with a limit of 2 is refused and nothing is sent.
- Off, or no key: nothing is sent and nothing is counted.
- Pacing: 10 per minute.
- SSE streaming: chunks, SSE split across packets, a plain JSON array, an error event.
- The **model list:** only text models are kept, across pages, and the key is not in the URL.
- **The key never leaks:** a provider that echoes the key back in its error body does not get it
  into the error JSON, Debug output or stream events. `ai.rs` has no print or log calls (a
  source check).
- Input checks and the migration's defaults.
- Token exchange: Notion is local.

### TypeScript

- `aiCore`: provider choice, error wording, quota errors, the capture date line (Jakarta across
  midnight, a bad zone), the daily-limit field.
- `ai.ts` with a mocked `invoke`:
  - Gemini JSON
  - nothing sent with the cloud switch off or AI off
  - capture sends the date and zone, and the message alone as the user turn
  - **fallback to the plain parser** on invalid JSON, 402, 429, the daily limit, a timeout, 401
    and 5xx, each with exactly one call
  - chat streaming with a 6-turn history and **no location**
  - error wording in the chat
  - chat with the cloud switch off
  - the briefing opener, with its null fallback

## Not tested live

- **Any real Gemini call.** I had no key here and none should be shared. The following are all
  unverified against Google: the real answer shapes, `?alt=sse` streaming, schema adherence of
  `gemini-3.5-flash-lite`, the actual 402/429 bodies and Retry-After headers, and the real
  model list (only the id filter was tested).
- Whether structured output works on the free tier: the docs say nothing.
- The Settings → AI card, the AI Studio links (`rundll32`), the pet and Telegram chat with
  Gemini, and the briefing opener in the running app.
- Ollama after the refactor, live. The code path is the same; only the system prompt is now
  passed in.
- `npm run eval:capture` still evaluates the local Ollama only. It was not changed (out of
  scope).

## Manual checklist for Bas

1. Settings → AI: Gemini is selected and the free-tier note is visible.
2. Paste the key and press Save. The field clears and shows "Saved".
3. The model list loads with text models only, and `gemini-3.5-flash-lite` is selected.
4. **Test**: "Works: gemini-3.5-flash-lite answered in … s". "Calls today" goes up by one.
5. Pet chat: "jam berapa sekarang?" gets a short streamed reply. The same over Telegram.
6. "ingetin besok jam 7 bayar kos" offers a reminder for tomorrow 07:00, and Add creates it.
   Try an event ("rapat jumat jam 2 di sekre").
7. Turn **Tasks from chat** off. The same message is still offered, now by the plain parser, and
   "calls today" does not change.
8. A todo → **Suggest steps** gives 3-6 steps.
9. Set the briefing time a minute ahead. The opener is a Gemini line (or the static one if slow).
10. Set **Calls per day** to today's count. The next chat says the limit is reached, and capture
    still works through the parser.
11. Save a wrong key and press Test: "Gemini refused the key …". Save the right key again.
12. Choose **Off**: chat says AI chat is off, while commands and capture through the parser
    still work. Choose Gemini again.
13. The AI Studio links open usage, billing and API keys in the browser.
14. Optional: with Ollama installed, choose Ollama and chat (local, nothing sent).

## Perbaikan (2026-11-30): model dropdown and Test connection

**What went wrong.** After the key was saved, the dropdown showed `gemini-4-hydrogen`: a
code-name model that Bas's key lists but that does not serve `generateContent` reliably. Test
connection then said only "Gemini isn't answering right now".

**What changed.**

1. **Allow-list instead of a block-list.**
   - Rust `is_stable_model` passes only numbered stable text models:
     `gemini-<n>[.<n>]-flash`, `-flash-lite`, `-pro`, optionally with a `-NNN` version.
   - That hides code names (`gemini-4-*`), previews, `-latest`, `-customtools`, antigravity,
     omni and anything new and unusual. `ai_models` marks each model `stable`.
   - **Show all models** (new setting `ai_show_all_models`, off by default; no migration needed)
     also lists the other text models.
   - Image, tts, lyria, robotics, embedding, computer-use, transcribe, deep-research and
     nano-banana models are never listed.
2. **The default is chosen, never "the first entry".**
   - `chooseModel` (aiCore.ts) keeps a saved model that is still listed and visible.
   - Otherwise it picks `gemini-3.5-flash-lite`, then `gemini-2.5-flash-lite`, then the newest
     stable `-flash` (then `-flash-lite`).
   - When a saved model has to go, Settings says "{old} isn't in the list for this key … so Nox
     switched to {new}". A saved `gemini-4-hydrogen` is replaced this way on the next visit to
     Settings → AI.
3. **Separate errors.**
   - A 404, or a 400 whose message names the model, is now `modelUnsupported { status }`, with
     the message "That model can't answer here …".
   - 5xx is `providerDown { status }` and keeps "Gemini isn't answering"; a timeout too.
   - On a failure, Settings shows a diagnosis line, "Model {model} · HTTP 404" (or "no answer in
     time" / "empty answer"). It never contains the key or the request.
4. **Test connection** adds "Try another model in the dropdown." when another model could help:
   - shown for a model error, 5xx, a timeout or an empty answer
   - not for a wrong key, no credit, quota, the daily limit or offline, where it would mislead

**Tests:**

- Rust: the allow-list (including hydrogen, previews, customtools, `-latest`, omni and
  antigravity); 404 and 400 model errors from the fake server; 5xx with its status; empty
  answers (no parts, whitespace only, a thought only, MAX_TOKENS with no text).
- TypeScript: the visible list, the default order, keeping or replacing a saved model, the
  diagnosis codes, and when the suggestion shows.
- Gates: `tsc`, `build`, `npm test` (305), `cargo check`, `cargo test` (119).

**Files:** `src-tauri/src/ai.rs`, `src-tauri/src/http.rs` (`ProviderDown` now carries the
status; new `ModelUnsupported`), `src/lib/aiCore.ts` and its test, `src/dashboard/widgets/AiSettings.tsx`,
`src/lib/i18n.ts` (en + id), `src/styles/dashboard.css` (one rule), `docs/ARCHITECTURE.md`
(three lines in the AI section).

**Still not tested live:** whether `gemini-3.5-flash-lite` answers Bas's key, and the exact 404
or 400 text Gemini sends for an unsupported model. The mapping looks for "model" in a 400
body; the fake server uses Google's documented wording.
