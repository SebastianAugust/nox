import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getSettings } from "./db";
import { parseLrc, plainLines, type LyricLine } from "./lrc";
import {
  lyricsWanted,
  NOTHING_PLAYING,
  parseOffset,
  positionNow,
  trackKey,
  type NowPlaying,
} from "./nowPlayingLogic";

/**
 * Now playing in both windows: the state from Rust (`nowplaying:state`), a
 * clock that moves the position on between updates, the lyrics for the
 * current track and the music settings. Nothing here is stored.
 */

/** The last state Rust emitted (for `/lagu` and late-mounting views). */
export async function getNowPlaying(): Promise<NowPlaying> {
  return invoke<NowPlaying>("nowplaying_get").catch(() => NOTHING_PLAYING);
}

export function useNowPlaying(): NowPlaying {
  const [np, setNp] = useState<NowPlaying>(NOTHING_PLAYING);
  useEffect(() => {
    let cancelled = false;
    // Listen first, then ask, so no update falls in between.
    const unlisten = listen<NowPlaying>("nowplaying:state", ({ payload }) => setNp(payload));
    unlisten
      .then(() => getNowPlaying())
      .then((state) => {
        if (!cancelled) setNp(state);
      })
      .catch(console.error);
    return () => {
      cancelled = true;
      unlisten.then((off) => off()).catch(console.error);
    };
  }, []);
  return np;
}

const TICK_MS = 250;

/** The playback position now, re-rendered every 250 ms while playing. */
export function usePosition(np: NowPlaying): number {
  const [now, setNow] = useState(() => Date.now());
  const playing = np.active && np.status === "playing";
  useEffect(() => {
    setNow(Date.now());
    if (!playing) return;
    const timer = setInterval(() => setNow(Date.now()), TICK_MS);
    return () => clearInterval(timer);
  }, [playing, np.positionMs, np.positionAt]);
  return positionNow(np, now);
}

// ── Settings ──

export type MusicSettings = {
  enabled: boolean;
  lyrics: boolean;
  offsetMs: number;
  inPet: boolean;
};

const MUSIC_KEYS = ["nowplaying_enabled", "lyrics_enabled", "lyrics_offset_ms", "nowplaying_in_pet"];

async function readMusicSettings(): Promise<MusicSettings> {
  const s = await getSettings(MUSIC_KEYS);
  return {
    enabled: s.nowplaying_enabled !== "false",
    lyrics: s.lyrics_enabled !== "false",
    offsetMs: parseOffset(s.lyrics_offset_ms),
    inPet: s.nowplaying_in_pet === "true",
  };
}

/** The four music settings, following every change live. */
export function useMusicSettings(): MusicSettings | null {
  const [settings, setSettings] = useState<MusicSettings | null>(null);
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      readMusicSettings()
        .then((s) => !cancelled && setSettings(s))
        .catch(console.error);
    void load();
    const unlisten = listen<{ key?: string }>("settings:changed", ({ payload }) => {
      if (!payload?.key || MUSIC_KEYS.includes(payload.key)) void load();
    });
    return () => {
      cancelled = true;
      unlisten.then((off) => off()).catch(console.error);
    };
  }, []);
  return settings;
}

// ── Lyrics ──

type RawLyrics = { kind: "synced" | "plain" | "none" | "off"; text: string | null };

export type LyricsView =
  | { kind: "idle" } // nothing to look up (off, or no usable track)
  | { kind: "loading" }
  | { kind: "synced"; lines: LyricLine[] }
  | { kind: "plain"; lines: string[] }
  | { kind: "none" };

/** A failed lookup (offline, rate limited) is tried again after this long. */
const RETRY_AFTER_MS = 10 * 60 * 1000;

// Per window, for this run: a track asked about once is not asked again.
// Across runs, Rust's lyrics_cache table does the same.
const memo = new Map<string, Promise<LyricsView>>();

function lookup(np: NowPlaying): Promise<LyricsView> {
  const key = trackKey(np);
  const hit = memo.get(key);
  if (hit) return hit;
  const result = invoke<RawLyrics>("lyrics_get", {
    title: np.title,
    artist: np.artist,
    durationSec: (np.durationMs ?? 0) / 1000,
  }).then(
    (r): LyricsView => {
      if (r.kind === "off") {
        memo.delete(key); // switched off: ask again once it is back on
        return { kind: "idle" };
      }
      if (r.kind === "synced" && r.text) {
        const lines = parseLrc(r.text);
        if (lines.length) return { kind: "synced", lines };
      }
      if ((r.kind === "synced" || r.kind === "plain") && r.text) {
        const lines = plainLines(r.text.replace(/\[[^\]]*\]/g, ""));
        if (lines.length) return { kind: "plain", lines };
      }
      return { kind: "none" };
    },
    (): LyricsView => {
      // Quietly "none" for now; another try only after a while.
      setTimeout(() => memo.delete(key), RETRY_AFTER_MS);
      return { kind: "none" };
    },
  );
  memo.set(key, result);
  return result;
}

/** The lyrics for the current track, or idle when lyrics are off. */
export function useLyrics(np: NowPlaying, enabled: boolean): LyricsView {
  const [view, setView] = useState<LyricsView>({ kind: "idle" });
  const wanted = enabled && lyricsWanted(np);
  const key = wanted ? trackKey(np) : "";
  useEffect(() => {
    if (!wanted) {
      setView({ kind: "idle" });
      return;
    }
    let current = true;
    setView({ kind: "loading" });
    lookup(np)
      .then((v) => current && setView(v))
      .catch(() => current && setView({ kind: "none" }));
    return () => {
      current = false;
    };
    // Only a new track (or lyrics switched on/off) starts a lookup; `np`
    // changes every second with the position and is left out on purpose.
  }, [key, wanted]);
  return view;
}
