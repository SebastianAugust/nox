import { beforeEach, describe, expect, it, vi } from "vitest";

// A fake Rust side: `invoke` records calls and answers as each test says;
// settings come from a plain object. Nothing reaches a network.
const h = vi.hoisted(() => ({
  invoke: vi.fn(),
  settings: {} as Record<string, string>,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => h.invoke(cmd, args),
  Channel: class {
    onmessage: (e: unknown) => void = () => {};
  },
}));
vi.mock("./db", () => ({
  getSettings: async (keys: string[]) => Object.fromEntries(keys.filter((k) => k in h.settings).map((k) => [k, h.settings[k]])),
  getDb: async () => {
    throw new Error("no database in tests");
  },
}));

import { askJson, chat, quickReply } from "./ai";
import { extractIntent, fallbackProposal, type ModelCall } from "./captureCore";

const NOW = new Date(2026, 10, 30, 9, 0);
const captureAsk: ModelCall = (system, user, schema, ms) => askJson("capture", system, user, schema, ms);

beforeEach(() => {
  h.invoke.mockReset();
  h.settings = { user_name: "Bas", user_location: "Jatinangor", user_timezone: "Asia/Jakarta" };
});

describe("askJson through Gemini", () => {
  it("sends the message with the schema and parses the JSON", async () => {
    h.invoke.mockResolvedValue('{"intent":"todo","title":"bayar kos"}');
    const got = await askJson("capture", "SYS", "ingetin bayar kos", { type: "object" }, 5_000);
    expect(got).toEqual({ intent: "todo", title: "bayar kos" });
    const [cmd, args] = h.invoke.mock.calls[0];
    expect(cmd).toBe("ai_generate");
    expect(args.request).toMatchObject({
      feature: "capture",
      system: "SYS",
      messages: [{ role: "user", text: "ingetin bayar kos" }],
      schema: { type: "object" },
    });
  });

  it("sends nothing when the feature may not use the cloud, or AI is off", async () => {
    h.settings.ai_cloud_capture = "false";
    await expect(askJson("capture", "S", "u", {}, 1_000)).rejects.toEqual({ kind: "aiOff" });
    h.settings = { ai_provider: "off" };
    expect(await quickReply("briefing", "hi", 1_000)).toBeNull();
    expect(h.invoke).not.toHaveBeenCalled();
  });
});

describe("capture falls back to the plain parser", () => {
  const text = "ingetin besok jam 7 bayar kos";

  it("sends today's date and zone, and uses the model's words", async () => {
    h.invoke.mockResolvedValue(JSON.stringify({ intent: "reminder", title: "bayar kos", datePhrase: "besok", timePhrase: "jam 7" }));
    const p = await extractIntent(text, captureAsk, NOW, "Asia/Jakarta");
    expect(p).toMatchObject({ intent: "reminder", title: "bayar kos", due_date: "2026-12-01", due_time: "07:00", source: "model" });
    const request = h.invoke.mock.calls[0][1].request;
    expect(request.system).toContain("2026-11-30 (time zone Asia/Jakarta)");
    // Only the message itself is the user turn.
    expect(request.messages).toEqual([{ role: "user", text }]);
  });

  it("on invalid JSON, 402, 429, the daily limit, timeouts and AI off, once each", async () => {
    const want = fallbackProposal(text, NOW);
    const failures: (() => Promise<unknown>)[] = [
      () => Promise.resolve("this is not json"),
      () => Promise.reject({ kind: "noCredit" }),
      () => Promise.reject({ kind: "cooldown", seconds: 40 }),
      () => Promise.reject({ kind: "dailyLimit" }),
      () => Promise.reject({ kind: "timeout" }),
      () => Promise.reject({ kind: "unauthorized" }),
      () => Promise.reject({ kind: "providerDown" }),
    ];
    for (const fail of failures) {
      h.invoke.mockReset();
      h.invoke.mockImplementation(fail);
      expect(await extractIntent(text, captureAsk, NOW, "Asia/Jakarta")).toEqual(want);
      expect(h.invoke).toHaveBeenCalledTimes(1); // no retries
    }
    h.invoke.mockReset();
    h.settings.ai_provider = "off";
    expect(await extractIntent(text, captureAsk, NOW)).toEqual(want);
    expect(h.invoke).not.toHaveBeenCalled();
  });
});

describe("chat through Gemini", () => {
  function streamWith(events: unknown[]) {
    h.invoke.mockImplementation(async (cmd: string, args: { onEvent?: { onmessage: (e: unknown) => void } }) => {
      if (cmd === "ai_stream") for (const e of events) args.onEvent!.onmessage(e);
    });
  }

  it("streams the reply and sends a short history without the location", async () => {
    streamWith([{ kind: "text", text: "Hai, " }, { kind: "text", text: "ada apa?" }, { kind: "end" }]);
    const chunks: string[] = [];
    const done = vi.fn();
    const history = Array.from({ length: 10 }, (_, i) => ({ role: i % 2 ? "assistant" : "user", content: `m${i}` }) as const);
    await chat("halo", history, new AbortController(), (s) => chunks.push(s), done, vi.fn());
    expect(chunks).toEqual(["Hai, ", "Hai, ada apa?"]);
    expect(done).toHaveBeenCalledWith("Hai, ada apa?", false);
    const request = h.invoke.mock.calls[0][1].request;
    expect(request.feature).toBe("chat");
    expect(request.messages).toHaveLength(7); // 6 of history + the new message
    expect(request.messages.at(-1)).toEqual({ role: "user", text: "halo" });
    expect(request.system).toContain("Bas");
    expect(request.system).not.toContain("Jatinangor");
  });

  it("puts a provider error in plain words", async () => {
    streamWith([{ kind: "error", error: { kind: "cooldown", seconds: 120 } }]);
    const onError = vi.fn();
    await chat("halo", [], new AbortController(), vi.fn(), vi.fn(), onError);
    expect(onError).toHaveBeenCalledWith("Gemini's rate limit or quota was reached. Try again in about 2 min.");
  });

  it("says so when chat may not use the cloud", async () => {
    h.settings.ai_cloud_chat = "false";
    const onError = vi.fn();
    await chat("halo", [], new AbortController(), vi.fn(), vi.fn(), onError);
    expect(onError).toHaveBeenCalledWith("AI chat is off. Commands still work: /bantu.");
    expect(h.invoke).not.toHaveBeenCalled();
  });
});

describe("briefing opener", () => {
  it("returns the model's line, or null on any failure", async () => {
    h.invoke.mockResolvedValue("Pagi, Bas. Hari baru.");
    expect(await quickReply("briefing", "open", 5_000)).toBe("Pagi, Bas. Hari baru.");
    expect(h.invoke.mock.calls[0][1].request.feature).toBe("briefing");
    h.invoke.mockRejectedValue({ kind: "noCredit" });
    expect(await quickReply("briefing", "open", 5_000)).toBeNull();
  });
});
