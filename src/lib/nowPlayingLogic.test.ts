import { describe, expect, it } from "vitest";
import {
  formatTime,
  lyricPosition,
  lyricsWanted,
  NOTHING_PLAYING,
  parseOffset,
  positionNow,
  stepOffset,
  stripVisible,
  trackKey,
  type NowPlaying,
} from "./nowPlayingLogic";

// What Rust emits for Spotify mid-song (fixture).
const SONG: NowPlaying = {
  active: true,
  title: "Some Song",
  artist: "Some Band",
  album: "Some Album",
  art: null,
  status: "playing",
  durationMs: 200_000,
  positionMs: 60_000,
  positionAt: 1_000_000,
};

describe("positionNow", () => {
  it("moves on while playing and is corrected by each update", () => {
    expect(positionNow(SONG, 1_000_000)).toBe(60_000);
    expect(positionNow(SONG, 1_002_500)).toBe(62_500);
    // A seek arrives as a new state: the clock restarts from it.
    expect(positionNow({ ...SONG, positionMs: 10_000, positionAt: 1_002_600 }, 1_003_000)).toBe(10_400);
  });

  it("stands still when paused or stopped", () => {
    expect(positionNow({ ...SONG, status: "paused" }, 1_090_000)).toBe(60_000);
    expect(positionNow({ ...SONG, status: "stopped" }, 1_090_000)).toBe(60_000);
  });

  it("never runs past the end or below zero", () => {
    expect(positionNow(SONG, 9_000_000)).toBe(200_000);
    expect(positionNow(SONG, 0)).toBe(60_000); // a stamp from the future
    // No timeline (a stream): no end to clamp to.
    expect(positionNow({ ...SONG, durationMs: null }, 1_010_000)).toBe(70_000);
  });
});

describe("formatTime", () => {
  it("writes m:ss and h:mm:ss", () => {
    expect(formatTime(0)).toBe("0:00");
    expect(formatTime(187_900)).toBe("3:07");
    expect(formatTime(3_725_000)).toBe("1:02:05");
    expect(formatTime(-5)).toBe("0:00");
  });
});

describe("trackKey and lyricsWanted", () => {
  it("ignores art, position, status and case", () => {
    expect(trackKey({ ...SONG, art: "data:x", positionMs: 1, status: "paused", title: "SOME SONG " })).toBe(trackKey(SONG));
    expect(trackKey({ ...SONG, durationMs: 210_000 })).not.toBe(trackKey(SONG));
  });

  it("only asks for lyrics with a title, artist and a usable length", () => {
    expect(lyricsWanted(SONG)).toBe(true);
    expect(lyricsWanted(NOTHING_PLAYING)).toBe(false);
    expect(lyricsWanted({ ...SONG, artist: " " })).toBe(false);
    expect(lyricsWanted({ ...SONG, durationMs: null })).toBe(false); // no timeline
    expect(lyricsWanted({ ...SONG, durationMs: 4 * 3600_000 })).toBe(false); // a long video
    expect(lyricsWanted({ ...SONG, active: false })).toBe(false);
  });
});

describe("lyrics offset", () => {
  it("parses, clamps and rounds to steps", () => {
    expect(parseOffset("0")).toBe(0);
    expect(parseOffset("750")).toBe(750);
    expect(parseOffset("-1300")).toBe(-1250);
    expect(parseOffset("99999")).toBe(10_000);
    expect(parseOffset("abc")).toBe(0);
    expect(parseOffset(undefined)).toBe(0);
  });

  it("steps by 250 ms and stops at the limit", () => {
    expect(stepOffset(0, 1)).toBe(250);
    expect(stepOffset(0, -1)).toBe(-250);
    expect(stepOffset(10_000, 1)).toBe(10_000);
  });

  it("shows lines earlier with a positive offset", () => {
    expect(lyricPosition(10_000, 500)).toBe(10_500);
    expect(lyricPosition(10_000, -500)).toBe(9_500);
  });
});

describe("stripVisible", () => {
  const base = { inPet: true, enabled: true, np: SONG, focusing: false, panelOpen: false };
  it("shows only when switched on and a song is playing", () => {
    expect(stripVisible(base)).toBe(true);
    expect(stripVisible({ ...base, inPet: false })).toBe(false);
    expect(stripVisible({ ...base, enabled: false })).toBe(false);
    expect(stripVisible({ ...base, np: NOTHING_PLAYING })).toBe(false);
    expect(stripVisible({ ...base, np: { ...SONG, status: "paused" } })).toBe(false);
  });

  it("hides during focus and while the chat or a check-in is open", () => {
    expect(stripVisible({ ...base, focusing: true })).toBe(false);
    expect(stripVisible({ ...base, panelOpen: true })).toBe(false);
  });
});
