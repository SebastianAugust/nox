# Queue 06: Now playing and lyrics (mini music player)

Status: **done. Reading from Windows was partly checked live; lyrics were not tested live.**
All five gates are green:

- `tsc --noEmit`
- `npm run build`
- `npm test`: 284 tests, 20 of them new
- `cargo check`: no warnings
- `cargo test`: 100 tests, 17 of them new, plus 2 live checks marked `#[ignore]`

Nothing was committed or pushed. The other uncommitted work (Notion login, Google fixes) was
left as it was. Where this step touched the same files (`lib.rs`, `i18n.ts`, `dashboard.css`,
`ARCHITECTURE.md`), it only added lines.

## Step 0: are the two approaches workable? (checked 2026-11-30)

| Question | Finding | Source |
|---|---|---|
| Can Nox read what is playing from Windows? | **Yes.** `GlobalSystemMediaTransportControlsSessionManager` has `RequestAsync`, `GetCurrentSession` ("the session the system believes the user would most likely want to control"), `GetSessions`, and the events `CurrentSessionChanged` and `SessionsChanged`. Each session has `TryGetMediaPropertiesAsync` (Title, Artist, AlbumTitle, Thumbnail), `GetPlaybackInfo` (status codes Closed 0, Opened 1, Changing 2, Stopped 3, Playing 4, Paused 5), `GetTimelineProperties` (StartTime, EndTime, Position "current as of LastUpdatedTime", LastUpdatedTime in UTC), and the three `…Changed` events. It needs Windows 10 1809 or later. | [SessionManager](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmanager) · [Session](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssession) · [TimelineProperties](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessiontimelineproperties) · [PlaybackStatus](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionplaybackstatus) · [MediaProperties](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmediaproperties) |
| Does an unpackaged desktop app (Tauri) get access? | Microsoft's pages list the `globalMediaControl` capability but say nothing about unpackaged Win32 apps. **Verified on this PC instead:** a plain test process (no package, no manifest) opened the manager and read the current session's title, artist, status, duration, position and album art. | `cargo test smtc_is_reachable -- --ignored` and `full_read_of_the_current_session` (see "Live checks") |
| LRCLIB API | `GET /api/get` takes `track_name` and `artist_name` (required), plus optional `album_name` and `duration` (seconds, 1-3600). It matches when the duration is within ±2 s. A miss is a 404 with `{"name":"TrackNotFound"}`. `GET /api/search` takes `q` or `track_name` (+ `artist_name`) and returns at most 20 records. A record has `syncedLyrics` (LRC) and `plainLyrics`, which are null for instrumentals, and `instrumental`. Malformed queries get a plain-text answer, so check before parsing JSON. | [lrclib.net/docs](https://lrclib.net/docs) (full text at lrclib.net/docs.txt) |
| LRCLIB limits and etiquette | "No API key is required." The limits are approximate and not part of the contract: about 45/min for generic clients and about 90/min for identified clients. A 429 comes with `Retry-After`. Requests should be sequential, with a short gap during batch work. Clients must identify themselves in the User-Agent: name, version and a homepage link or email. | same |
| LRCLIB terms / licence | **The docs mention no terms of use, licence or attribution rule** for the lyrics data, and link to no terms page. Nox only shows lyrics locally to Bas and never republishes them. | same |

**Verdict:** both approaches work as planned and need no alternative.

**One gap to note:** LRCLIB asks for a homepage link or email in the User-Agent. Nox sends only
`Nox/<version>`, as the task specified. That falls in the "identified client" tier as far as
the docs say. Adding an email or URL would follow their request exactly, but it would put
something personal into every request, so it was left out. Bas can add one in `http.rs` if he
wants.

## What was built

### Now-playing source, `src-tauri/src/nowplaying.rs` (new)

- **One worker thread** (`nowplaying`, multithreaded apartment) owns every WinRT object:
  - Session events only wake the thread: media properties, playback info, timeline, current
    session changed and session list changed.
  - The thread then re-reads the session and emits `nowplaying:state`.
  - It also re-reads every 1 s while a session exists (every 5 s otherwise). This catches
    players that miss events, and covers the checklist's "within a second".
- **Which session:** the one Windows marks as current. If there is none, the first session
  that is playing.
  - The worker re-subscribes when an event reports a switch, or when the session or its app
    changes.
  - No session gives the empty state.
- **Status:** Playing → `playing`. Paused and Changing (between tracks) → `paused`. Everything
  else → `stopped`. No title, or stopped, means `active: false`.
- **Timeline:**
  - Duration = EndTime − StartTime. It is `null` when there is no timeline (a stream).
  - Position as of LastUpdatedTime, sent as Unix ms.
  - An empty or future stamp is replaced by "now".
- **When it emits:** only on a change of track, status, art or duration, or on a position jump
  of more than 1.5 s against the extrapolated position (a seek). A player that restamps the
  same moving position every second does not flood the windows.
- **Album art:** the thumbnail is decoded, scaled to at most 112 px (Fant) and re-encoded as
  JPEG with `Windows.Graphics.Imaging`. It is sent as a data URL, about 6 KB, made once per
  track. The CSP already allowed `img-src data:`.
- **`nowplaying_enabled` off:** the event handlers are removed, the worker stops reading, and
  it emits the empty state. It follows `settings:changed`.
- **`nowplaying_get`:** returns the last state, for views that open later and for `/lagu`.
- **Dependency:** `windows` 0.62 (features `Foundation`, `Media_Control`, `Storage_Streams`,
  `Graphics_Imaging`, `Win32_System_WinRT`). This is the version Tauri already pulls in, so
  `Cargo.lock` gained one line and no new crate. It is declared Windows-only; another OS gets a
  stub with nothing ever playing.

### Lyrics, `src-tauri/src/lyrics.rs` (new)

- **`lyrics_get(title, artist, durationSec)`** looks up lyrics in this order:
  1. `GET /api/get` with `track_name`, `artist_name` and `duration` in whole seconds.
  2. On a 404 or an empty record: `GET /api/search` with `track_name` and `artist_name`. A
     result within ±2 s is used, synced first. Otherwise plain text from the closest result
     within 15 s: probably another version, so its words may fit but its timing does not.
     Otherwise none.
- **What it returns:** synced, else plain, else none. An instrumental counts as none.
- **Requests:** 10 s timeout, the shared client's `User-Agent: Nox/<version>`.
- **One at a time:** a `tokio` mutex serializes the calls, so requests are sequential (as
  LRCLIB asks) and two windows asking about a new track at once make only one lookup.
- **Cache, `lyrics_cache` (migration 0011):**
  - key = SHA-256 of the normalised `artist|title|seconds`; plus `kind`, `lyrics`, `fetched_at`
  - a cached track is never fetched again
  - "none" is trusted for 7 days
  - errors (offline, 429, 5xx, bad answer) are not cached
- **Lyrics switched off:** checked in Rust before anything else. The command returns
  `{ kind: "off" }` without any request.
- **Deviation from the task text:** the task's command signature listed an optional `album?`.
  It was **left out**, because the step's privacy rule says only title, artist and duration go
  to LRCLIB. A parameter that is never sent would only invite misuse later.

### Frontend

- **`src/lib/lrc.ts`** (pure, tested) handles:
  - several timestamps per line
  - `[mm:ss]`, `.x`, `.xx`, `.xxx` and `:xx` fractions
  - `[offset:±ms]`, where positive means earlier, as in the LRC convention
  - tags skipped
  - CRLF line endings
  - a time with no words, shown as a pause (♪)
  - blank-line folding for plain lyrics
  - finding the line at a position (binary search), and the previous / current / next lines
- **`src/lib/nowPlayingLogic.ts`** (pure, tested) holds:
  - `positionNow`: extrapolates while playing, clamps to the duration, and each update resets
    the base
  - `formatTime`, `trackKey`, `lyricsWanted` (needs a title, an artist and a length of 1 s to
    1 h, so a stream with no timeline gets no lookup)
  - offset parsing (±250 ms steps, at most ±10 s) and the pet-strip visibility rule
- **`src/lib/nowPlaying.ts`** has the hooks:
  - `useNowPlaying`: listens first, then asks `nowplaying_get`
  - `usePosition`: re-renders every 250 ms, only while playing
  - `useMusicSettings`: follows `settings:changed`
  - `useLyrics`: one lookup per track per window. A failed lookup shows "No lyrics found" and
    is tried again after 10 minutes at the earliest.
- **Home** (`widgets/NowPlaying.tsx`), placed after Today's schedule:
  - album art, title, artist · album, a progress bar with times
  - synced lyrics as three lines: previous, current (mint) and next
  - plain lyrics as a scrolling box with no highlight
  - quiet "Looking for lyrics…" and "No lyrics found" states
  - nothing playing: one muted line instead of the card; feature off: nothing
  - no playback controls; the ticking is limited to the card's inner part
- **Pet window** (`components/NowPlayingStrip.tsx`): the title · artist and the current lyric
  line, above the sprite.
  - Shown only when `nowplaying_in_pet` is on (off by default) and a song is playing.
  - Hidden during a pomodoro focus session and while the chat or a check-in is open.
  - The window grows by `STRIP_HEIGHT` (56), so the dialog box keeps all its room.
  - The strip has no `data-hit`, so clicks pass through it and it never blocks anything.
- **Settings → Now playing and lyrics:**
  - toggles: show what's playing, lyrics, show under Nox (the last two are disabled while the
    first is off)
  - **Lyrics timing:** "Earlier" / "Later" in 250 ms steps, "Reset", and the value in words
    ("0.5 s earlier")
  - a **live preview** that shows the current line with the offset applied while a song with
    timed lyrics plays
