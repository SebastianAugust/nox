/**
 * Now playing: the state Rust emits (`nowplaying:state`, see
 * src-tauri/src/nowplaying.rs) and the pure rules around it. Tested.
 */

export type PlayStatus = "playing" | "paused" | "stopped";

export type NowPlaying = {
  active: boolean;
  title: string;
  artist: string;
  album: string;
  /** A small JPEG data URL, or null. */
  art: string | null;
  status: PlayStatus;
  /** Null when the source has no timeline. */
  durationMs: number | null;
  /** The position at `positionAt` (Unix ms). */
  positionMs: number;
  positionAt: number;
};

export const NOTHING_PLAYING: NowPlaying = {
  active: false,
  title: "",
  artist: "",
  album: "",
  art: null,
  status: "stopped",
  durationMs: null,
  positionMs: 0,
  positionAt: 0,
};

/**
 * Where playback is at `nowMs`: the last reported position, moved on by the
 * time since while playing, never past the end. Every new state from Rust
 * resets the base, so drift never builds up.
 */
export function positionNow(np: NowPlaying, nowMs: number): number {
  let pos = np.positionMs;
  if (np.status === "playing") pos += Math.max(0, nowMs - np.positionAt);
  if (np.durationMs !== null) pos = Math.min(pos, np.durationMs);
  return Math.max(0, pos);
}

/** "3:07", or "1:02:05" past an hour. */
export function formatTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

/** Same track = same key (art and position do not count). */
export function trackKey(np: NowPlaying): string {
  const dur = np.durationMs === null ? "" : Math.round(np.durationMs / 1000);
  return `${np.artist.trim().toLowerCase()}\u001f${np.title.trim().toLowerCase()}\u001f${dur}`;
}

/**
 * Whether a lyrics lookup makes sense: a track with a title, an artist and a
 * length LRCLIB accepts (1 s to 1 h). A stream or a source without a
 * timeline gets no lookup at all.
 */
export function lyricsWanted(np: NowPlaying): boolean {
  if (!np.active || !np.title.trim() || !np.artist.trim() || np.durationMs === null) return false;
  const secs = Math.round(np.durationMs / 1000);
  return secs >= 1 && secs <= 3600;
}

// ── Lyrics offset ──

export const OFFSET_STEP_MS = 250;
export const OFFSET_LIMIT_MS = 10_000;

/** The saved offset, clamped and rounded to a step; junk is 0. */
export function parseOffset(value: string | undefined | null): number {
  const n = Number(value);
  if (!Number.isFinite(n)) return 0;
  const clamped = Math.max(-OFFSET_LIMIT_MS, Math.min(OFFSET_LIMIT_MS, n));
  return Math.round(clamped / OFFSET_STEP_MS) * OFFSET_STEP_MS;
}

/** One step earlier (+) or later (-). */
export function stepOffset(current: number, direction: 1 | -1): number {
  return parseOffset(String(current + direction * OFFSET_STEP_MS));
}

/**
 * The position used to pick a lyric line: a positive offset shows each line
 * earlier, so it is added.
 */
export function lyricPosition(positionMs: number, offsetMs: number): number {
  return positionMs + offsetMs;
}

// ── The pet window strip ──

/** The strip under the pet shows only when all of this holds. */
export function stripVisible(s: {
  inPet: boolean;
  enabled: boolean;
  np: NowPlaying;
  focusing: boolean;
  panelOpen: boolean;
}): boolean {
  return s.inPet && s.enabled && s.np.active && s.np.status === "playing" && !s.focusing && !s.panelOpen;
}
