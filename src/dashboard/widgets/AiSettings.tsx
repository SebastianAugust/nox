import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../../lib/i18n";
import { aiErrorText } from "../../lib/ai";
import {
  AI_FEATURES,
  aiErrorMessage,
  chooseModel,
  diagCode,
  isModelProblem,
  parseAiSettings,
  parseDailyLimit,
  visibleModels,
  type AiErrorLike,
  type ModelInfo,
} from "../../lib/aiCore";
import { ChunkyButton, Tag, Toggle } from "../../components/ui/controls";
import { SettingRow } from "./SettingControls";

export const AI_SETTING_KEYS_UI = [
  "ai_provider",
  "ai_gemini_model",
  "ai_daily_limit",
  "ai_show_all_models",
  ...AI_FEATURES.map((f) => `ai_cloud_${f}`),
];

/** Kept in step with DEFAULT_MODEL in src-tauri/src/ai.rs. */
const DEFAULT_MODEL = "gemini-3.5-flash-lite";

type AiStatus = {
  hasKey: boolean;
  model: string;
  callsToday: number;
  dailyLimit: number;
  pausedSecs: number | null;
  paused: AiErrorLike;
};


/** Settings → AI. Values and saving come from the Settings page. */
export default function AiSettings({
  values,
  save,
}: {
  values: Record<string, string>;
  save: (key: string, value: string) => void;
}) {
  const provider = parseAiSettings(values).provider;
  return (
    <div className="settings">
      <SettingRow label={t("ai.provider")} htmlFor="ai-provider" hint={t(`ai.provider.${provider}Hint`)}>
        <select
          id="ai-provider"
          className="field field--select"
          value={provider}
          onChange={(e) => save("ai_provider", e.target.value)}
        >
          <option value="gemini">{t("ai.provider.gemini")}</option>
          <option value="ollama">{t("ai.provider.ollama")}</option>
          <option value="off">{t("ai.provider.off")}</option>
        </select>
      </SettingRow>
      {provider === "gemini" && <GeminiSettings values={values} save={save} />}
    </div>
  );
}

