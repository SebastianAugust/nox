/**
 * The AI provider layer's pure rules (tested): which provider a feature
 * uses, the words for each error, and the date line capture sends.
 * Calls themselves live in `ai.ts`; Gemini's HTTP in `src-tauri/src/ai.rs`.
 */

import type { I18nKey } from "./i18n";

export type AiFeature = "chat" | "capture" | "briefing" | "steps";
export const AI_FEATURES: AiFeature[] = ["chat", "capture", "briefing", "steps"];

/** Claude has a skeleton in ai.ts but is not selectable yet. */
export type ProviderId = "gemini" | "ollama" | "claude";
export type ProviderChoice = "gemini" | "ollama" | "off";

export type AiSettings = {
  provider: ProviderChoice;
  /** "Send to cloud" per feature (applies to cloud providers only). */
  cloud: Record<AiFeature, boolean>;
};

export const AI_SETTING_KEYS = ["ai_provider", ...AI_FEATURES.map((f) => `ai_cloud_${f}`)];

export function parseAiSettings(raw: Record<string, string | undefined>): AiSettings {
  const p = raw.ai_provider;
  return {
    provider: p === "ollama" || p === "off" ? p : "gemini",
    cloud: Object.fromEntries(AI_FEATURES.map((f) => [f, raw[`ai_cloud_${f}`] !== "false"])) as Record<AiFeature, boolean>,
  };
}

/**
 * The provider for one feature, or null (no model: the caller falls back to
 * the plain parser or a static line). A cloud provider needs that feature's
 * "send to cloud" switch; Ollama stays on the PC and needs none.
 */
export function pickProvider(s: AiSettings, feature: AiFeature): "gemini" | "ollama" | null {
  if (s.provider === "ollama") return "ollama";
  if (s.provider === "gemini") return s.cloud[feature] ? "gemini" : null;
  return null;
}

/** Errors from the Rust AI commands (a subset of `ApiError`, see http.rs). */
export type AiErrorLike = { kind?: string; status?: number; seconds?: number } | null | undefined;

/**
 * Whether an error means "do not try the model again soon": the caller uses
 * the plain parser and Rust sends nothing until the pause ends.
 */
export function isQuotaError(err: AiErrorLike): boolean {
  return err?.kind === "cooldown" || err?.kind === "noCredit" || err?.kind === "dailyLimit";
}

/** The message for an AI error, as an i18n key and its values. */
export function aiErrorMessage(err: AiErrorLike): { key: I18nKey; params?: Record<string, string | number> } {
  switch (err?.kind) {
    case "aiOff":
      return { key: "ai.err.off" };
    case "noToken":
      return { key: "ai.err.noKey" };
    case "dailyLimit":
      return { key: "ai.err.dailyLimit" };
    case "cooldown": {
      const min = Math.max(1, Math.ceil((err.seconds ?? 60) / 60));
      return { key: "ai.err.cooldown", params: { min } };
    }
    case "noCredit":
      return { key: "ai.err.noCredit" };
    case "unauthorized":
      return { key: "ai.err.key" };
    case "notFound":
    case "modelUnsupported":
      return { key: "ai.err.model" };
    case "providerDown":
    case "timeout":
      return { key: "ai.err.down" };
    case "offline":
      return { key: "ai.err.offline" };
    case "http":
      return { key: "ai.err.refused", params: { status: err.status ?? "?" } };
    case "rateLimited":
      return { key: "ai.err.cooldown", params: { min: 1 } };
    default:
      return { key: "ai.err.bad" };
  }
}

/**
 * The one line of context capture sends with the message: today's date,
 * weekday and time zone. The model may use it to tell a plan from a past
 * event; it still only copies day and time words, and todoParse resolves them.
 */
export function captureContext(now: Date, timeZone?: string): string {
  let zone = timeZone;
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: zone });
  } catch {
    zone = undefined;
  }
  const date = new Intl.DateTimeFormat("en-CA", { timeZone: zone, year: "numeric", month: "2-digit", day: "2-digit" }).format(now);
  const weekday = new Intl.DateTimeFormat("en-US", { timeZone: zone, weekday: "long" }).format(now);
  const name = zone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  return `Today is ${weekday}, ${date} (time zone ${name}). Use this only to tell plans from past events; still copy the user's own words for day and time and never write a date yourself.`;
}

/**
 * Whether trying another model may help: the model was refused, failed,
 * timed out or gave nothing. Not for key, credit, quota or network problems.
 */
export function isModelProblem(err: AiErrorLike): boolean {
  return ["modelUnsupported", "notFound", "providerDown", "timeout", "badResponse", "http"].includes(err?.kind ?? "badResponse");
}

/**
 * A short code for Settings to diagnose a failure: "HTTP 404", or a word for
 * a failure without a status. Never the key or anything from the request.
 */
export function diagCode(err: AiErrorLike): "timeout" | "empty" | string {
  if (typeof err?.status === "number") return `HTTP ${err.status}`;
  if (err?.kind === "timeout") return "timeout";
  if (!err?.kind || err.kind === "badResponse") return "empty";
  return err.kind;
}

// ── Model choice ──

export type ModelInfo = { id: string; displayName: string; stable: boolean };

/** The first-choice defaults, in order; then the newest stable flash. */
export const PREFERRED_MODELS = ["gemini-3.5-flash-lite", "gemini-2.5-flash-lite"];

/** "gemini-3.6-flash" → [3, 6]; null for anything else. */
function versionOf(id: string): number[] | null {
  const m = /^gemini-(\d+)(?:\.(\d+))?-/.exec(id);
  return m ? [Number(m[1]), Number(m[2] ?? 0)] : null;
}

/** The models the dropdown shows: the allow-list, or every text model. */
export function visibleModels(models: ModelInfo[], showAll: boolean): ModelInfo[] {
  return showAll ? models : models.filter((m) => m.stable);
}

/**
 * Which model to use once the list is loaded. A saved choice that is still
 * listed (and visible) is kept; otherwise the preferred defaults, then the
 * newest stable `-flash` (then `-flash-lite`), never just the first entry.
 * `replaced` is the saved model that had to go, for telling the user.
 */
export function chooseModel(
  saved: string | undefined,
  visible: ModelInfo[],
): { model: string | null; replaced: string | null } {
  const has = (id: string) => visible.some((m) => m.id === id);
  if (saved && has(saved)) return { model: saved, replaced: null };
  const newest = (suffix: string) =>
    visible
      .filter((m) => m.stable && m.id.endsWith(suffix) && versionOf(m.id))
      .sort((a, b) => {
        const [x, y] = [versionOf(a.id)!, versionOf(b.id)!];
        return y[0] - x[0] || y[1] - x[1];
      })[0]?.id ?? null;
  const model = PREFERRED_MODELS.find(has) ?? newest("-flash") ?? newest("-flash-lite") ?? null;
  return { model, replaced: saved && saved !== model ? saved : null };
}

/** Daily limit field: a whole number from 1 to 5000, else null. */
export function parseDailyLimit(text: string): number | null {
  if (!/^\d{1,4}$/.test(text.trim())) return null;
  const n = Number(text.trim());
  return n >= 1 && n <= 5000 ? n : null;
}
