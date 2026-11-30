import { describe, expect, it } from "vitest";
import { lineIndexAt, parseLrc, plainLines, threeLines } from "./lrc";

// A shortened LRCLIB `syncedLyrics` answer, as fixtures.
const SYNCED = `[ar:Some Band]
[ti:Some Song]
[length: 03:20]
[00:12.50]First line
[00:15.00]Second line

[00:20.10][01:20.10]Chorus
[00:25.00]
[00:27.75]After the pause`;

describe("parseLrc", () => {
  it("reads times, skips tags and blank lines, sorts repeats in", () => {
    expect(parseLrc(SYNCED)).toEqual([
      { timeMs: 12_500, text: "First line" },
      { timeMs: 15_000, text: "Second line" },
      { timeMs: 20_100, text: "Chorus" },
      { timeMs: 25_000, text: "" },
      { timeMs: 27_750, text: "After the pause" },
      { timeMs: 80_100, text: "Chorus" },
    ]);
  });

  it("accepts every common time form", () => {
    expect(parseLrc("[1:02]a\n[01:02.5]b\n[01:02.05]c\n[01:02.005]d\n[01:02:30]e").map((l) => l.timeMs)).toEqual([
      62_000, 62_005, 62_050, 62_300, 62_500,
    ]);
  });

  it("applies an [offset:] tag (positive = earlier), never below zero", () => {
    expect(parseLrc("[offset:+500]\n[00:10.00]a\n[00:00.20]b")).toEqual([
      { timeMs: 0, text: "b" },
      { timeMs: 9_500, text: "a" },
    ]);
    expect(parseLrc("[offset:-250]\n[00:10.00]a")[0].timeMs).toBe(10_250);
  });

  it("ignores lines without a leading time and handles CRLF", () => {
    expect(parseLrc("words only\r\n[00:01.00]ok\r\nmore [00:02.00] words")).toEqual([{ timeMs: 1_000, text: "ok" }]);
    expect(parseLrc("")).toEqual([]);
  });
});

describe("plainLines", () => {
  it("keeps one blank between verses and trims the ends", () => {
    expect(plainLines("\n\nOne\nTwo\n\n\n\nThree\n\n")).toEqual(["One", "Two", "", "Three"]);
  });
});

describe("lineIndexAt and threeLines", () => {
  const lines = parseLrc(SYNCED);

  it("finds the line showing at a position", () => {
    expect(lineIndexAt(lines, 0)).toBe(-1);
    expect(lineIndexAt(lines, 12_500)).toBe(0);
    expect(lineIndexAt(lines, 19_999)).toBe(1);
    expect(lineIndexAt(lines, 26_000)).toBe(3); // the pause
    expect(lineIndexAt(lines, 999_999)).toBe(5);
    expect(lineIndexAt([], 5_000)).toBe(-1);
  });

  it("gives previous, current and next", () => {
    expect(threeLines(lines, -1)).toEqual({ prev: null, current: null, next: "First line" });
    expect(threeLines(lines, 1)).toEqual({ prev: "First line", current: "Second line", next: "Chorus" });
    expect(threeLines(lines, 5)).toEqual({ prev: "After the pause", current: "Chorus", next: null });
  });
});
