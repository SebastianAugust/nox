//! What is playing, read from Windows itself: the system media sessions
//! (`GlobalSystemMediaTransportControlsSessionManager`, "SMTC") that Spotify
//! desktop, browsers and other players report to. No login, no web API.
//!
//! One worker thread owns every WinRT object. Session events (media
//! properties, playback info, timeline, current session, session list) only
//! wake it up; it then reads the current session and emits
//! `nowplaying:state` when something changed. It also re-reads every second
//! while a session exists (every 5 s otherwise), as a safety net for players
//! that do not raise every event.
//!
//! Position: Windows reports a position "as of LastUpdatedTime". The state
//! carries both (`positionMs`, `positionAt` in Unix ms); the frontend
//! extrapolates between updates (`positionNow` in `nowPlayingLogic.ts`) and
//! every real update corrects it.
//!
//! Nothing here is stored or sent anywhere: the state lives in memory and
//! goes to the two Nox windows only. The album art is resized to at most
//! `ART_MAX` px and sent as a JPEG data URL.

use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager};

/// Longest side of the album art sent to the windows (2x the Home card's 56 px).
pub const ART_MAX: u32 = 112;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    /// False when nothing is playing, there is no session, or the feature is off.
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// `data:image/jpeg;base64,…`, or None when the player gave no art.
    pub art: Option<String>,
    pub status: Status,
    /// None when the source has no timeline (some browser streams).
    pub duration_ms: Option<u64>,
    /// Position at `position_at`.
    pub position_ms: u64,
    /// Unix ms at which `position_ms` was true.
    pub position_at: i64,
}

/// The last state the worker emitted, for windows that open later and `/lagu`.
#[derive(Default)]
pub struct NowPlayingState(pub Mutex<NowPlaying>);

#[tauri::command]
pub fn nowplaying_get(state: tauri::State<'_, NowPlayingState>) -> NowPlaying {
    state.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

// ── Pure helpers (tested) ────────────────────────────────────────────────────

/// SMTC playback status codes: Closed 0, Opened 1, Changing 2, Stopped 3,
/// Playing 4, Paused 5. "Changing" (between tracks) is treated as paused, so
/// the position does not run on.
pub fn status_from_code(code: i32) -> Status {
    match code {
        4 => Status::Playing,
        2 | 5 => Status::Paused,
        _ => Status::Stopped,
    }
}

/// 100-ns ticks between 1601-01-01 (Windows DateTime) and 1970-01-01.
const EPOCH_DIFF_TICKS: i64 = 116_444_736_000_000_000;

/// A WinRT DateTime (100-ns ticks since 1601) as Unix ms; None for 0 or earlier
/// than 1970 (players that never fill it in).
pub fn unix_ms_from_datetime(ticks: i64) -> Option<i64> {
    if ticks <= EPOCH_DIFF_TICKS {
        return None;
    }
    Some((ticks - EPOCH_DIFF_TICKS) / 10_000)
}

/// Duration, position and the moment the position was true, from the raw
/// timeline (TimeSpans in 100-ns ticks). A timeline with no length (start =
/// end = 0) means the source has none. A missing or future `updated` stamp
/// (some players) is replaced by `now`, and a stamp older than an hour while
/// paused does not matter since paused positions are not extrapolated.
pub fn timeline(
    start_ticks: i64,
    end_ticks: i64,
    position_ticks: i64,
    updated_ms: Option<i64>,
    now_ms: i64,
) -> (Option<u64>, u64, i64) {
    let duration_ms = (end_ticks - start_ticks) / 10_000;
    let duration = (duration_ms > 0).then_some(duration_ms as u64);
    let mut position = ((position_ticks - start_ticks) / 10_000).max(0) as u64;
    if let Some(d) = duration {
        position = position.min(d);
    }
    let at = match updated_ms {
        Some(t) if t <= now_ms + 2_000 => t,
        _ => now_ms,
    };
    (duration, position, at)
}

/// Which session to show: the one Windows marks as current; without one, the
/// first session that is playing (so a lone player still shows up).
pub fn pick_session(current: Option<usize>, statuses: &[Status]) -> Option<usize> {
    current.or_else(|| statuses.iter().position(|s| *s == Status::Playing))
}

/// Scale (w, h) to fit inside max × max, keeping the aspect ratio; never up.
pub fn fit_within(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (max, max);
    }
    if w <= max && h <= max {
        return (w, h);
    }
    if w >= h {
        (max, ((h as u64 * max as u64) / w as u64).max(1) as u32)
    } else {
        (((w as u64 * max as u64) / h as u64).max(1) as u32, max)
    }
}

