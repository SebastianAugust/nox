import { describe, expect, it } from "vitest";
import {
  aiErrorMessage,
  captureContext,
  chooseModel,
  diagCode,
  isModelProblem,
  isQuotaError,
  visibleModels,
  type ModelInfo,
  parseAiSettings,
  parseDailyLimit,
  pickProvider,
  type AiSettings,
} from "./aiCore";

const ALL_ON = { chat: true, capture: true, briefing: true, steps: true };

describe("parseAiSettings and pickProvider", () => {
  it("defaults to Gemini with every feature allowed", () => {
    expect(parseAiSettings({})).toEqual({ provider: "gemini", cloud: ALL_ON });
    expect(parseAiSettings({ ai_provider: "weird" }).provider).toBe("gemini");
  });

  it("asks Gemini only for features allowed to go to the cloud", () => {
    const s = parseAiSettings({ ai_provider: "gemini", ai_cloud_chat: "false" });
    expect(pickProvider(s, "chat")).toBeNull();
    expect(pickProvider(s, "capture")).toBe("gemini");
  });

  it("uses Ollama for everything (local, no cloud switch) and nothing when off", () => {
    const local: AiSettings = { provider: "ollama", cloud: { ...ALL_ON, chat: false } };
    expect(pickProvider(local, "chat")).toBe("ollama");
    const off: AiSettings = { provider: "off", cloud: ALL_ON };
    for (const f of ["chat", "capture", "briefing", "steps"] as const) expect(pickProvider(off, f)).toBeNull();
  });
});

describe("aiErrorMessage", () => {
  it("words each provider error", () => {
    expect(aiErrorMessage({ kind: "cooldown", seconds: 90 })).toEqual({ key: "ai.err.cooldown", params: { min: 2 } });
    expect(aiErrorMessage({ kind: "noCredit" }).key).toBe("ai.err.noCredit");
    expect(aiErrorMessage({ kind: "dailyLimit" }).key).toBe("ai.err.dailyLimit");
    expect(aiErrorMessage({ kind: "unauthorized" }).key).toBe("ai.err.key");
    expect(aiErrorMessage({ kind: "providerDown" }).key).toBe("ai.err.down");
    expect(aiErrorMessage({ kind: "timeout" }).key).toBe("ai.err.down");
    expect(aiErrorMessage({ kind: "noToken" }).key).toBe("ai.err.noKey");
    expect(aiErrorMessage({ kind: "http", status: 400 })).toEqual({ key: "ai.err.refused", params: { status: 400 } });
    expect(aiErrorMessage(new Error("x") as never).key).toBe("ai.err.bad");
    expect(aiErrorMessage(undefined).key).toBe("ai.err.bad");
  });

  it("knows which errors mean: do not try again soon", () => {
    expect(isQuotaError({ kind: "cooldown", seconds: 5 })).toBe(true);
    expect(isQuotaError({ kind: "noCredit" })).toBe(true);
    expect(isQuotaError({ kind: "dailyLimit" })).toBe(true);
    expect(isQuotaError({ kind: "providerDown" })).toBe(false);
  });
});

describe("captureContext", () => {
  it("gives today's date, weekday and zone, never more", () => {
    // 20:00 UTC on Nov 30 is already Dec 1 in Jakarta.
    const line = captureContext(new Date("2026-11-30T20:00:00Z"), "Asia/Jakarta");
    expect(line).toContain("Tuesday, 2026-12-01 (time zone Asia/Jakarta)");
    expect(line).toContain("never write a date yourself");
  });

  it("ignores an unknown zone", () => {
    expect(captureContext(new Date("2026-11-30T05:00:00Z"), "Not/AZone")).not.toContain("Not/AZone");
  });
});

describe("parseDailyLimit", () => {
  it("accepts 1 to 5000", () => {
    expect(parseDailyLimit("200")).toBe(200);
    expect(parseDailyLimit(" 1 ")).toBe(1);
    expect(parseDailyLimit("0")).toBeNull();
    expect(parseDailyLimit("5001")).toBeNull();
    expect(parseDailyLimit("ten")).toBeNull();
  });
});

