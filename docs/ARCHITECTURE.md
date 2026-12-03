# Architecture

Nox is a Tauri v2 app with two windows that load the same React bundle
(`src/main.tsx` picks the view by window label). Data lives in one SQLite file
reached through `tauri-plugin-sql`; Rust runs the schema migrations at startup.

## Windows

| Window | Label | Root | Size | Role |
|---|---|---|---|---|
| Pet | `main` | `src/App.tsx` | 330×350 logical, transparent, always on top | The sprite, its dialog-box bubble, chat, check-ins. Owns every scheduler, the pomodoro timer, the Notion sync and the Telegram poller, because it is the one window that is always alive. |
| Dashboard | `dashboard` | `src/dashboard/Dashboard.tsx` | 1000×760 | Home, Habits, Focus, Todos, Recap, Integrations, Settings. A view plus remote control; hidden, not destroyed, when closed. |

### Pet window size and click-through

The pet window is bottom-right anchored: content stacks upward from the
bottom (`.pet-root`), and the window grows upward when the chat or a check-in
opens (`resize_window` keeps the bottom edge). Its collapsed height must match
in three places: `WIN_W`/`WIN_H` in `src-tauri/src/pet.rs`, the `main` window in
`tauri.conf.json`, and `HEIGHT_CLOSED` in `App.tsx`.

Most of the window is transparent. Every visible part carries `data-hit`
(the dialog box including its name tag, the chat pill, the sprite); `App.tsx`
reports their rectangles to Rust (`set_hit_regions`), and a Rust loop toggles
`set_ignore_cursor_events` as the cursor moves in and out of them. The pet's
saved position is the collapsed top-left (`pet_position`).

## Source layout

```
src/
  main.tsx                 picks the window view; imports fonts and all CSS once
  App.tsx                  pet window
  components/
    Pet.tsx                the sprite + eyelid expressions (do not restyle)
    Bubble.tsx, ChatInput.tsx, CheckinPrompt.tsx   pet window parts
    Pomodoro.tsx           usePomodoro (view of the engine), FocusRing, Focus page block
    NowPlayingStrip.tsx    pet window: song + current lyric line above Nox (off by default)
    ui/                    DialogBox, ChunkyButton, Pill, Tag, Card, StatCard, Toggle, IconButton
    deco/                  NightSky, Lightning, SlitEyes, ClawMarks, Footprint, StreakEgg, Wings, MoonStars
  dashboard/
    Dashboard.tsx          shell: floating top bar, page switch, shortcuts
    PageHeader.tsx         sky band (compact, or Home's hero)
    nav.ts                 page order = 1-7 shortcuts
    format.ts              due-date wording, rich-text template fill
    pages/                 one file per page (Integrations = Notion, briefing, Telegram, weather)
    todos/                 the Todos page parts: QuickAdd, TodoRow, DetailsPanel, BulkBar, Toasts, format
    widgets/               TodoItem, AddTodo, WeekFootprints, HabitItem, Reminders, SettingControls, SecretField, Places, ListsManager, NowPlaying (Home card), MusicSettings
  lib/
    db.ts, db-helpers.ts   all SQL
    i18n.ts                en + id strings, t(), useLanguage()
    theme.ts               appearance settings → :root (useAppearance)
    bolt.ts                procedural lightning bolt generator (pure, tested)
    homeMessage.ts         Home's rule-based Nox message (pure, tested)
    streaks.ts             per-habit streaks, day shifting (pure, tested)
    commands.ts            slash-command parser + plain-text rendering (pure, tested)
    commandRunner.ts       carries out a parsed command (pet chat and Telegram)
    deadlines.ts           urgency labels, 3d/1d/3h nudge selection (pure, tested)
    notionMapping.ts       Notion rows → assignments/courses, property mapping, id from URL (pure, tested)
    briefing.ts            briefing timing and text (pure, tested)
    notionSync.ts          read-only sync, upsert, status (pet window)
    nudgeScheduler.ts, briefingScheduler.ts   pet-window schedulers
    weather.ts             Open-Meteo reading for the active place, 30 min cache, wording
    ai.ts                  AI provider layer: AiProvider (Gemini, Ollama, Claude skeleton), chat / askJson / quickReply
    aiCore.ts              provider choice per feature, AI error wording, capture's date line (pure, tested)
    ollama.ts              the Ollama provider: streaming chat, JSON answers, Nox's chat persona prompt
    places.ts              saved places, active place, seeding, Detect now
    todoParse.ts           quick-add parser for todos, also /todo (pure, tested)
    todoLogic.ts           todo views, counts, grouping, sort, search, repeat (pure, tested)
    todoRepo.ts            every todo read/write: lists, steps, bulk, Notion copies (tested on real SQLite)
    testSqlite.ts          tests only: node:sqlite with the real migrations
    telegram.ts            Telegram poll loop and pushes (pet window)
    api.ts                 Rust API error → message; secret_* wrappers
    pomodoroEngine.ts      the timer (pet window only)
    lrc.ts                 LRC / plain lyrics parsing, line at a position (pure, tested)
    nowPlayingLogic.ts     now-playing state, position extrapolation, offset, strip rule (pure, tested)
    nowPlaying.ts          useNowPlaying / usePosition / useLyrics / useMusicSettings hooks
    deliver.ts             one gate for every bubble / toast
    checkin.ts, friction.ts, recap.ts, reminders.ts   schedulers
  styles/
    tokens.css             every color, size, radius, shadow, duration
    motion.css             decorative keyframes + reduced-motion / paused / off rules
    ui.css                 shared components and the night sky
    pet.css                pet window
    dashboard.css          dashboard shell and pages
  index.css                base reset and the sprite's expression keyframes
src-tauri/
  migrations/0001_init.sql … 0012_ai_provider.sql
  src/lib.rs               app setup, dashboard show/hide, migrations list, command list
  src/pet.rs               pet placement, resize, click-through
  src/ollama.rs            streaming chat to the local Ollama
  src/http.rs              shared HTTPS client (15 s timeout, User-Agent Nox/x.y), ApiError
  src/secrets.rs           tokens in Windows Credential Manager
  src/notion.rs            Notion database query and the narrow writes (paginated, rate-limited)
  src/notion_auth.rs       Connect Notion (OAuth) and which Notion token a request uses
  src/weather.rs           Open-Meteo geocoding and forecast
  src/telegram.rs          Telegram long poll, pairing allowlist, send
  src/nowplaying.rs        what Windows says is playing (SMTC), one worker thread, nowplaying:state
  src/lyrics.rs            LRCLIB lookup (title, artist, duration only) and lyrics_cache
  src/ai.rs                Gemini calls (key in Credential Manager), daily limit, pacing, error mapping, model list
  src/token_exchange.rs    where OAuth codes/refresh tokens are exchanged (local today; a server later)
```

## Cross-window events