/// Whether a freshly read state is worth an event. Positions are compared as
/// "where would the frontend think we are now", so a source that restamps the
/// same moving position every second does not flood the windows, while a
/// seek (a jump of more than 1.5 s) or any other change does.
pub fn worth_emitting(last: &NowPlaying, next: &NowPlaying) -> bool {
    let same_track = last.active == next.active
        && last.title == next.title
        && last.artist == next.artist
        && last.album == next.album
        && last.art == next.art
        && last.status == next.status
        && last.duration_ms == next.duration_ms;
    if !same_track {
        return true;
    }
    let projected = |s: &NowPlaying, at: i64| -> i64 {
        let base = s.position_ms as i64;
        if s.status == Status::Playing {
            base + (at - s.position_at).max(0)
        } else {
            base
        }
    };
    (projected(last, next.position_at) - next.position_ms as i64).abs() > 1_500
}

// ── The worker ───────────────────────────────────────────────────────────────

/// Messages for the worker thread.
pub enum Msg {
    /// Something in the current session changed: read it again.
    Refresh,
    /// The current session or the session list changed: subscribe anew.
    Resubscribe,
    /// The `nowplaying_enabled` setting changed.
    Enabled(bool),
}

pub struct Worker(pub Mutex<Option<std::sync::mpsc::Sender<Msg>>>);

/// Start the reader (once, from setup). Off when `nowplaying_enabled` is
/// "false"; follows that setting live.
pub fn start(app: &AppHandle) {
    use tauri::Listener;
    let (tx, rx) = std::sync::mpsc::channel::<Msg>();
    app.manage(Worker(Mutex::new(Some(tx.clone()))));

    let handle = app.clone();
    app.listen("settings:changed", move |event| {
        if event.payload().contains("\"nowplaying_enabled\"") {
            let handle = handle.clone();
            // Off the event thread: this reads the database.
            std::thread::spawn(move || {
                let on = crate::db::read_setting(&handle, "nowplaying_enabled").as_deref() != Some("false");
                if let Some(w) = handle.try_state::<Worker>() {
                    if let Some(tx) = w.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        let _ = tx.send(Msg::Enabled(on));
                    }
                }
            });
        }
    });

    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("nowplaying".into())
        .spawn(move || {
            let on = crate::db::read_setting(&app, "nowplaying_enabled").as_deref() != Some("false");
            platform::run(app, rx, tx, on);
        });
}

