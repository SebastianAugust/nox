import { Channel, invoke } from "@tauri-apps/api/core";
import { getSettings } from "./db";
import { t } from "./i18n";
import {
  AI_SETTING_KEYS,
  aiErrorMessage,
  parseAiSettings,
  pickProvider,
  type AiErrorLike,
  type AiFeature,
  type AiSettings,
  type ProviderId,
} from "./aiCore";
import { chatSystemPrompt, HISTORY_LIMIT, ollamaChat, ollamaJson, trimToSentence, type ChatMessage } from "./ollama";

export { HISTORY_LIMIT, type ChatMessage };

/**
 * The AI provider layer. Every model call in Nox (capture, pet and Telegram
 * chat, the briefing opener, "Suggest steps") goes through here, so the
 * provider can be swapped in Settings → AI without touching the features.
 *
 *   Gemini (default, cloud) → Rust `ai_*` commands (src-tauri/src/ai.rs), key
 *                             in Credential Manager, daily limit and pacing
 *                             enforced in Rust
 *   Ollama (optional, local) → ollama.ts
 *   Claude                   → skeleton only, not selectable
 *
 * Callers always have a fallback (the plain parser, a static line), so a
 * provider that is off, offline, out of quota or failing never blocks them.
 */

type TextRequest = {
  feature: AiFeature;
  system: string;
  /** Oldest first; the last one is the user's new message. */
  messages: ChatMessage[];
  maxTokens: number;
  temperature?: number;
  timeoutMs: number;
};

type JsonRequest = {
  feature: AiFeature;
  system: string;
  user: string;
  schema: object;
  timeoutMs: number;
};

export type StreamHandlers = {
  onChunk: (textSoFar: string) => void;
  /** Normal end, user stop, or a timeout after some text (`cutOff`). */
  onDone: (reply: string, cutOff: boolean) => void;
  /** A bubble-ready message. */
  onError: (message: string) => void;
};

export interface AiProvider {
  readonly id: ProviderId;
  /** Text leaves the PC. */
  readonly cloud: boolean;
  /** One whole answer. Rejects with an `AiErrorLike` or Error. */
  text(req: TextRequest): Promise<string>;
  /** Parsed JSON for `schema` (the caller validates its shape). */
  json(req: JsonRequest): Promise<unknown>;
  /** A streamed answer, where the provider can stream. */
  stream?(req: TextRequest, controller: AbortController, h: StreamHandlers): Promise<void>;
}

/** The words for an AI error, ready for a bubble or Telegram. */
export function aiErrorText(err: unknown): string {
  const { key, params } = aiErrorMessage(err as AiErrorLike);
  return t(key, params);
}

function withTimeout<T>(p: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject({ kind: "timeout" }), ms);
    p.then(
      (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      (e) => {
        clearTimeout(timer);
        reject(e);
      },
    );
  });
}

// ── Gemini (through Rust) ────────────────────────────────────────────────────

const toTurns = (messages: ChatMessage[]) => messages.map((m) => ({ role: m.role, text: m.content }));

type AiEvent = { kind: "text"; text: string } | { kind: "error"; error: AiErrorLike } | { kind: "end" };

let nextStreamId = 1;
// Gemini answers in one go or streams quickly; a long silence means trouble.
const GEMINI_FIRST_MS = 30_000;
const GEMINI_SILENCE_MS = 15_000;

export const gemini: AiProvider = {
  id: "gemini",
  cloud: true,
  text: (req) =>
    withTimeout(
      invoke<string>("ai_generate", {
        request: {
          feature: req.feature,
          system: req.system,
          messages: toTurns(req.messages),
          maxTokens: req.maxTokens,
          temperature: req.temperature,
        },
      }),
      req.timeoutMs,
    ),
  json: async (req) => {
    const text = await withTimeout(
      invoke<string>("ai_generate", {
        request: {
          feature: req.feature,
          system: req.system,
          messages: [{ role: "user", text: req.user }],
          schema: req.schema,
          maxTokens: 1024,
          temperature: 0,
        },
      }),
      req.timeoutMs,
    );
    return JSON.parse(text);
  },
  stream: (req, controller, h) =>
    new Promise<void>((resolve) => {
      const requestId = nextStreamId++;
      let reply = "";
      let finished = false;
      let timedOut = false;
      const finish = (report: () => void) => {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        controller.signal.removeEventListener("abort", onAbort);
        report();
        resolve();
      };
      const expire = () => {
        timedOut = true;
        controller.abort();
      };
      let timer = setTimeout(expire, GEMINI_FIRST_MS);
      const onAbort = () => {
        invoke("ai_cancel", { requestId }).catch(() => {});
        finish(() => (timedOut && !reply ? h.onError(aiErrorText({ kind: "timeout" })) : h.onDone(reply, timedOut)));
      };
      controller.signal.addEventListener("abort", onAbort);

      const channel = new Channel<AiEvent>();
      channel.onmessage = (e) => {
        if (finished) return;
        if (e.kind === "text") {
          clearTimeout(timer);
          timer = setTimeout(expire, GEMINI_SILENCE_MS);
          reply += e.text;
          h.onChunk(reply);
        } else if (e.kind === "error") {
          finish(() => (reply ? h.onDone(reply, true) : h.onError(aiErrorText(e.error))));
        } else {
          finish(() => h.onDone(reply.trim(), false));
        }
      };
      if (controller.signal.aborted) return onAbort();
      invoke("ai_stream", {
        requestId,
        request: {
          feature: req.feature,
          system: req.system,
          messages: toTurns(req.messages),
          maxTokens: req.maxTokens,
          temperature: req.temperature,
        },
        onEvent: channel,
      }).catch((err) => finish(() => h.onError(aiErrorText(err))));
    }),
};