| Event | From → to | Payload |
|---|---|---|
| `settings:changed` | dashboard → all | `{ key }`; both windows re-read language and appearance |
| `pomodoro:cmd` | dashboard or pet bubble → engine | `{ type: "start" \| "stop" \| "skip" }` |
| `pomodoro:request` | dashboard → engine | engine answers with a snapshot |
| `pomodoro:state` | engine → all | `PomSnapshot` on every change (deadline-based, not per second) |
| `secrets:changed` | dashboard → all | `{ name }` after a token is saved or removed (never the value) |
| `notion:sync` | dashboard → pet | "Sync now" |
| `notion:status` | pet → all | after every sync attempt; status is in settings |
| `telegram:status` | pet → all | poller state changed (`telegram_status` setting) |
| `telegram:paired` | Rust → all | a `/pair` with the right code paired a chat |
| `calendar:sync` | dashboard → pet | "Sync now" / a feed was added or enabled |
| `calendar:status` | pet or dashboard → all | after a calendar sync or a feed change |
| `notion:outbox` | any window → all | a Notion write was queued or sent |
| `notion:auth` | Rust or dashboard → all | Notion login connected / disconnected / ended, or its setup changed |
| `backup:status` | Rust or dashboard → all | after a backup or a backup setting change; status is in settings |
| `todos:changed` | any window → all | after every write in `todoRepo.ts` (the page, Home, `/todo`, `/done`, Telegram) |
| `nowplaying:state` | Rust → all | `NowPlaying` (see Now playing below) when the track, status, art or position (beyond 1.5 s of the extrapolation) changes |

`pomodoro:cmd` `start` may carry `minutes` (one session only, `/fokus 5`),
`context` (the assignment a deadline nudge offered focus for, or a todo's
title) and `todoId` (Todos page "Start focus"; the finished session is saved
with that `pomodoro_sessions.todo_id`).

## Rust commands

| Command | Used by | Returns |
|---|---|---|
| `secret_set(name, value)`, `secret_delete(name)` | dashboard | nothing |
| `secret_exists(name)` | both | `bool`, never the value |
| `notion_query_database(databaseId)` | pet (sync) | every row: `{ id, archived, properties, lastEditedTime }` |
| `notion_set_done(pageId, done, syncedAt?)` | pet (outbox) | reads the page, then sets only its Done checkbox; `{ stale, written, row }`; needs `notion_write_enabled` |
| `notion_update_assignment(pageId, name?: { base, value }, date?: { base, value }, checkOnly?)` | pet (outbox) | reads the page right before the PATCH and sets only its title and/or date, each only while Notion still holds `base` (compare-and-set); `{ written, conflicts: [{ field, notion }], row }`; `checkOnly` writes nothing; needs `notion_write_enabled` |
| `notion_create_assignment(databaseId, name, dateIso?, coursePageId?, existingSince?)` | pet (outbox) | `{ pageId, existed }`; with `existingSince` it first looks for a page an earlier attempt made |
| `weather_geocode(name)` | both | places |
| `weather_fetch(latitude, longitude)` | both | current + today's forecast |
| `calendar_feed_set(feedId, url)`, `calendar_feed_delete(feedId)` | dashboard | stores/removes a feed URL in Credential Manager (`calendar_feed_<id>`); https/webcal only; never returned |
| `calendar_fetch(feedId, daysBack, daysAhead, timeZone?)` | pet | expanded occurrences in the window; https only, redirects only to https, 15 s, 5 MB cap |
| `google_status()` | both | `{ hasClient, connected, needsLogin, account }`; never a secret |
| `google_set_client(setup)`, `google_clear_client()` | dashboard | the one-time setup: stores the OAuth client (downloaded client file or client ID) in Credential Manager / forgets it (logs out first) |
| `google_connect()` | dashboard | "Login with Google": browser consent with PKCE on a loopback port; stores the account email; `{ canCreate }` |
| `google_disconnect()` | dashboard | revokes with Google, deletes the refresh token; `{ revoked }` |
| `google_calendars()` | pet (sync) | `{ id, name, color, primary, canWrite }[]` |
| `google_sync_events(calendarId, syncToken?, timeMin, timeMax)` | pet (sync) | `{ full, events, nextSyncToken }`; a 410 on the token becomes a full list |
| `google_create_event(calendarId, event)` | pet (after Confirm) | the created event with `htmlLink`; title, start, end, location only |
| `location_detect()` | dashboard ("Detect now") | rough city + lat/lon from the public IP (ipapi.co); refuses unless `location_detect_enabled` is `true`; the IP is not returned |
| `telegram_poll(offset)` | pet | `{ nextOffset, messages, paired }`, paired chat only; a message is `{ kind: "text", text }` or `{ kind: "location", latitude, longitude }` |
| `telegram_send(text)`, `telegram_typing()` | pet | to the paired chat only, split at 4096 |
| `telegram_pairing_start()` | dashboard | a 6-digit code, valid 10 min, kept in Rust memory |
| `nowplaying_get()` | both | the last `NowPlaying` state (for late views and `/lagu`) |
| `lyrics_get(title, artist, durationSec)` | both | `{ kind: synced \| plain \| none \| off, text }`; `off` without any request when `lyrics_enabled` is false |

Errors are `{ kind, status? }` (`noToken`, `unauthorized`, `notFound`,
`rateLimited`, `offline`, `timeout`, `http`, `badResponse`, `invalid`,
`writesOff` (Notion writes are off), `readOnly` (403 on a Notion write),
`notPaired`, and for AI `aiOff`, `dailyLimit`, `cooldown { seconds }`,
`noCredit`, `providerDown`); `src/lib/api.ts` words them (AI errors:
`aiErrorText` in `src/lib/ai.ts`).

## Connected Nox (Phase 2)

```
             Notion API        Open-Meteo        Telegram Bot API
                 ▲                 ▲                    ▲
     token from  │                 │ no key             │ token from
 Credential Mgr  │                 │                    │ Credential Mgr
            ┌────┴─────────────────┴────────────────────┴────┐
            │ Rust: http.rs client · notion · weather · telegram │
            └────▲───────────────────────▲───────────────────▲┘
                 │ invoke                │ invoke            │ invoke
   pet window: notionSync (start, 30 min,│  dashboard: Home   │ pet window:
   "Sync now") → notion_* tables         │  chip, Integrations│ telegram.ts loop
   nudgeScheduler → deliver + Telegram   │                    │ → commandRunner / Ollama
   briefingScheduler → deliver + Telegram│                    │
```

- **Notion (read-only).** `notion_assignments_db_id` / `notion_courses_db_id`
  accept a URL or an id. Rust pages through the query (≤ ~3 req/s, retries a
  429 after Retry-After). `notionMapping.ts` picks the property per field:
  the pinned name from `notion_map_*`, else by type and a likely name. A
  pinned name that is gone or has the wrong type is stored as
  `notion_last_error` and shown on Integrations; the data is left untouched.
  Rows are upserted by `notion_id`; each run stamps `last_synced_at`, and
  rows a complete run did not see become `status = 'removed'` (done upstream
  → `'done'`). Nothing is hard-deleted.
  - Defaults follow Bas's "student essentials" template: assignments `Name`
    (title), `Date`, `Done` (checkbox), `Courses` (relation); courses
    `Course Name`, `Status`, `Semester/Year`. Grade, Weight, Weighted Mark and
    Final Mark are not read; the notebooks database is not synced. If a
    default name is missing, the type-based guess still applies.
  - Courses sync first. An assignment's `Courses` relation (a Notion page id)
    is stored as `course_notion_id` and joined on `notion_courses.notion_id`,
    so the course shown is always a name; an unknown id shows no course.
  - What counts (`isRelevantAssignment` in `deadlines.ts`, also used by
    `getOpenAssignments`): not Done, has a name and a date, not overdue by
    more than 30 days, and its course is current (`Status` "In progress") or
    it has none. The radar, briefing, nudges and `/tugas` all read through
    it; SQL-only counts use `CURRENT_ASSIGNMENTS` in `db-helpers.ts`, which
    mirrors it. An empty or old database is simply "No upcoming deadlines".
