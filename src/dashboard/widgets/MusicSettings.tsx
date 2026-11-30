import { locale, t } from "../../lib/i18n";
import { lineIndexAt } from "../../lib/lrc";
import { useLyrics, useNowPlaying, usePosition } from "../../lib/nowPlaying";
import { lyricPosition, parseOffset, stepOffset, type NowPlaying } from "../../lib/nowPlayingLogic";
import { ChunkyButton, Toggle } from "../../components/ui/controls";
import { SettingRow } from "./SettingControls";

export const MUSIC_SETTING_KEYS = ["nowplaying_enabled", "lyrics_enabled", "nowplaying_in_pet", "lyrics_offset_ms"];

const TOGGLES = [
  { key: "nowplaying_enabled", label: "set.np", hint: "set.npHint", fallback: true },
  { key: "lyrics_enabled", label: "set.lyrics", hint: "set.lyricsHint", fallback: true },
  { key: "nowplaying_in_pet", label: "set.npPet", hint: "set.npPetHint", fallback: false },
] as const;

/** "Not shifted", "0.5 s earlier", "1.25 s later". */
function offsetText(ms: number): string {
  if (ms === 0) return t("set.offsetNone");
  const s = (Math.abs(ms) / 1000).toLocaleString(locale(), { maximumFractionDigits: 2 });
  return t(ms > 0 ? "set.offsetEarlierBy" : "set.offsetLaterBy", { s });
}

/** Settings → Now playing and lyrics. Values and saving come from the page. */
export default function MusicSettings({
  values,
  save,
}: {
  values: Record<string, string>;
  save: (key: string, value: string) => void;
}) {
  const on = (key: string, fallback: boolean) => (values[key] === undefined ? fallback : values[key] === "true");
  const enabled = on("nowplaying_enabled", true);
  const lyrics = on("lyrics_enabled", true);
  const offset = parseOffset(values.lyrics_offset_ms);

  return (
    <div className="settings">
      {TOGGLES.map((s) => {
        const needsMain = s.key !== "nowplaying_enabled" && !enabled;
        return (
          <SettingRow key={s.key} label={t(s.label)} hint={t(s.hint)}>
            <Toggle
              label={t(s.label)}
              on={on(s.key, s.fallback) && !needsMain}
              disabled={needsMain}
              onChange={(v) => save(s.key, String(v))}
            />
          </SettingRow>
        );
      })}
      <SettingRow label={t("set.offset")} hint={t("set.offsetHint")}>
        <div className="offset-stepper">
          <ChunkyButton
            size="sm"
            variant="secondary"
            disabled={!enabled || !lyrics}
            onClick={() => save("lyrics_offset_ms", String(stepOffset(offset, 1)))}
          >
            {t("set.offsetEarlier")}
          </ChunkyButton>
          <span className="offset-stepper__value" aria-live="polite">
            {offsetText(offset)}
          </span>
          <ChunkyButton
            size="sm"
            variant="secondary"
            disabled={!enabled || !lyrics}
            onClick={() => save("lyrics_offset_ms", String(stepOffset(offset, -1)))}
          >
            {t("set.offsetLater")}
          </ChunkyButton>
          <ChunkyButton
            size="sm"
            variant="quiet"
            disabled={offset === 0}
            onClick={() => save("lyrics_offset_ms", "0")}
          >
            {t("set.offsetReset")}
          </ChunkyButton>
        </div>
      </SettingRow>
      {enabled && lyrics && <OffsetPreview offsetMs={offset} />}
    </div>
  );
}

/** The current lyric line with the offset applied, live, to tune it by ear. */
function OffsetPreview({ offsetMs }: { offsetMs: number }) {
  const np = useNowPlaying();
  return np.active ? <PreviewLine np={np} offsetMs={offsetMs} /> : <PreviewIdle />;
}

function PreviewIdle() {
  return <p className="offset-preview offset-preview--idle">{t("set.offsetPreviewIdle")}</p>;
}

function PreviewLine({ np, offsetMs }: { np: NowPlaying; offsetMs: number }) {
  const pos = usePosition(np);
  const view = useLyrics(np, true);
  if (view.kind !== "synced") return <PreviewIdle />;
  const i = lineIndexAt(view.lines, lyricPosition(pos, offsetMs));
  const line = i >= 0 ? view.lines[i].text || "♪" : "♪";
  return <p className="offset-preview">{t("set.offsetPreview", { line })}</p>;
}