- **Focus:** during focus the strip hides and nothing pops up (no `deliver()` call anywhere in
  this feature). The Home card keeps updating.
- **`/lagu`** (alias `/song`) in the pet chat and Telegram, through the shared parser and
  runner:
  - with a song: "Playing: title · artist" or "Paused: …"
  - otherwise: "Nothing is playing right now", or "Now playing is turned off in Settings"
  - never lyrics
  - added to the `/bantu` help lists (en + id)
- **Look:** Night Lair, with every value from `tokens.css`:
  - surface-2 rows, the mint current line, the progress bar in the lightning blue with its glow
  - the pixel font for times
  - the `--overlay` background for the pet strip
- **Copy:** i18n en + id, plain wording.

### Migration

`src-tauri/migrations/0011_now_playing.sql` (new; no older migration was changed):

- the `lyrics_cache` table
- the settings `nowplaying_enabled` = true, `lyrics_enabled` = true, `lyrics_offset_ms` = 0,
  `nowplaying_in_pet` = false (`INSERT OR IGNORE`)

It is registered as version 11 in `lib.rs`, so the existing pre-migration backup runs before it
on the next start.

## Files changed by this step

New:

- `src-tauri/migrations/0011_now_playing.sql`
- `src-tauri/src/nowplaying.rs`
- `src-tauri/src/lyrics.rs`
- `src/lib/lrc.ts`, `src/lib/lrc.test.ts`
- `src/lib/nowPlayingLogic.ts`, `src/lib/nowPlayingLogic.test.ts`
- `src/lib/nowPlaying.ts`
- `src/components/NowPlayingStrip.tsx`
- `src/dashboard/widgets/NowPlaying.tsx`
- `src/dashboard/widgets/MusicSettings.tsx`
- `docs/reports/queue-06-now-playing-lyrics.md`