- **Places and weather.** Saved places live in `places` (name, geocoded
  label, lat/lon); `active_place_id` picks one. A fresh install seeds
  "Jatinangor" by geocoding `weather_location`; migration 0004 moved an older
  single location into the first place. Places are added in Settings (search
  → pick a result → name it), from a Telegram location pin, or by "Detect
  now". Switching (Settings, the Home weather chip, Integrations, `/lokasi`)
  announces `settings:changed`, and every weather view refetches. Readings
  are cached in `weather_cache` for 30 min per lat/lon, so a switch fetches
  at once unless that place has a fresh one; a failed refresh serves the
  cache marked stale. Rain is only mentioned in the briefing, `/cuaca` and
  the weather chip.
- **Detect now.** Off by default (`location_detect_enabled`), because it sends
  the public IP to ipapi.co. One HTTPS call from Rust on a button press; the
  result is labelled approximate and only saved after Bas confirms. There is
  no background or continuous location tracking.
- **Briefing.** At `briefing_time` in `user_timezone`, or on the first tick
  after it if Nox started late. `last_briefing_date` is written before the
  briefing is built, so it never repeats. Facts come from SQL; the AI provider may only
  write the opener (8 s limit, static fallback; see AI provider below). Delivered as kind
  `briefing` (held during focus) and pushed to Telegram if enabled.
- **Deadline nudges.** Every 5 min and after each sync: assignments due
  within 4 days; for each, the most urgent of 3d / 1d / 3h crossed, unless
  `nudges_sent` already has that (assignment, threshold). The row is written
  before delivery. Kind `nudge` is held during focus; its "Start focus"
  starts the pomodoro with the assignment as context.
- **Commands.** Anything starting with `/` goes to `parseCommand` (pure) →
  `runCommand` → `renderResult`, in the pet chat and over Telegram alike.
  Only the listed commands exist (`/tugas`, `/todo`, `/done`, `/ingat`,
  `/fokus`, `/stop`, `/status`, `/cuaca`, `/lagu`, `/lokasi [name]`, `/bantu`, plus
  pet-only `/clear`, `/dashboard`); none runs programs or reads files.
  `/lokasi` shows the active place; `/lokasi <name>` switches to a saved
  place (case-insensitive, or a unique start of the name) and answers with
  the new weather, or lists the saved names when there is no match.
- **Telegram.** One loop in the pet window long-polls through Rust. Rust
  passes on only messages from the paired private chat (`telegram_chat_id`);
  other chats are ignored silently; `/pair <code>` pairs a chat when the code
  matches. The offset is stored in `telegram_offset` after each batch, so
  messages sent while Nox was off are handled once on start. 401 stops the
  loop ("Token invalid") until a new token is saved; other errors back off up
  to 5 min. Reminders are delivered by the pet first; Telegram gets a copy.
  A location pin from the paired chat makes Nox ask for a name; the next
  plain message (within 10 min) saves the place, makes it active and replies
  with its weather. Pins from any other chat are dropped in Rust.

## Tables added in 0003 and 0004

| Table / columns | Holds |
|---|---|
| `notion_assignments` + `notion_status`, `course_notion_id`, `last_synced_at` | `status` is now Nox's own: `pending` / `done` / `removed` |
| `notion_courses` + `last_synced_at` | `status`: `in_progress` / `removed` |
| `nudges_sent (assignment_id, threshold)` | one row per nudge ever sent |
| `weather_cache` (existing) | `location` = "lat,lon", `forecast` = reading JSON |
| 0004: `places (id, name, label, latitude, longitude)` | saved places; setting `active_place_id` |
| 0004: `notion_courses` + `notion_status` | Notion's course status, for "current course" |
| 0004 settings | `briefing_time` default 07:30 (only the untouched 0003 default is moved), `location_detect_enabled` = `false` |

## Security notes

- Tokens (`notion_token`, `telegram_bot_token`, the Gemini API key, and the
  Notion/Google OAuth credentials and tokens) live only in Windows
  Credential Manager (service `com.lenovo.nox`). No command returns them; the
  UI only learns "saved / not saved". They never go into SQLite, a log, an
  error or an event payload. The dashboard holds a pasted token only until it
  is handed to `secret_set`.
- All outbound HTTP is Rust (reqwest, native TLS). The webview CSP still
  allows no remote connections.
- reqwest errors are stripped of their URL (a Telegram URL contains the
  token) and turned into `ApiError` before anything sees them; nothing in
  `http.rs`, `notion.rs`, `notion_auth.rs`, `weather.rs` or `telegram.rs` logs
  (a test fails if `notion.rs` or `notion_auth.rs` gains a print/log call).
- Notion is never written to. A database id is checked to be 32 hex digits
  before it reaches a request path; a token must be printable ASCII.
- Telegram answers only the paired private chat; the pairing code is random,
  single-use, expires after 10 minutes and never touches the database.

## Styling