function GeminiSettings({ values, save }: { values: Record<string, string>; save: (key: string, value: string) => void }) {
  const [status, setStatus] = useState<AiStatus | null>(null);
  const [models, setModels] = useState<ModelInfo[] | null>(null);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [test, setTest] = useState<{ ok: boolean; lines: string[] } | null>(null);
  const [replacedNote, setReplacedNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [limitDraft, setLimitDraft] = useState(values.ai_daily_limit ?? "200");
  const model = values.ai_gemini_model || DEFAULT_MODEL;
  const showAll = values.ai_show_all_models === "true";
  const visible = useMemo(() => (models ? visibleModels(models, showAll) : null), [models, showAll]);
  const saveRef = useRef(save);
  saveRef.current = save;

  const refresh = useCallback(() => {
    invoke<AiStatus>("ai_status").then(setStatus).catch(console.error);
  }, []);

  const loadModels = useCallback(() => {
    setModelsError(null);
    invoke<ModelInfo[]>("ai_models")
      .then(setModels)
      .catch((err) => setModelsError(aiErrorText(err)));
  }, []);

  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, 30_000);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => setLimitDraft(values.ai_daily_limit ?? "200"), [values.ai_daily_limit]);

  const hasKey = !!status?.hasKey;
  useEffect(() => {
    if (hasKey && !models) loadModels();
  }, [hasKey, models, loadModels]);

  // Once the list is known: keep a saved model that is still listed and
  // passes the filter; otherwise switch to the preferred default and say so.
  // Never "the first entry of the list".
  useEffect(() => {
    if (!visible) return;
    const { model: next, replaced } = chooseModel(values.ai_gemini_model, visible);
    if (next && next !== values.ai_gemini_model) {
      saveRef.current("ai_gemini_model", next);
      setTest(null);
      if (replaced) setReplacedNote(t("ai.modelReplaced", { old: replaced, new: next }));
    }
  }, [visible, values.ai_gemini_model]);

  const runTest = async () => {
    setBusy(true);
    setTest(null);
    try {
      const r = await invoke<{ model: string; ms: number }>("ai_test", { model });
      setTest({ ok: true, lines: [t("ai.testOk", { model: r.model, s: (r.ms / 1000).toFixed(1) })] });
    } catch (err) {
      // What went wrong, which model and which code (never the key or the
      // request), and a next step when another model could help.
      const e = err as AiErrorLike;
      const code = diagCode(e);
      const shown = code === "timeout" ? t("ai.code.timeout") : code === "empty" ? t("ai.code.empty") : code;
      setTest({
        ok: false,
        lines: [aiErrorText(err), t("ai.diag", { model, code: shown }), ...(isModelProblem(e) ? [t("ai.tryOther")] : [])],
      });
    } finally {
      setBusy(false);
      refresh();
    }
  };

  const commitLimit = () => {
    const n = parseDailyLimit(limitDraft);
    if (n === null) return setLimitDraft(values.ai_daily_limit ?? "200");
    if (String(n) !== values.ai_daily_limit) save("ai_daily_limit", String(n));
    setTimeout(refresh, 300);
  };

  // Before the list loads, the saved model is the only option; afterwards
  // only the visible models (the saved one is switched by the effect above).
  const options = visible && visible.length ? visible : [{ id: model, displayName: model, stable: true }];
  const paused = status?.pausedSecs ? aiErrorMessage(status.paused) : null;

  return (
    <>
      <div className="ai-note" role="note">
        <i className="ti ti-info-circle" aria-hidden="true" />
        <p>{t("ai.cloudNote")}</p>
      </div>

      <SettingRow label={t("ai.key")} hint={t("ai.keyHint")} htmlFor="ai-key">
        <KeyField hasKey={hasKey} onChange={() => {
          setModels(null);
          setTest(null);
          refresh();
        }} />
      </SettingRow>

      <SettingRow label={t("ai.model")} hint={t(hasKey ? "ai.modelHint" : "ai.modelsNeedKey")} htmlFor="ai-model">
        <div className="ai-row">
          <select
            id="ai-model"
            className="field field--select"
            value={model}
            disabled={!visible || !visible.length}
            onChange={(e) => {
              save("ai_gemini_model", e.target.value);
              setTest(null);
              setReplacedNote(null);
            }}
          >
            {options.map((m) => (
              <option key={m.id} value={m.id}>
                {m.displayName === m.id ? m.id : `${m.displayName} (${m.id})`}
              </option>
            ))}
          </select>
          <ChunkyButton size="sm" variant="secondary" disabled={!hasKey} onClick={loadModels}>
            {t("ai.modelsRefresh")}
          </ChunkyButton>
        </div>
      </SettingRow>
      {modelsError && (
        <p className="field-error" role="alert">
          {modelsError}
        </p>
      )}
      {visible && !visible.length && <p className="field-error">{t("ai.noStable")}</p>}
      {replacedNote && (
        <p className="ai-result" role="status">
          {replacedNote}
        </p>
      )}

      <SettingRow label={t("ai.showAll")} hint={t("ai.showAllHint")}>
        <Toggle
          label={t("ai.showAll")}
          on={showAll}
          disabled={!hasKey}
          onChange={(on) => save("ai_show_all_models", String(on))}
        />
      </SettingRow>

      <SettingRow label={t("ai.test")}>
        <ChunkyButton size="sm" disabled={!hasKey || busy} onClick={() => void runTest()}>
          {t(busy ? "ai.testing" : "ai.testButton")}
        </ChunkyButton>
      </SettingRow>
      {test && (
        <p className={test.ok ? "ai-result" : "field-error"} role="status">
          {test.lines.map((line, i) => (
            <span key={i} className="ai-result__line">
              {line}
            </span>
          ))}
        </p>
      )}

      <SettingRow
        label={t("ai.limit")}
        htmlFor="ai-limit"
        hint={
          status
            ? t("ai.usageLine", { n: status.callsToday, limit: status.dailyLimit }) +
              (paused ? ` · ${t(paused.key, paused.params)}` : "")
            : undefined
        }
      >
        <input
          id="ai-limit"
          className="field field--short"
          inputMode="numeric"
          value={limitDraft}
          onChange={(e) => setLimitDraft(e.target.value)}
          onBlur={commitLimit}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
          }}
        />
      </SettingRow>

      <p className="ai-subhead">{t("ai.cloud.title")}</p>
      {AI_FEATURES.map((f) => (
        <SettingRow key={f} label={t(`ai.cloud.${f}`)} hint={t(`ai.cloud.${f}Hint`)}>
          <Toggle
            label={t(`ai.cloud.${f}`)}
            on={values[`ai_cloud_${f}`] !== "false"}
            onChange={(on) => save(`ai_cloud_${f}`, String(on))}
          />
        </SettingRow>
      ))}

      <p className="ai-links">
        <button type="button" className="link-btn" onClick={() => void invoke("ai_open_page", { page: "usage" })}>
          {t("ai.linkUsage")}
        </button>
        <button type="button" className="link-btn" onClick={() => void invoke("ai_open_page", { page: "billing" })}>
          {t("ai.linkBilling")}
        </button>
        <button type="button" className="link-btn" onClick={() => void invoke("ai_open_page", { page: "keys" })}>
          {t("ai.linkKeys")}
        </button>
      </p>
    </>
  );
}

/**
 * Write-only: the key goes straight to Rust (Credential Manager) and the field
 * is cleared. Afterwards only "Saved" / "Not set" is known here.
 */
function KeyField({ hasKey, onChange }: { hasKey: boolean; onChange: () => void }) {
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setFailed(false);
    try {
      await fn();
      setDraft("");
      onChange();
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="secret">
      <form
        className="secret__row"
        onSubmit={(e) => {
          e.preventDefault();
          if (draft.trim()) void run(() => invoke("ai_set_key", { key: draft }));
        }}
      >
        <input
          id="ai-key"
          type="password"
          className="field"
          autoComplete="off"
          spellCheck={false}
          placeholder={t("int.token.placeholder")}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <ChunkyButton type="submit" size="sm" disabled={busy || !draft.trim()}>
          {t("int.token.save")}
        </ChunkyButton>
      </form>
      <div className="secret__row">
        <Tag tone={hasKey ? "done" : "neutral"}>{t(hasKey ? "int.token.saved" : "int.token.notSet")}</Tag>
        {hasKey && (
          <ChunkyButton size="sm" variant="secondary" disabled={busy} onClick={() => void run(() => invoke("ai_clear_key"))}>
            {t("int.token.remove")}
          </ChunkyButton>
        )}
      </div>
      {failed && (
        <p className="field-error" role="alert">
          {t("ai.keyBad")}
        </p>
      )}
    </div>
  );
}
