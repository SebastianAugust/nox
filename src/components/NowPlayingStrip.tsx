import { useEffect, useState } from "react";
import { t } from "../lib/i18n";
import { lineIndexAt } from "../lib/lrc";
import { useLyrics, useMusicSettings, useNowPlaying, usePosition, type MusicSettings } from "../lib/nowPlaying";
import { lyricPosition, stripVisible, type NowPlaying } from "../lib/nowPlayingLogic";
import { getPomodoroSnapshot, subscribePomodoro } from "../lib/pomodoroEngine";

/**
 * Pet window: one small strip above Nox with the song and the current lyric
 * line. Off by default (`nowplaying_in_pet`), hidden during a focus session
 * and while the chat or a check-in is open, so it never covers the dialog
 * box. It has no `data-hit`: clicks pass through it to whatever is behind.
 */
export default function NowPlayingStrip({
  panelOpen,
  onVisibleChange,
}: {
  panelOpen: boolean;
  onVisibleChange: (visible: boolean) => void;
}) {
  const settings = useMusicSettings();
  const np = useNowPlaying();
  const [focusing, setFocusing] = useState(() => getPomodoroSnapshot().phase === "focus");
  useEffect(() => subscribePomodoro((s) => setFocusing(s.phase === "focus")), []);

  const visible =
    !!settings && stripVisible({ inPet: settings.inPet, enabled: settings.enabled, np, focusing, panelOpen });
  useEffect(() => onVisibleChange(visible), [visible, onVisibleChange]);

  return visible && settings ? <StripBody np={np} settings={settings} /> : null;
}

function StripBody({ np, settings }: { np: NowPlaying; settings: MusicSettings }) {
  const pos = usePosition(np);
  const lyrics = useLyrics(np, settings.lyrics);
  const line =
    lyrics.kind === "synced" ? lyrics.lines[lineIndexAt(lyrics.lines, lyricPosition(pos, settings.offsetMs))]?.text : null;
  const track = [np.title, np.artist].filter(Boolean).join(" · ");
  return (
    <div className="np-strip" aria-label={t("np.title")}>
      <i className="ti ti-music np-strip__icon" aria-hidden="true" />
      <div className="np-strip__text">
        <span className="np-strip__track">{track}</span>
        <span className="np-strip__line">{line || " "}</span>
      </div>
    </div>
  );
}