Components use class names from the CSS files above; every value in those
files is a `var(--token)` from `tokens.css` (see `docs/TOKENS.md`). Inline
styles remain only for data-driven geometry (star positions, the lightning
glow position, the sprite's eye offsets). Tailwind is still imported in
`index.css` for its Preflight reset; no utility classes are used, so avoid
class names that collide with Tailwind utilities (`ring`, `shadow`, `border`,
`flex`, `grid`, `hidden`, ...).

The mint accent is fixed; the lightning blue (`--bolt`) is set at runtime from
`ui_bolt_color`. Both windows call `useAppearance()` at their root.

## Decorative motion

`NightSky` draws the header sky. Its CSS animations pause (`data-paused`) while
the dashboard is hidden or unfocused, stop under `html[data-animations="off"]`
(`ui_animations`), and are removed by the reduced-motion rule in `motion.css`.
`Lightning` is mounted only when animations and `ui_lightning` are on, motion
is not reduced, and the window is active; unmounting clears its timers.

A strike: every 15-45 s, half the time a bolt from `generateBolt()` (midpoint
displacement, 32 or 64 segments, 1-3 fading branches, blurred glow) and half
the time sheet lightning (a glow in a cloud). Opacity follows a real flash
curve (flash, ~60 ms dim, second flash, ~500 ms fade) via the Web Animations
API. At most two flashes per strike and strikes 15 s apart keep it far under
3 flashes per second; the sky glow never exceeds 0.12 opacity.

## Todos page

```
QuickAdd ─ todoParse.parseQuickAdd ─┐            pet /todo, Telegram ─┐
                                     ▼                                 ▼
                     todoRepo.createFromQuickAdd (#list → todo_lists, @course → notion_courses)
                                     │ emits todos:changed
Todos page: listTodos + Notion assignments ─► todoLogic.buildList(view, search, sort) ─► groups ─► rows
                                            └► viewCounts / summary (header line, chip counts)
```

- **Data (migration 0005).** `todos` gained `due_time`, `priority` (0-3),
  `list_id`, `estimate_pomodoros`, `repeat_rule`, `sort_order`,
  `completed_at`, `course_name`, `source_notion_id` (unique when set). New
  `todo_lists` (one `is_default`, at most 8, colors from `--list-*`) and
  `todo_subtasks` (deleted with their todo by a trigger, since foreign keys
  are per connection). `pomodoro_sessions.todo_id` counts focus per todo.
  The backfill split any `due_date` with a time, put every todo in the
  default list and set `completed_at` for finished ones.
- **Quick add.** Symbols anywhere (`!high`, `#list`, `@course`, `~3p` /
  `~25m`); dates, times and repeats only from the end of the text, so a
  sentence that merely contains "besok" or "3 hari" gets no date. The
  "Nox understood" chips show the parse as you type. Unknown `#names` go to
  the default list (the page says so). Home's add field and `/todo` use it.
- **Views.** Today = overdue + due today, Upcoming, Inbox (no date),
  Overdue, Done, All. Grouped by due date only (Overdue, Today, Tomorrow,
  each later day, No date, Completed); sorted by due date then time by
  default. Search covers title, notes and course. The page loads every open
  todo plus the latest 300 done ones (`DONE_LOADED`); groups use
  `content-visibility` so 500 rows stay smooth.
- **Completing.** A toast "Marked done · title" with Undo for 5 s. A
  repeating todo spawns its next occurrence (`nextDue`: one step after its
  due date, moved past today so it is never born overdue; monthly keeps the
  day, clamped); Undo deletes that occurrence again.
- **Details panel.** Autosaves (600 ms debounce or on blur; pending edits are
  sent when the panel closes). "Remind me" adds a `reminders` row with
  `todo_id`, which the row shows as a bell and the Reminders card as
  "linked todo". "Start focus" sends `pomodoro:cmd` with `todoId`.
- **Notion rows.** With Notion set up, "Show Notion assignments" (setting
  `todos_show_notion`, on by default) mixes in the radar's assignments
  (same current-course rules) as read-only rows. "Add to my todos" copies
  one into `todos` with `source_notion_id`; a second click finds the copy,
  and the unique index refuses a duplicate even if two windows race. A
  copied assignment shows once, as the copy. Notion is never written to.
- **Keys.** N new, / search, ↑↓ move between rows, Space done, Enter open,
  Esc closes the panel (or select mode) before the dashboard's own Esc.
  Nothing fires while a field has focus.
- **Dev seed.** In `npm run tauri dev`, `window.__noxSeedTodos(500)` in the
  dashboard devtools fills the list for a performance check; it is not in
  the UI or the release bundle's behaviour.

## Home's message

`pickSuggestion()` picks, in order: the oldest overdue todo, something due
today, open habits, an idle line. No model call. "Start focus" sends
`pomodoro:cmd`; "Later" snoozes that suggestion for an hour in memory.

## Tests

`npm test` runs Vitest on the pure modules in `src/lib/*.test.ts`.

## Notion write-back (queue step 01)

Off until Bas turns on **Notion writes** (`notion_write_enabled`, migration
0006). Exactly three writes exist, all in `src-tauri/src/notion.rs`:

- **Done**: `notion_set_done` reads the page first (the Done property must
  really be a checkbox), then PATCHes a body with one key, the Done
  checkbox. Nothing else is sent.
- **Create**: `notion_create_assignment` POSTs a page with only the title,
  date and course relation properties.
- **Update**: `notion_update_assignment` reads the page right before the
  PATCH (title and date properties must have the title and date types), then
  PATCHes only the title and/or date, each only under the compare-and-set
  rule below.

Property names come from the mapping settings (`notion_map_*`, default the
template's Name, Date, Courses, Done), are checked, and are the only keys a
write body can hold. Grade, Weight, Weighted Mark and the Courses database
are never written. There is no command or code path that deletes, archives,
moves or edits anything else, or touches another database. A 403 on a write
becomes `readOnly` ("enable Update/Insert content"). Ids are 32 hex digits;
dates and `syncedAt` are checked before they reach a request.

**Conflict rule for title and date: per-field compare-and-set, no
timestamps.**

- An update holds only the fields Bas really changed (a diff, never the
  whole form). Each field carries its base, the value he saw before the
  change: `base_name`, and `base_due` (or `base_date_iso`, Notion's raw start,
  after "use my value"). The details panel passes the title it showed when
  typing began. A title that went stale while the field had focus is never
  sent: "unchanged" equals the base he saw, not the newest local copy.
- Sending is two calls. First a `checkOnly` read; the local row is refreshed
  from it (`refreshLocal`, same mapping as the sync). If it cannot be
  refreshed, nothing is written: the row fails as `unverified`, with Retry.
- Then the write. Rust reads the page again right before the PATCH, per
  field:
  - Notion already holds the new value: nothing to write.
  - Notion holds the base: the field is written.
  - Notion holds anything else: the field is **not** written and comes back
    as a conflict with Notion's value. The other field is still written.
  Dates compare as the same day (date only) or the same instant (with a
  time; offsets and `.000` may differ). An empty base matches an empty date.
- A conflict is never settled silently.
  - The row becomes `failed` at once with `{ kind: "conflict", fields,
    values: [{ field, mine, notion, notion_raw }] }`. Its payload is cut
    down to the fields in conflict, and the local row shows Notion's value.
  - The Todos row shows "Changed in Notion too". The details panel and
    Integrations show Nox's value next to Notion's, with **Use my value**
    and **Use Notion's value**.
  - "Use my value" (also what Retry does) makes Notion's value at the time
    of the conflict the new base. If Notion changed again since, that is a
    new conflict, not an overwrite.
  - "Use Notion's value" drops Nox's edit (status `resolved`).
  - A new edit of a field in conflict also settles that field.
- Left open: Notion has no conditional PATCH. A Notion edit that lands in
  the few hundred milliseconds between Rust's read and its PATCH can still
  be overwritten.

**Conflict rule for Done** (unchanged). Each queued Done keeps the local
copy's `last_synced_at` from when Bas ticked it (`synced_at`). Rust reads
the page; if Notion's `last_edited_time` is at or after that time (rounded
down to the minute), nothing is written and the fresh page comes back
`stale`. The outbox refreshes the local row from it and writes Done on top.

**Outbox** (`notion_outbox`, `src/lib/notionOutbox.ts`): every write is a row
first (`set_done`, `create` or `update`, JSON payload, `pending | sent |
failed | resolved`, attempts, last error). The pet window sends pending rows after every
sync (so on start), and when `notion:outbox` says one was queued. Five failed
attempts make a row `failed`, shown on Integrations with Retry and on the
Todos row ("Not saved to Notion"); a failed write is not reverted locally.
After each sync, `applyOutboxOverlay` puts pending and failed (not
conflicting) edits back on top of what the sync wrote, so an unsent edit
never disappears silently. While writes are off, rows wait and attempts are
not counted. A pending Done for the same page is updated, not doubled (Undo);
a pending update for the same page is merged (newest value per field, each
field keeping the base from its first edit; a field typed back to its base
drops out). A row is marked `sent` only if its payload is still the one that
was sent. An edit merged in meanwhile stays `pending`, and a write queued
during a flush makes that flush run once more.

Creates are not idempotent in Notion. After an attempt that may have reached
Notion (timeout, offline, bad response, 5xx), the row gets
`uncertain_since`; the next attempt passes it (minus a minute, Notion's
created_time has minute precision) and Rust looks for a page with that title
created since then before creating one. A sent create is mirrored into
`notion_assignments` and stored as the todo's `source_notion_id`, so the
next sync upserts the same row and the Todos page shows it once.

Where it is used: the checkbox on Notion rows in the Todos page (optimistic,
with Undo); with writes on, the title and date fields in a Notion row's
details panel (banner "Synced with Notion" instead of "Read-only"); "Send to
Notion" in a todo's details (a linked todo cannot be sent twice); and in the
pet chat and Telegram (shared `commands.ts` / `commandRunner.ts`):
`/tugas tambah <text>` (course from `@course`, matched by name against synced
courses; no match leaves the relation empty and says so), `/tugas selesai <n>`,
`/tugas ubah <n> <new title>` and `/tugas tunda <n> <date>` (date via the todo
parser, or `YYYY-MM-DD [HH:MM]`). n is from the `/tugas` list. Each replies
with a one-line summary, or "Notion writes are off".

## Google Calendar (queue step 02, Google delta)

Google Calendar is the main calendar source; the ICS feeds below stay as
"other calendar feeds". Setup for Bas: `docs/GOOGLE_SETUP.md`.

**OAuth** (`src-tauri/src/google.rs`): Authorization Code + PKCE (S256, a
64-character verifier) with a random `state`, scopes `calendar.readonly` and
`calendar.events` only, `access_type=offline` + `prompt=consent`. Connect binds
`127.0.0.1:0` (a random free port), opens the system browser with
`rundll32 url.dll,FileProtocolHandler` (no shell), waits up to 5 minutes for
`GET /?code=…&state=…` (other requests, like a favicon, get a 404 and are
ignored; a wrong state or `error=` ends the attempt), then exchanges the code
with the verifier. Client id/secret and the refresh token are Credential
Manager entries (`google_client_id`, `google_client_secret`,
`google_refresh_token`) that only `google.rs` can read: the `secret_*`
commands refuse them and no command returns them. The access token lives in
memory and is refreshed 60 s before it expires; a 401 drops it and retries
once (reads only; a create is never re-sent). Disconnect POSTs the refresh
token to Google's revoke endpoint (best effort), deletes it, and the
frontend forgets the Google calendars and their events. Granted scopes are
checked: without `calendar.events`, events cannot be created
(`google_can_create` = false, said on Integrations).

**What Bas sees** (Integrations → Google Calendar): Bas never types or
pastes a token.
- Before the first login there is one **one-time setup** field: Nox's OAuth
  client. `google_set_client(setup)` accepts the client file Google offers
  for download (`{"installed": {client_id, client_secret}}`) or a bare
  client ID. A "web" client is refused, and so is anything that is not a
  `….apps.googleusercontent.com` ID. The secret is optional (Google calls
  desktop apps public clients) and is sent to the token endpoint only when
  there is one.
- After that, the card shows only **Login with Google**.
- Logged in, it shows **Connected as \<email\>** and Disconnect. The email is
  the primary calendar's id (`GET calendars/primary`, no extra scope),
  stored in the `google_account` setting.
- When Google refuses the refresh token (`invalid_grant` or another 400/401
  from the token endpoint: expired, as after 7 days in Testing, or revoked),
  Rust deletes the useless token and sets `google_auth_state` = `expired`.
  `google_status` then reports `needsLogin`, the card says **Login needed
  again** with a **Login again** button, and the sync marks the Google
  calendars stale and keeps their events.
- A successful login sets the state to `ok`; Disconnect clears it (logged
  out, not "needs login"). "Change setup" (logged out only) forgets the
  client.

**Sync** (`src/lib/googleCalendar.ts`, run with the feeds by
`syncCalendars` in the pet window: start, every 30 min, `calendar:sync`):
`calendarList` first into `calendar_sources` (migration 0010; new: primary
on, others off; calendars no longer listed are removed with their events),
then per enabled calendar `events.list` with `singleEvents=true`. Without a
usable sync token (first run, a new local day, a re-enabled calendar) it is
a full list over yesterday … +30 days that replaces that calendar's rows;
otherwise incremental with `syncToken` (changed events replace theirs,
cancelled ones are deleted). A 410 on the token makes Rust fall back to a
full list in the same call. A failure keeps the rows and sets `last_error`
(the stale mark). Google rows live in `calendar_events` with `source =
'google'`, `feed_id` 0, `calendar_id`, `google_id`, `uid` = `google_id`,
`html_link`. Everything that reads events (`getEvents`: Home, briefing,
`/jadwal`, nudges) takes enabled feeds and enabled Google calendars alike.

**Creating events**: the only Calendar write, `google_create_event`: summary,
start, end, optional location, into the primary calendar. Never edits or
deletes. `/event <text>` (alias `/acara`) is parsed by `eventParse.ts` on top
of the shared quick-add parser: a time range `14:00-15:30`, a duration
`~1h` / `~90m`, a place after `di` / `at` (not when what follows is only a
time), default 1 hour, all-day without a time, today without a date, past
midnight when the end is earlier. The preview warns about overlapping timed
events (`overlapping` in `calendarLogic.ts`). After Confirm, the event is
stored locally at once and the reply includes its link.

**Pending actions** (`pending_actions`, `src/lib/pendingActions.ts` +
`confirmations.ts`): one confirmation flow for everything created from free
text, the step 03 capture proposals included (they no longer use an
in-memory map). Offering stores `{ kind, payload, source, expires_at = now +
10 min }`; the pet shows the question with Add / Edit / Cancel, Telegram with
inline buttons `pa:yes:<id>` / `pa:no:<id>` (Rust passes callback queries only
from the paired private chat, `from_paired_chat`). Confirm claims the row
atomically (`pending` → `running`, not expired, same source), so it runs at
most once; then `done` or `failed` with the reply in `result`. Edit (pet)
cancels it and returns the text: a capture opens Todos prefilled, an event
goes back into the chat input as its `/event` line.

**Nudges**: `calendar_nudge_minutes` now defaults to 60 (migration 0010 moves
an untouched 15 to 60), set on Integrations → Google Calendar.

## Calendar feeds (queue step 02)

Read-only ICS feeds (Google Calendar's "secret address in iCal format",
campus feeds), up to 5. A feed URL grants read access, so it is a secret: it
goes from the Integrations field straight to Rust (`calendar_feed_set`) and
Credential Manager as `calendar_feed_<id>`; the database keeps only the id
and a name (`calendar_feeds`, migration 0007). The `secret_*` commands cannot
reach these entries; only `calendar.rs` can.

`src-tauri/src/calendar.rs` fetches (https only, a redirect to anything else
is refused, 15 s, 5 MB) and expands with `icalendar` + `rrule`: RRULE within
yesterday … +30 days, EXDATE, RECURRENCE-ID overrides (moved or cancelled
occurrences), CANCELLED events left out, all-day events kept as dates.
TZIDs are read as IANA names (also a trailing `Area/City` of a prefixed id);
an unknown TZID or a floating time uses the timezone setting, default
Asia/Jakarta. Custom VTIMEZONE rules are not interpreted. RDATE is not
expanded. A rule the expander rejects still shows its first occurrence; a
broken file is an error, a broken event is skipped, nothing panics.

`src/lib/calendar.ts` (pet window): sync on start, every 30 minutes and on
`calendar:sync`; a good fetch replaces that feed's rows in
`calendar_events`, a failed one keeps them and stores `last_error` (shown as
"may be out of date"). Event nudges: `calendar_nudge_minutes` (default 60 since migration 0010,
0 = off) before each timed event, recorded in `calendar_nudges_sent` before
delivery (kind `calendar`, held during focus like other non-reminder kinds).
Home's "Today's schedule" lists today's events (all-day first) with a
now/next marker; the briefing lists them first; `/jadwal`, `/jadwal besok`,
`/jadwal minggu` answer in the pet chat and Telegram.

## Natural-language capture (queue step 03)

The small local model only extracts words; our code does the rest, and
nothing is saved without a confirmation. `src/lib/captureCore.ts` (pure,
tested) holds the pipeline:

1. **Cheap gate** (`mayBeTask`): only text with a trigger word (ingetin,
   remind me, tambah, catat, jangan lupa, besok, jam, deadline, …; for
   events rapat, meeting, kelas, class, acara, event, jadwal, kuliah,
   seminar, …) or a clock time goes to the model; "di / at <place>" counts
   only next to a weekday or a date (so "lagi di kos" stays chat).
   Everything else is plain chat, unslowed.
2. **Model** (`askJson("capture", …)` in `ai.ts`, the provider from Settings
   → AI; see AI provider below): temperature 0, a JSON schema, 20 s
   timeout. The system prompt carries today's date and time zone
   (`captureContext`); the user turn is the message alone. It returns `{ intent: todo | reminder | event | chat,
   title, datePhrase?, timePhrase?, endTimePhrase?, location?, priority?,
   list?, course? }`.
3. **Validation**: exactly that shape, known keys and enums only, length
   caps; anything else counts as a failure.
4. **Dates**: the phrases must appear in the user's own words, and are
   resolved by `todoParse` against today. The model never computes a date.
   A reminder without a time becomes a todo.
5. **Fallback**: on timeout, invalid JSON, no provider, a provider error or
   quota (402/429/daily limit), text that is plainly
   an instruction ("ingetin …", "catat …") goes through the deterministic
   parser; anything else is chat.

Events: the phrases go through the same parser (the model copies words, it
never computes a time or date). One rule of our own: for events, a bare
"jam 1" … "jam 6" (no pagi/siang/sore/malam, no am/pm) is the afternoon
("rapat jumat jam 2" = 14:00); without a day, the event is today if that
time is still ahead, else tomorrow. A location or end the user did not
write is dropped. `proposalToDraft` turns the proposal into the same
`EventDraft` `/event` uses, so creation is step 02's path
(`offerEvent` → pending action `event` → `google_create_event`). When
Google Calendar is not connected, `offerCapture` says so and offers the
event as a todo instead (`eventAsTodo`, title with the place).

Confirmation (all through `pending_actions`, see Google Calendar above):
the pet shows "Add todo “bayar kos” · tomorrow 07:00?" with
Add / Edit / Cancel (Edit opens Todos with quick-add prefilled via
`todos:prefill`). Telegram replies with a preview and inline Confirm /
Cancel buttons; Rust passes button presses (`callback_query`) through only
from the paired private chat and only with data Nox sets (`pa:yes:<id>`, a pending action; see Google Calendar above);
`telegram_send_buttons` / `telegram_answer_callback` are the two new
commands. Previews expire after 10 minutes (pending actions).

"Suggest steps" in a todo's details asks the model for 3-6 steps (JSON
array, validated), shown as a checklist with Add selected / Add all /
Dismiss; none is saved on its own. Setting `ai_capture_enabled` (migration
0008, default on) in Settings → Features.