describe("model choice for the dropdown", () => {
  const m = (id: string, stable = true): ModelInfo => ({ id, displayName: id, stable });
  // Roughly what Bas's key lists: code names and previews first.
  const LIST = [
    m("gemini-4-hydrogen", false),
    m("gemini-3-flash-preview", false),
    m("gemini-2.5-flash-lite"),
    m("gemini-3.5-flash-lite"),
    m("gemini-3.6-flash"),
    m("gemini-3.8-flash"),
    m("gemini-3.5-flash-lite-customtools", false),
  ];

  it("hides non-stable models unless Show all is on", () => {
    expect(visibleModels(LIST, false).map((x) => x.id)).not.toContain("gemini-4-hydrogen");
    expect(visibleModels(LIST, true)).toHaveLength(LIST.length);
  });

  it("never takes the first entry; prefers 3.5 Flash-Lite, then 2.5 Flash-Lite, then the newest flash", () => {
    const visible = visibleModels(LIST, false);
    expect(chooseModel(undefined, visible)).toEqual({ model: "gemini-3.5-flash-lite", replaced: null });
    const no35 = visible.filter((x) => x.id !== "gemini-3.5-flash-lite");
    expect(chooseModel(undefined, no35).model).toBe("gemini-2.5-flash-lite");
    const flashOnly = [m("gemini-3.6-flash"), m("gemini-3.8-flash"), m("gemini-3.1-flash-lite")];
    expect(chooseModel(undefined, flashOnly).model).toBe("gemini-3.8-flash");
    expect(chooseModel(undefined, [m("gemini-3.1-flash-lite"), m("gemini-2.0-flash-lite")]).model).toBe("gemini-3.1-flash-lite");
    expect(chooseModel(undefined, [])).toEqual({ model: null, replaced: null });
  });

  it("keeps a saved choice that is still listed, else switches and names it", () => {
    const visible = visibleModels(LIST, false);
    expect(chooseModel("gemini-3.8-flash", visible)).toEqual({ model: "gemini-3.8-flash", replaced: null });
    // Saved earlier but filtered out now (the reported bug): switch and say so.
    expect(chooseModel("gemini-4-hydrogen", visible)).toEqual({ model: "gemini-3.5-flash-lite", replaced: "gemini-4-hydrogen" });
    // Gone from the key's list.
    expect(chooseModel("gemini-2.0-flash", visible).replaced).toBe("gemini-2.0-flash");
    // With Show all, a preview the user picked is kept.
    expect(chooseModel("gemini-3-flash-preview", visibleModels(LIST, true)).replaced).toBeNull();
  });
});

describe("diagnosis for Settings", () => {
  it("tells model problems apart from 5xx and timeouts, with a code", () => {
    expect(aiErrorMessage({ kind: "modelUnsupported", status: 404 }).key).toBe("ai.err.model");
    expect(aiErrorMessage({ kind: "providerDown", status: 503 }).key).toBe("ai.err.down");
    expect(diagCode({ kind: "modelUnsupported", status: 400 })).toBe("HTTP 400");
    expect(diagCode({ kind: "providerDown", status: 503 })).toBe("HTTP 503");
    expect(diagCode({ kind: "timeout" })).toBe("timeout");
    expect(diagCode({ kind: "badResponse" })).toBe("empty");
    expect(diagCode({ kind: "unauthorized" })).toBe("unauthorized");
  });

  it("suggests another model only when that can help", () => {
    for (const kind of ["modelUnsupported", "providerDown", "timeout", "badResponse"]) expect(isModelProblem({ kind })).toBe(true);
    for (const kind of ["unauthorized", "noToken", "noCredit", "cooldown", "dailyLimit", "offline"]) expect(isModelProblem({ kind })).toBe(false);
  });
});