// ── Ollama (local) ───────────────────────────────────────────────────────────

export const ollama: AiProvider = {
  id: "ollama",
  cloud: false,
  stream: async (req, controller, h) => {
    const history = req.messages.slice(0, -1);
    const last = req.messages[req.messages.length - 1];
    await ollamaChat(req.system, last.content, history, controller, h.onChunk, h.onDone, h.onError);
  },
  text: (req) => {
    const controller = new AbortController();
    let expired = false;
    const timer = setTimeout(() => {
      expired = true;
      controller.abort();
    }, req.timeoutMs);
    return new Promise<string>((resolve, reject) => {
      void ollama.stream!(req, controller, {
        onChunk: () => {},
        onDone: (reply, cutOff) => {
          clearTimeout(timer);
          if (expired || !reply.trim()) reject({ kind: "timeout" });
          else resolve(cutOff ? trimToSentence(reply) : reply.trim());
        },
        onError: () => {
          clearTimeout(timer);
          reject({ kind: "offline" });
        },
      });
    });
  },
  json: (req) => ollamaJson(req.system, req.user, req.schema, req.timeoutMs),
};

// ── Claude (skeleton) ────────────────────────────────────────────────────────

/**
 * Not wired yet and not selectable in Settings. To enable it: a Rust command
 * pair like `ai_generate` / `ai_stream` for the Messages API, with its own key
 * in Credential Manager read only in Rust, then route here exactly as Gemini.
 */
export const claude: AiProvider = {
  id: "claude",
  cloud: true,
  text: () => Promise.reject({ kind: "aiOff" }),
  json: () => Promise.reject({ kind: "aiOff" }),
};

// ── What the features call ───────────────────────────────────────────────────

export async function readAiSettings(): Promise<AiSettings> {
  return parseAiSettings(await getSettings(AI_SETTING_KEYS).catch(() => ({})));
}

/** The provider for this feature right now, or null (no model for it). */
export async function providerFor(feature: AiFeature): Promise<AiProvider | null> {
  const id = pickProvider(await readAiSettings(), feature);
  return id === "gemini" ? gemini : id === "ollama" ? ollama : null;
}

/**
 * Structured JSON for capture and "Suggest steps". Rejects when there is no
 * provider or it fails; callers then use the plain parser.
 */
export async function askJson(
  feature: "capture" | "steps",
  system: string,
  user: string,
  schema: object,
  timeoutMs: number,
): Promise<unknown> {
  const p = await providerFor(feature);
  if (!p) throw { kind: "aiOff" };
  return p.json({ feature, system, user, schema, timeoutMs });
}

/**
 * One short reply with a deadline, or null (no provider, slow, failing).
 * For the briefing opener, which always has a static fallback.
 */
export async function quickReply(feature: "briefing", prompt: string, timeoutMs: number): Promise<string | null> {
  const p = await providerFor(feature);
  if (!p) return null;
  try {
    const system = await chatSystemPrompt(p.cloud);
    const reply = await p.text({
      feature,
      system,
      messages: [{ role: "user", content: prompt }],
      maxTokens: 512,
      temperature: 0.7,
      timeoutMs,
    });
    return reply.trim() || null;
  } catch {
    return null;
  }
}

/**
 * Chat with Nox (pet chat and Telegram). Sends the persona, the last few
 * turns (`HISTORY_LIMIT`) and the new message, nothing else. Exactly one of
 * `onDone` / `onError` fires.
 */
export async function chat(
  message: string,
  history: ChatMessage[],
  controller: AbortController,
  onChunk: (textSoFar: string) => void,
  onDone: (reply: string, cutOff: boolean) => void,
  onError: (err: string) => void,
): Promise<void> {
  const p = await providerFor("chat");
  if (!p) return onError(t("ai.chatOff"));
  const req: TextRequest = {
    feature: "chat",
    system: await chatSystemPrompt(p.cloud),
    messages: [...history.slice(-HISTORY_LIMIT), { role: "user", content: message }],
    maxTokens: 512,
    temperature: 0.7,
    timeoutMs: GEMINI_FIRST_MS,
  };
  if (p.stream) return p.stream(req, controller, { onChunk, onDone, onError });
  try {
    const reply = await p.text(req);
    onChunk(reply);
    onDone(reply, false);
  } catch (err) {
    onError(aiErrorText(err));
  }
}