Evaluation: `src/lib/capture.fixtures.json` (46 phrases, id + en, typos,
9 events); `capture.test.ts` and `captureEvent.test.ts` run them with a
mocked model; `npm run eval:capture [-- --model <name>]`
(`scripts/eval-capture.mjs` → `vitest.eval.config.ts` → `capture.eval.ts`)
runs them against the real local Ollama and prints, per intent, intent
accuracy, intent+fields accuracy and the median model latency (the first
call, loading the model, is reported apart), plus the CPU and RAM.

## Backups (queue step 04)

All data lives in one SQLite file, `%APPDATA%\com.lenovo.nox\nox.db`.
Secrets are not in it (Credential Manager), so a backup never holds a token.
`src-tauri/src/backup.rs` does the work; `src/lib/backupLogic.ts` (pure,
tested) holds the warning and offer rules.

- **How a copy is made:** always SQLite's own `VACUUM INTO` (the open file is
  never copied), into `nox-YYYYMMDD-HHMM.db` (`-2`, `-3`, … when the minute
  repeats). The copy is then opened read-only and checked with
  `PRAGMA integrity_check`; a copy that is not `ok` is deleted and the backup
  counts as failed.
- **Retention:** keep the newest `backup_keep` (default 14, 1-365). Only files
  named exactly `nox-YYYYMMDD-HHMM[-n].db` in the backup folder are ever
  deleted; anything else there is left alone.