Changed:

- `src-tauri/Cargo.toml`: the `windows` dependency, Windows only
- `src-tauri/Cargo.lock`: one line
- `src-tauri/src/lib.rs`: the modules, migration 11, the managed states, starting the worker,
  and two commands. These were additions only; the Notion changes already in this file are
  untouched.
- `src/App.tsx`: the strip, and the window height while it shows
- `src/dashboard/pages/Home.tsx`: the card
- `src/dashboard/pages/Settings.tsx`: the card and its keys
- `src/lib/commands.ts`, `src/lib/commandRunner.ts`, `src/lib/commandParser.test.ts`: `/lagu`
- `src/lib/i18n.ts`: new strings, and `/lagu` in the four help texts
- `src/styles/dashboard.css`, `src/styles/pet.css`: appended
- `docs/ARCHITECTURE.md`: layout, event, commands, and a "Now playing and lyrics" section with
  the privacy note
- `docs/prompts/queue/PROGRESS.md`

## Privacy

- **To LRCLIB:** only the title, the artist and the length in whole seconds, and only while
  "Lyrics" is on. Rust checks the setting before any request, and the frontend does not ask
  when it is off. A Rust test with a fake LRCLIB asserts the exact query keys
  (`track_name`, `artist_name`, `duration`; the search drops `duration`).