fn publish(app: &AppHandle, next: NowPlaying) {
    use tauri::Emitter;
    if let Some(state) = app.try_state::<NowPlayingState>() {
        *state.0.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    }
    let _ = app.emit("nowplaying:state", next);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
mod platform {
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
    use std::time::Duration;

    use base64::Engine;
    use tauri::AppHandle;
    use windows::core::Result;
    use windows::Foundation::TypedEventHandler;
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode,
    };
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
    };
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    use super::*;

    const POLL_WITH_SESSION: Duration = Duration::from_secs(1);
    const POLL_IDLE: Duration = Duration::from_secs(5);
    /// Events often come in bursts (a track change raises all three).
    const SETTLE: Duration = Duration::from_millis(60);

    struct Subscribed {
        session: Session,
        tokens: [i64; 3],
    }

    struct Watch {
        manager: Manager,
        manager_tokens: [i64; 2],
        session: Option<Subscribed>,
    }

    impl Watch {
        fn new(tx: &Sender<Msg>) -> Result<Self> {
            let manager = Manager::RequestAsync()?.join()?;
            let t1 = {
                let tx = tx.clone();
                manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = tx.send(Msg::Resubscribe);
                    Ok(())
                }))?
            };
            let t2 = {
                let tx = tx.clone();
                manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = tx.send(Msg::Resubscribe);
                    Ok(())
                }))?
            };
            let mut watch = Watch { manager, manager_tokens: [t1, t2], session: None };
            watch.resubscribe(tx, true);
            Ok(watch)
        }

        /// The session to show right now (see `pick_session`).
        fn chosen(&self) -> Option<Session> {
            if let Ok(current) = self.manager.GetCurrentSession() {
                return Some(current);
            }
            let sessions = self.manager.GetSessions().ok()?;
            let list: Vec<Session> = sessions.into_iter().collect();
            let statuses: Vec<Status> = list
                .iter()
                .map(|s| {
                    s.GetPlaybackInfo()
                        .and_then(|p| p.PlaybackStatus())
                        .map(|c| status_from_code(c.0))
                        .unwrap_or_default()
                })
                .collect();
            pick_session(None, &statuses).map(|i| list[i].clone())
        }

        /// Follow the session to show. `force` (an event said the current
        /// session or the list changed) compares objects; the periodic check
        /// only notices a session appearing, disappearing or another app.
        fn resubscribe(&mut self, tx: &Sender<Msg>, force: bool) {
            let next = self.chosen();
            let app_of = |s: &Session| s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
            match (&self.session, &next) {
                (None, None) => return,
                (Some(old), Some(new)) if old.session == *new => return,
                (Some(old), Some(new)) if !force && app_of(&old.session) == app_of(new) => return,
                _ => {}
            }
            self.unsubscribe_session();
            let Some(session) = next else { return };
            let tokens = (|| -> Result<[i64; 3]> {
                Ok([
                    session.MediaPropertiesChanged(&on_change(tx))?,
                    session.PlaybackInfoChanged(&on_change(tx))?,
                    session.TimelinePropertiesChanged(&on_change(tx))?,
                ])
            })();
            // Without events the 1 s re-read still follows the session.
            self.session = Some(Subscribed { session, tokens: tokens.unwrap_or([0; 3]) });
        }

        fn unsubscribe_session(&mut self) {
            if let Some(old) = self.session.take() {
                let [a, b, c] = old.tokens;
                if a != 0 {
                    let _ = old.session.RemoveMediaPropertiesChanged(a);
                    let _ = old.session.RemovePlaybackInfoChanged(b);
                    let _ = old.session.RemoveTimelinePropertiesChanged(c);
                }
            }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.unsubscribe_session();
            let _ = self.manager.RemoveCurrentSessionChanged(self.manager_tokens[0]);
            let _ = self.manager.RemoveSessionsChanged(self.manager_tokens[1]);
        }
    }

    /// A session event handler that only wakes the worker up.
    fn on_change<A: windows::core::RuntimeType + 'static>(tx: &Sender<Msg>) -> TypedEventHandler<Session, A> {
        let tx = tx.clone();
        TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Msg::Refresh);
            Ok(())
        })
    }

    /// Album art for one track, made once per track.
    #[derive(Default)]
    struct ArtCache {
        key: String,
        art: Option<String>,
        /// A thumbnail was there and was handled (or failed); do not retry.
        done: bool,
    }

    fn read(session: &Session, art: &mut ArtCache) -> Result<NowPlaying> {
        let props = session.TryGetMediaPropertiesAsync()?.join()?;
        let title = props.Title().map(|s| s.to_string()).unwrap_or_default();
        let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
        let album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
        let status = session
            .GetPlaybackInfo()
            .and_then(|p| p.PlaybackStatus())
            .map(|c| status_from_code(c.0))
            .unwrap_or_default();

        let now = now_ms();
        let (duration_ms, position_ms, position_at) = match session.GetTimelineProperties() {
            Ok(tl) => timeline(
                tl.StartTime().map(|t| t.Duration).unwrap_or(0),
                tl.EndTime().map(|t| t.Duration).unwrap_or(0),
                tl.Position().map(|t| t.Duration).unwrap_or(0),
                tl.LastUpdatedTime().ok().and_then(|d| unix_ms_from_datetime(d.UniversalTime)),
                now,
            ),
            Err(_) => (None, 0, now),
        };

        let key = format!("{artist}\u{1f}{title}\u{1f}{album}");
        if art.key != key {
            *art = ArtCache { key, ..Default::default() };
        }
        if !art.done {
            if let Ok(thumb) = props.Thumbnail() {
                art.art = encode_thumbnail(&thumb).ok();
                art.done = true;
            }
        }

        Ok(NowPlaying {
            active: !title.trim().is_empty() && status != Status::Stopped,
            title,
            artist,
            album,
            art: art.art.clone(),
            status,
            duration_ms,
            position_ms,
            position_at,
        })
    }

    /// The thumbnail stream → at most ART_MAX px → JPEG → data URL.
    fn encode_thumbnail(thumb: &windows::Storage::Streams::IRandomAccessStreamReference) -> Result<String> {
        let stream = thumb.OpenReadAsync()?.join()?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let (w, h) = fit_within(decoder.OrientedPixelWidth()?, decoder.OrientedPixelHeight()?, ART_MAX);
        let transform = BitmapTransform::new()?;
        transform.SetScaledWidth(w)?;
        transform.SetScaledHeight(h)?;
        transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        let bitmap = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Ignore,
                &transform,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()?;
        let out = InMemoryRandomAccessStream::new()?;
        let encoder = BitmapEncoder::CreateAsync(BitmapEncoder::JpegEncoderId()?, &out)?.join()?;
        encoder.SetSoftwareBitmap(&bitmap)?;
        encoder.FlushAsync()?.join()?;
        let size = out.Size()? as u32;
        let reader = DataReader::CreateDataReader(&out.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut bytes = vec![0u8; size as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }

    /// The live test's way in: one full read of the current session.
    #[cfg(test)]
    pub fn read_current_for_test() -> Option<NowPlaying> {
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let manager = Manager::RequestAsync().ok()?.join().ok()?;
        let session = manager.GetCurrentSession().ok()?;
        read(&session, &mut ArtCache::default()).ok()
    }

    pub fn run(app: AppHandle, rx: Receiver<Msg>, tx: Sender<Msg>, mut enabled: bool) {
        // This thread owns every WinRT object; the multithreaded apartment
        // lets event handlers run on the system's own threads.
        // SAFETY: called once, at the start of this thread.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };

        let mut watch: Option<Watch> = None;
        let mut art = ArtCache::default();
        let mut last = NowPlaying::default();
        super::publish(&app, last.clone());

        loop {
            if enabled && watch.is_none() {
                // Fails on Windows older than 10 1809; then retried each poll.
                watch = Watch::new(&tx).ok();
            } else if !enabled && watch.is_some() {
                watch = None;
                art = ArtCache::default();
            }

            let next = match watch.as_ref().and_then(|w| w.session.as_ref()) {
                Some(sub) if enabled => read(&sub.session, &mut art).unwrap_or_default(),
                _ => NowPlaying::default(),
            };
            if worth_emitting(&last, &next) {
                last = next.clone();
                super::publish(&app, next);
            }

            let wait = if watch.as_ref().is_some_and(|w| w.session.is_some()) {
                POLL_WITH_SESSION
            } else {
                POLL_IDLE
            };
            // None: nothing to do; Some(force): see `Watch::resubscribe`.
            let mut resubscribe: Option<bool> = None;
            match rx.recv_timeout(wait) {
                Ok(msg) => {
                    let mut handle = |m: Msg| match m {
                        Msg::Refresh => {}
                        Msg::Resubscribe => resubscribe = Some(true),
                        Msg::Enabled(on) => enabled = on,
                    };
                    handle(msg);
                    std::thread::sleep(SETTLE);
                    while let Ok(m) = rx.try_recv() {
                        handle(m);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    // A session can appear without an event reaching us.
                    resubscribe.get_or_insert(false);
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if let (Some(force), Some(w)) = (resubscribe, watch.as_mut()) {
                w.resubscribe(&tx, force);
            }
        }
    }
}

#[cfg(all(windows, test))]
mod live_tests {
    /// Live check of the full read on this machine (needs something in a
    /// player): `cargo test full_read_of_the_current_session -- --ignored --nocapture`.
    /// Prints only shapes and sizes, not the track.
    #[test]
    #[ignore]
    fn full_read_of_the_current_session() {
        let state = super::platform::read_current_for_test().expect("a current session");
        println!(
            "status {:?}, duration {:?} ms, position {} ms, position_at set {}, art {} bytes",
            state.status,
            state.duration_ms,
            state.position_ms,
            state.position_at > 0,
            state.art.as_ref().map_or(0, |a| a.len())
        );
        if let Some(art) = &state.art {
            assert!(art.starts_with("data:image/jpeg;base64,/9j/"), "JPEG data URL");
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::sync::mpsc::{Receiver, Sender};
    use tauri::AppHandle;

    use super::Msg;

    /// Media sessions are a Windows API; elsewhere nothing is ever playing.
    pub fn run(app: AppHandle, rx: Receiver<Msg>, _tx: Sender<Msg>, _enabled: bool) {
        super::publish(&app, super::NowPlaying::default());
        while rx.recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_playback_status_codes() {
        assert_eq!(status_from_code(4), Status::Playing);
        assert_eq!(status_from_code(5), Status::Paused);
        assert_eq!(status_from_code(2), Status::Paused); // changing track
        for code in [0, 1, 3, 99] {
            assert_eq!(status_from_code(code), Status::Stopped);
        }
    }

    #[test]
    fn converts_windows_datetime_to_unix_ms() {
        // 2026-01-01T00:00:00Z
        let unix_ms = 1_767_225_600_000_i64;
        let ticks = unix_ms * 10_000 + EPOCH_DIFF_TICKS;
        assert_eq!(unix_ms_from_datetime(ticks), Some(unix_ms));
        assert_eq!(unix_ms_from_datetime(0), None);
        assert_eq!(unix_ms_from_datetime(EPOCH_DIFF_TICKS), None);
    }

    #[test]
    fn reads_a_timeline() {
        let s = 10_000_000; // 1 s in ticks
        // 3:30 track at 1:00, updated 2 s ago.
        let (d, p, at) = timeline(0, 210 * s, 60 * s, Some(98_000), 100_000);
        assert_eq!((d, p, at), (Some(210_000), 60_000, 98_000));
        // No timeline at all.
        assert_eq!(timeline(0, 0, 0, None, 5_000), (None, 0, 5_000));
        // A start offset, and a position past the end is clamped.
        assert_eq!(timeline(5 * s, 15 * s, 30 * s, Some(1), 10).1, 10_000);
        // A stamp from the future is not trusted.
        assert_eq!(timeline(0, 10 * s, 0, Some(60_000), 10_000).2, 10_000);
        // A position before the start is 0.
        assert_eq!(timeline(5 * s, 15 * s, 0, None, 1).1, 0);
    }

    #[test]
    fn prefers_the_current_session() {
        use Status::*;
        assert_eq!(pick_session(Some(2), &[Playing, Paused, Paused]), Some(2));
        assert_eq!(pick_session(None, &[Paused, Playing, Playing]), Some(1));
        assert_eq!(pick_session(None, &[Paused, Stopped]), None);
        assert_eq!(pick_session(None, &[]), None);
    }

    #[test]
    fn fits_art_inside_the_box() {
        assert_eq!(fit_within(640, 640, 112), (112, 112));
        assert_eq!(fit_within(1280, 720, 112), (112, 63));
        assert_eq!(fit_within(300, 600, 112), (56, 112));
        assert_eq!(fit_within(64, 64, 112), (64, 64)); // never enlarged
        assert_eq!(fit_within(0, 0, 112), (112, 112));
    }

    fn playing(pos: u64, at: i64) -> NowPlaying {
        NowPlaying {
            active: true,
            title: "Song".into(),
            artist: "Band".into(),
            status: Status::Playing,
            duration_ms: Some(200_000),
            position_ms: pos,
            position_at: at,
            ..Default::default()
        }
    }

    #[test]
    fn emits_changes_and_seeks_but_not_restamps() {
        let a = playing(10_000, 1_000_000);
        // One second later, one second further: nothing new.
        assert!(!worth_emitting(&a, &playing(11_000, 1_001_000)));
        // A seek forward.
        assert!(worth_emitting(&a, &playing(60_000, 1_001_000)));
        // Paused.
        let mut paused = playing(11_000, 1_001_000);
        paused.status = Status::Paused;
        assert!(worth_emitting(&a, &paused));
        // Another track.
        let mut other = playing(0, 1_001_000);
        other.title = "Next".into();
        assert!(worth_emitting(&a, &other));
        // Nothing to nothing.
        assert!(!worth_emitting(&NowPlaying::default(), &NowPlaying::default()));
        // Art arriving later for the same track.
        let mut with_art = a.clone();
        with_art.art = Some("data:image/jpeg;base64,AA".into());
        assert!(worth_emitting(&a, &with_art));
    }

    /// Live check on this machine, not part of the gate:
    /// `cargo test smtc_is_reachable -- --ignored --nocapture`. Shows that an
    /// unpackaged process can open the session manager and read whatever is
    /// playing (or that nothing is).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn smtc_is_reachable() {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as Manager;
        let manager = Manager::RequestAsync().unwrap().join().unwrap();
        match manager.GetCurrentSession() {
            Ok(s) => {
                let p = s.TryGetMediaPropertiesAsync().unwrap().join().unwrap();
                println!("current session: {} · {}", p.Title().unwrap_or_default(), p.Artist().unwrap_or_default());
            }
            Err(_) => println!("manager ok, no current session"),
        }
    }

    #[test]
    fn serializes_for_the_frontend() {
        let json = serde_json::to_value(playing(1, 2)).unwrap();
        assert_eq!(json["status"], "playing");
        assert_eq!(json["durationMs"], 200_000);
        assert_eq!(json["positionAt"], 2);
        assert!(json["art"].is_null());
    }
}