- **When:**
  - the first start of each day, in the background (`last_backup_date`);
  - at startup, **before** the SQL plugin opens the database, when a migration
    is pending (`MAX(version)` in `_sqlx_migrations` is below the newest
    known one). If that backup fails, `run()` registers no migrations, the app
    runs on the old schema, and `backup_hold` tells Home and Settings why.
    A fresh install (no file yet) has nothing to back up.
  - "Back up now" in Settings.
- **Folder:** `backup_folder`, empty = not chosen yet, which uses
  `Documents\NoxBackups`. Nothing is picked silently: `backup_detect_folders`
  finds Google Drive for desktop (`X:\My Drive` / `X:\Drive Saya` on any drive
  letter, `%USERPROFILE%\My Drive`, `%USERPROFILE%\Google Drive`) and
  OneDrive (`%OneDrive%`, `%OneDriveConsumer%`, `%OneDriveCommercial%`,
  `%USERPROFILE%\OneDrive`) and offers each as `<found>\NoxBackups`, on Home
  once (until a pick or "Not now", `backup_folder_offer_done`) and always in
  Settings. Drive or OneDrive syncs the folder; Nox uploads nothing.
  A folder must be an absolute path on a drive that exists, without
  `<>"|?*`, not inside Nox's own data folder.
- **Status** in settings: `backup_last_at`, `backup_last_file`,
  `backup_last_error` (JSON error code, cleared by a success),
  `backup_last_error_at`. A failure shows a small warning on Home and in
  Settings until "Hide for today" (`backup_warn_dismissed` = that day).
  Event `backup:status` (Rust or dashboard → all) after every backup or
  backup setting change.