- **Never sent:** the album, the player, the position, the art or anything else.
- **The state** of what is playing lives only in memory and goes only to the two Nox windows.
- **What stays on the PC:** cached lyrics stay in the local database. The key is a hash, but a
  cached lyrics text still shows which songs were looked up. No listening history is kept
  (no times, no play counts).
- **Telegram:** `/lagu` sends the title, artist and status to Bas's paired chat, and nothing
  more.

## Tests

- **Rust:**
  - status mapping, DateTime → Unix ms, timeline normalisation (no timeline, offsets, clamps,
    future stamps)
  - session choice, art box fitting, emit rules (restamp vs seek, pause, track change, late
    art), JSON shape
  - LRCLIB against a **fake HTTP server** on 127.0.0.1: an exact match (query keys and
    User-Agent checked), the search fallback, nothing found, 429 and a plain-text answer
  - record and search-result picking, the cache key and durations
  - the cache: a positive answer kept for years, none for 6 vs 8 days, errors not cached, no
    second request for a cached track
  - the migration's seeded settings
- **TypeScript:**
  - LRC fixtures (multiple times, offset, every time form, CRLF), plain lines, line lookup,
    the three lines
  - extrapolation (playing, paused, a seek correcting it, end clamp, no timeline), times,
    track keys, when lyrics are asked for, offset steps and limits, the strip rule
  - `/lagu` parsing and replies

## Live checks (on this PC, 2026-11-30)

With a session already present in Windows (a paused song in a player), the two ignored tests
were run once:

- `cargo test smtc_is_reachable -- --ignored --nocapture`: the manager opened from an
  unpackaged process, and the current session's title and artist were read.
- `cargo test full_read_of_the_current_session -- --ignored --nocapture`: Nox's own `read()`
  gave status `Paused`, a duration (243 s), a position, a valid `positionAt`, and album art as
  a JPEG data URL of 5,943 bytes.

## Not tested live

- **Events and the worker loop in the running app:** the `nowplaying:state` emits, a session
  switch, a seek, pause/skip timing, playing-state extrapolation against a real track. Only the
  one paused read above was done, outside the app.
- **Browsers and podcasts** as sources (title or artist missing, no timeline).
- **LRCLIB itself.** It was not reached from here; everything ran against the fake server. The
  real ±2 s matching, search quality and rate limits are unverified.
- **The UI in the running app:** the Home card, the pet strip and window growth, the click-through
  over the strip, the Settings preview. Only `tsc` and `build` checked them.
- **`/lagu` over Telegram.** Only the parser, the renderer and the runner's code path were
  checked.

## Manual checklist for Bas (from file 06)

1. Play a song in Spotify desktop: the Home card shows art, title, artist and a moving progress bar.
2. A song with synced lyrics highlights the right line; adjust the offset until it feels in time.
3. A song without lyrics shows the quiet empty state; a podcast or video in the browser does not crash anything.
4. Pause, skip, seek: the card follows within a second.
5. Turn lyrics off: no request to LRCLIB is made.
6. Enable the strip in the pet window; start a focus session and confirm it hides.
7. `/lagu` from Telegram shows the current track.

Tips for 5: with lyrics off, start a song Nox has never seen. The card shows no lyrics block,
and a network monitor (Resource Monitor → Network, or Fiddler) shows no connection to
`lrclib.net`. For 2: Settings → Now playing and lyrics → "Earlier" / "Later" while the song
plays. The preview line under the buttons moves live.
