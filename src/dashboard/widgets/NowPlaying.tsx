import { t } from "../../lib/i18n";
import { lineIndexAt, threeLines } from "../../lib/lrc";
import { useLyrics, useMusicSettings, useNowPlaying, usePosition, type LyricsView, type MusicSettings } from "../../lib/nowPlaying";
import { formatTime, lyricPosition, type NowPlaying } from "../../lib/nowPlayingLogic";
import { Card, Tag } from "../../components/ui/controls";

/**
 * Home: what Windows says is playing, with lyrics. Read-only on purpose:
 * there are no playback controls. Hidden when the feature is off; a single
 * quiet line when nothing is playing.
 */
export default function NowPlayingCard() {
  const settings = useMusicSettings();
  const np = useNowPlaying();
  if (!settings?.enabled) return null;
  if (!np.active) {
    return (
      <p className="np-hint">
        <i className="ti ti-music" aria-hidden="true" />
        {t("np.nothing")}
      </p>
    );
  }
  return (
    <Card
      className="np-card"
      title={t("np.title")}
      meta={np.status === "paused" ? <Tag tone="neutral">{t("np.paused")}</Tag> : undefined}
    >
      <NowPlayingBody np={np} settings={settings} />
    </Card>
  );
}

// Its own component, so the 250 ms clock re-renders only this part.
function NowPlayingBody({ np, settings }: { np: NowPlaying; settings: MusicSettings }) {
  const pos = usePosition(np);
  const lyrics = useLyrics(np, settings.lyrics);
  return (
    <>
      <div className="np">
        {np.art ? (
          <img className="np__art" src={np.art} alt="" />
        ) : (
          <span className="np__art np__art--empty" aria-hidden="true">
            <i className="ti ti-music" />
          </span>
        )}
        <div className="np__info">
          <p className="np__title">{np.title}</p>
          {(np.artist || np.album) && (
            <p className="np__artist">{[np.artist, np.album].filter(Boolean).join(" · ")}</p>
          )}
          {np.durationMs !== null && <Progress pos={pos} duration={np.durationMs} />}
        </div>
      </div>
      {settings.lyrics && <LyricsBlock view={lyrics} positionMs={lyricPosition(pos, settings.offsetMs)} />}
    </>
  );
}

function Progress({ pos, duration }: { pos: number; duration: number }) {
  const pct = duration > 0 ? Math.min(100, (pos / duration) * 100) : 0;
  return (
    <div className="np-progress">
      <span className="np-progress__time">{formatTime(pos)}</span>
      <div
        className="np-progress__track"
        role="progressbar"
        aria-label={t("np.progress")}
        aria-valuemin={0}
        aria-valuemax={Math.round(duration / 1000)}
        aria-valuenow={Math.round(pos / 1000)}
        aria-valuetext={`${formatTime(pos)} / ${formatTime(duration)}`}
      >
        {/* Data-driven width: the one inline style here. */}
        <div className="np-progress__fill" style={{ width: `${pct}%` }} />
      </div>
      <span className="np-progress__time">{formatTime(duration)}</span>
    </div>
  );
}

/** Synced: previous, current (highlighted), next. Plain: a scrolling box. */
export function LyricsBlock({ view, positionMs }: { view: LyricsView; positionMs: number }) {
  switch (view.kind) {
    case "idle":
      return null;
    case "loading":
      return <p className="np-lyrics__quiet">{t("np.lyricsLoading")}</p>;
    case "none":
      return <p className="np-lyrics__quiet">{t("np.noLyrics")}</p>;
    case "plain":
      return (
        <div className="np-lyrics np-lyrics--plain" tabIndex={0} aria-label={t("np.lyrics")}>
          {view.lines.map((line, i) => (
            <p key={i} className="np-lyrics__line">
              {line || " "}
            </p>
          ))}
        </div>
      );
    case "synced": {
      const { prev, current, next } = threeLines(view.lines, lineIndexAt(view.lines, positionMs));
      // A time with no words is a pause in the singing.
      const show = (s: string | null) => (s === null ? " " : s || "♪");
      return (
        <div className="np-lyrics" aria-label={t("np.lyrics")}>
          <p className="np-lyrics__line np-lyrics__line--side">{show(prev)}</p>
          <p className="np-lyrics__line np-lyrics__line--now">{current === null ? "♪" : show(current)}</p>
          <p className="np-lyrics__line np-lyrics__line--side">{show(next)}</p>
        </div>
      );
    }
  }
}