Commands: `backup_now(folder?)` → `{ file, size, at, deleted }`;
`backup_check_folder(folder)`, `backup_default_folder()`,
`backup_detect_folders()`, `backup_open_folder(folder)` (Explorer),
`backup_hold()`. Errors are plain codes: `folderInvalid`, `folderCreate`,
`copy`, `integrity`, `database`.

**Restore (manual, on purpose; there is no in-app restore):**

1. Quit Nox from the tray (closing the dashboard is not enough).
2. Copy the backup you want into `%APPDATA%\com.lenovo.nox`.
3. Rename the old `nox.db` (keep it until you are sure), then rename the
   backup to `nox.db`. Delete any `nox.db-wal` / `nox.db-shm` next to it.
4. Start Nox. If the backup is older than the app, pending migrations run on
   it (after a fresh pre-migration backup).

## Connect Notion (queue step 04, Notion login delta)

`src-tauri/src/notion_auth.rs`. OAuth for a **public** Notion integration
that Bas creates once (`docs/NOTION_SETUP.md`); the manual internal token
stays as "Advanced" and keeps working on its own.

- **Login:** Authorization Code, random `state` (checked in equal time),
  system browser (`rundll32`, no shell), redirect
  `http://localhost:47821/callback`. The port is fixed because Notion matches
  redirect URIs exactly and does not accept IP-address hosts; the listener
  binds 127.0.0.1 and, if free, ::1. A taken port fails with `offline`. Notion
  has no PKCE, so the code is exchanged with HTTP Basic (client id:secret)
  at `POST /v1/oauth/token` (`Notion-Version: 2026-03-11` on the OAuth
  endpoints; the data API stays on `2022-06-28`).
- **Secrets** (Credential Manager, only `notion_auth.rs` touches them, the
  `secret_*` commands refuse these names): `notion_client_id`,
  `notion_client_secret`, `notion_oauth_token`, `notion_oauth_refresh`.
- **Settings** (not secrets): `notion_auth_state` (`ok` / `expired` / empty),
  `notion_auth_workspace`, `notion_auth_account`. Event `notion:auth` (Rust or
  dashboard → all) after connect, disconnect, setup change or an ended login;
  the pet window syncs on it.
- **Token choice** (`notion_auth::with_token`, used by every `notion_*`
  command; sync, outbox and writes are unchanged): the OAuth token if saved,
  else the manual `notion_token`. On a 401/403 with the OAuth token, one
  refresh (serialized by a mutex, the rotated refresh token is kept) and one
  retry. Without a refresh token, `GET /v1/users/me` tells a dead token from
  an access problem. A refused refresh or a dead token deletes the OAuth
  tokens, sets `notion_auth_state = expired` ("Login needed again") and the
  request is repeated with the manual token when there is one. Offline during
  a refresh keeps the login. A 401 means Notion did nothing, so the retry is
  safe for a create.
- **Database check:** `notion_list_databases` (`POST /v1/search`, databases
  only, up to 10 pages) lists what the token can see; `databaseAccess()` in
  `src/lib/notionAuth.ts` marks the configured assignments/courses database
  `ok` / `missing` / `unset` and the card explains how to share a missing one.
  Each listed database can be picked as the assignments or courses database.

| Command | Used by | Returns |
|---|---|---|
| `notion_auth_status()` | both | `{ hasClient, connected, needsLogin, workspace, account, manualToken, redirectUri }`; never a secret |
| `notion_set_client(clientId, clientSecret)`, `notion_clear_client()` | dashboard | stores / forgets the public integration's credentials (clear disconnects first; the manual token stays) |
| `notion_connect()` | dashboard | browser login, code exchange, tokens stored; `{ workspace }` |
| `notion_disconnect()` | dashboard | revokes at `POST /v1/oauth/revoke` (best effort), deletes the OAuth tokens; `{ revoked }` |
| `notion_list_databases()` | dashboard | `{ id, title }[]` the current token can see |

## Now playing and lyrics (queue step 06)

A read-only mini player: what is playing and its lyrics. There are no
playback controls and nothing is saved about what was played.

**Source** (`src-tauri/src/nowplaying.rs`): Windows' system media sessions
(`Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager`,
"SMTC", Windows 10 1809+), through the `windows` crate (0.62, the version
Tauri already uses). Spotify desktop, browsers and other players report
there; no login, no Spotify Web API. One worker thread (`nowplaying`, MTA)
owns every WinRT object:

- It shows the session Windows marks as current (`GetCurrentSession`); with
  none, the first playing one.
- It subscribes to `CurrentSessionChanged`, `SessionsChanged` and, on the
  shown session, `MediaPropertiesChanged`, `PlaybackInfoChanged`,
  `TimelinePropertiesChanged`. Handlers only wake the thread; it re-reads and
  emits `nowplaying:state` if `worth_emitting` (track, status, art or a jump of
  more than 1.5 s against the extrapolated position, i.e. a seek). It also
  re-reads every second while a session exists (5 s otherwise) for players
  that miss events, and re-subscribes when the session or its app changes.
- Status: Playing 4 → playing; Paused 5 and Changing 2 → paused; others →
  stopped (stopped or no title = `active: false`).
- Timeline: duration = EndTime − StartTime (none when 0, e.g. a stream);
  `positionMs` is Position − StartTime as of `positionAt` = LastUpdatedTime in
  Unix ms (now, when the player leaves it empty or in the future).
- Album art: the thumbnail is decoded, scaled to at most 112 px
  (`Graphics.Imaging`, Fant) and re-encoded as JPEG, sent as a data URL
  (the CSP already allows `img-src data:`). Once per track.
- `nowplaying_enabled` = false stops reading (handlers removed) and emits
  the empty state; the worker follows `settings:changed`.

**Position**: the frontend moves the position on between updates
(`positionNow`: + time since `positionAt` while playing, clamped to the
duration) every 250 ms in the components that show it (`usePosition`); each
new state from Rust replaces the base, so seeks and pauses correct it.

