/**
 * LRC lyrics (LRCLIB's `syncedLyrics`) and plain lyrics. Pure, tested.
 *
 *   [ti:Song]                  tags are skipped
 *   [offset:+250]              shifts every line 250 ms earlier (LRC rule)
 *   [00:12.30][01:05.00]Words  one line can carry several times
 *   [00:20.00]                 a time with no words: a pause (blank line)
 *
 * Times may be [mm:ss], [mm:ss.x], [mm:ss.xx], [mm:ss.xxx] or [mm:ss:xx].
 */

export type LyricLine = { timeMs: number; text: string };

const TIME = /\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]/g;
const LEADING_TIMES = /^(?:\s*\[\d{1,3}:\d{1,2}(?:[.:]\d{1,3})?\])+/;
const OFFSET = /^\s*\[offset:\s*([+-]?\d+)\s*\]\s*$/i;

function fractionMs(frac: string | undefined): number {
  if (!frac) return 0;
  // ".5" = 500 ms, ".05" = 50 ms, ".005" = 5 ms.
  return Math.round(Number(`0.${frac}`) * 1000);
}

/** Lines sorted by time. Lines without a leading time are left out. */
export function parseLrc(text: string): LyricLine[] {
  const lines: LyricLine[] = [];
  let offset = 0;
  for (const raw of text.split(/\r?\n/)) {
    const tag = OFFSET.exec(raw);
    if (tag) {
      offset = Number(tag[1]);
      continue;
    }
    const lead = LEADING_TIMES.exec(raw);
    if (!lead) continue;
    const words = raw.slice(lead[0].length).trim();
    for (const m of lead[0].matchAll(TIME)) {
      const [, min, sec, frac] = m;
      const ms = (Number(min) * 60 + Number(sec)) * 1000 + fractionMs(frac);
      lines.push({ timeMs: ms, text: words });
    }
  }
  // Stable sort keeps the file order for equal times.
  return lines
    .map((l) => ({ ...l, timeMs: Math.max(0, l.timeMs - offset) }))
    .sort((a, b) => a.timeMs - b.timeMs);
}

/** Plain lyrics as lines; runs of blank lines become one. */
export function plainLines(text: string): string[] {
  const out: string[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line && (out.length === 0 || out[out.length - 1] === "")) continue;
    out.push(line);
  }
  while (out.length && out[out.length - 1] === "") out.pop();
  return out;
}

/** The index of the line showing at `posMs`; -1 before the first line. */
export function lineIndexAt(lines: LyricLine[], posMs: number): number {
  let lo = 0;
  let hi = lines.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].timeMs <= posMs) {
      found = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return found;
}

export type ThreeLines = { prev: string | null; current: string | null; next: string | null };

/** Previous, current and next line around `index` (-1 = before the first). */
export function threeLines(lines: LyricLine[], index: number): ThreeLines {
  const at = (i: number) => (i >= 0 && i < lines.length ? lines[i].text : null);
  return { prev: at(index - 1), current: at(index), next: at(index + 1) };
}