**Lyrics** (`src-tauri/src/lyrics.rs`, `lyrics_get`): LRCLIB
(<https://lrclib.net/docs>), no key. `GET /api/get?track_name&artist_name&duration`
(whole seconds, 1-3600), and on a 404 or an empty record
`GET /api/search?track_name&artist_name`, where a result within ±2 s is used
(synced first), else plain text from the closest one within 15 s, else none.
Synced lyrics first, then plain, else none; an instrumental is none.
10 s timeout, the shared client's `User-Agent: Nox/<version>`. Calls are
serialized (one request at a time, and two windows asking at once make one
lookup). Results go to `lyrics_cache` (migration 0011): key = SHA-256 of the
normalised `artist|title|seconds`, `kind` synced/plain/none, `lyrics`,
`fetched_at`. A hit is never fetched again; "none" is trusted for 7 days.
Errors (offline, 429, 5xx) are not cached; the window shows "No lyrics
found" and tries that track again after 10 minutes at the earliest.
`lrc.ts` parses LRC: several times per line, `[offset:±ms]` (positive =
earlier), tags skipped, a time with no words is a pause (♪).

**Privacy**: only the title, the artist and the length in seconds are ever
sent to LRCLIB, and only while `lyrics_enabled` is on (checked in Rust before
any request and in the frontend before asking). Album, player, position and
anything else stay on the PC. With lyrics off, `lyrics_get` returns `off`
without a request. Cached lyrics stay in the local database (hashed key, but
the lyrics text itself shows which songs were looked up); now-playing state
is never written anywhere.

**Views**
- Home: "Now playing" card after Today's schedule: art, title, artist ·
  album, a progress bar with times, and synced lyrics as previous / current
  (mint) / next. Plain lyrics are a scrolling box without highlight. Quiet
  states: "Looking for lyrics…", "No lyrics found". Nothing playing: one line
  instead of the card. Feature off: nothing.
- Pet window: `NowPlayingStrip` above the sprite, `nowplaying_in_pet` (off by
  default). Shown only while a song plays, not during a focus session and not
  while the chat or a check-in is open. The window grows by `STRIP_HEIGHT`
  (56 = the strip's 44 px + the 12 px gap) so the dialog box keeps its room;
  the strip has no `data-hit`, so it never takes a click.
- Settings → Now playing and lyrics: `nowplaying_enabled` (on),
  `lyrics_enabled` (on), `nowplaying_in_pet` (off), `lyrics_offset_ms` (0,
  ±250 ms steps up to ±10 s, "Earlier" / "Later" / "Reset") with a live
  preview of the current line.
- `/lagu` (alias `/song`), pet chat and Telegram: title, artist and
  playing/paused. Never lyrics.

## AI provider (queue step 07)

Every model call goes through one interface, `AiProvider` in
`src/lib/ai.ts` (`text`, `json` with a schema, `stream` where the provider
can), so the provider is a setting, not code:

| Provider | Where | Notes |
|---|---|---|
| Gemini (default) | Rust `src-tauri/src/ai.rs`: `generateContent`, `streamGenerateContent?alt=sse` | key in Credential Manager (`gemini_api_key`), read only in Rust |
| Ollama (optional) | `src/lib/ollama.ts` → Rust `ollama_chat` | local; nothing leaves the PC |
| Claude | skeleton in `ai.ts` | rejects with `aiOff`; not selectable |

Callers: pet chat and Telegram chat (`chat`, feature `chat`), capture
(`askJson("capture")`), "Suggest steps" (`askJson("steps")`), the briefing
opener (`quickReply("briefing")`). `pickProvider` (aiCore.ts): Ollama for
everything when chosen; Gemini only for features whose "Send to cloud"
switch (`ai_cloud_<feature>`) is on; Off → none. With no provider, or on any
error, the caller falls back: capture to the plain parser, steps to "no
suggestions", the briefing to its static opener, chat to a plain message.

**Gemini in Rust** (`ai.rs`). Base
`https://generativelanguage.googleapis.com/v1beta`, header `x-goog-api-key`.
The key is never in a URL, error, event, log or the database; a test fails
if `ai.rs` gains a print/log call, and one checks that a provider echoing the
key back does not leak it into errors or events. JSON answers use
`generationConfig.responseMimeType = application/json` +
`responseJsonSchema`; the frontend still validates every field. Before
anything is sent, in this order:

1. `ai_provider` is `gemini` and `ai_cloud_<feature>` is not `false`, else
   `aiOff` (Rust checks this too, not only the frontend);
2. a key is saved, else `noToken`;
3. no pause is running and at most 10 calls in the last minute, else
   `cooldown { seconds }` (or `noCredit` during a 402 pause);
4. today's row in `ai_usage` (migration 0012, a count only) is below
   `ai_daily_limit` (default 200, 1-5000), else `dailyLimit`. The count goes
   up atomically before the request.

Errors: 400 mentioning the API key or FAILED_PRECONDITION, 401, 403 →
`unauthorized` ("wrong key, or the API is not enabled"); other 400 →
`http 400`, unless it names the model → `modelUnsupported` (as is any 404);
402 → `noCredit` and a 30-minute pause (saving a key ends it); 429 → `cooldown`, paused for Retry-After, else
the body's `retryDelay`, else until midnight Pacific for a daily quota, else
60 s; 5xx → `providerDown { status }`; 30 s timeout → `timeout`. Nothing is retried
automatically, so a quota error never turns into a stream of requests, and
capture uses the plain parser meanwhile.

**What is sent** (also written next to each switch in Settings → AI):

- chat: the persona prompt with the user's name and the current date/time
  (no location for a cloud provider), the last 6 turns and the new message;
- capture: the message plus one line with today's date, weekday and time zone;
- steps: the todo's title and notes;
- briefing: the opener request with the name.

Never tokens, secrets, raw database rows, or Notion / Google data. The model
never computes dates (todoParse does), and nothing it proposes is saved
without a confirmation (pending actions).

**Settings → AI** (`widgets/AiSettings.tsx`): provider (Gemini / Ollama /
Off). With Gemini: the free-tier note, the write-only key field
(`ai_set_key` / `ai_clear_key`), the model dropdown from `ai_models`
(models.list; by default only the allow-list `is_stable_model`:
`gemini-<n>[.<n>]-flash`, `-flash-lite` or `-pro`, optionally `-NNN`; "Show
all models" (`ai_show_all_models`, off) adds other text models; image, tts,
audio, music, embedding, robotics, research, video, live and transcribe
are never listed. A saved model that is no longer listed or visible is
replaced by `chooseModel` (3.5 Flash-Lite, 2.5 Flash-Lite, newest stable
flash) and Settings says so), Test connection (`ai_test`: which model answered and how fast),
today's calls and the daily limit, a pause notice, the four "Send to cloud"
switches, and links to AI Studio's usage, billing and API key pages
(`ai_open_page`, fixed URLs only). Default model `gemini-3.5-flash-lite`
(stable, free tier), never a `-latest` alias. The Ollama model name stays
under General.

| Command | Returns |
|---|---|
| `ai_generate(request)` | the answer text (JSON text with a schema) |
| `ai_stream(requestId, request, onEvent)`, `ai_cancel(requestId)` | events `text` / `error` / `end` |
| `ai_status()` | `{ hasKey, model, callsToday, dailyLimit, pausedSecs, paused }`, never the key |
| `ai_set_key(key)`, `ai_clear_key()` | nothing; the key is never returned |
| `ai_models()` | `{ id, displayName }[]`, text models only; not counted as a call |
| `ai_test(model?)` | `{ model, ms }`; counted as a call |
| `ai_open_page(page)` | opens `usage`, `billing` or `keys` in AI Studio |

**Token exchange** (`src-tauri/src/token_exchange.rs`): the one place that
decides where an OAuth code or refresh token is exchanged. Today
`Exchange::Local` for Notion (Nox posts to Notion with the saved client
secret); `notion_auth.rs` calls `notion_post` instead of posting itself. A
published Nox would add a server variant there, so no client secret ships
with the app. The server is not built.
