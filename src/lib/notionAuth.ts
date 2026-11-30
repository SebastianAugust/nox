import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { apiErrorText, asApiError } from "./api";
import { t, type I18nKey } from "./i18n";

/**
 * "Connect Notion" (OAuth) from the frontend's side. Rust holds every secret
 * (client id/secret, access and refresh token) and does all HTTP; only
 * yes/no facts, the workspace name and the account come back here.
 *
 * Every Notion request picks its token in Rust: the OAuth login when there
 * is one, else the manual integration token (Advanced). Sync, outbox and
 * writes do not know which one was used.
 */

export type NotionAuthStatus = {
  /** The one-time setup (public integration client id + secret) is saved. */
  hasClient: boolean;
  /** An OAuth token is saved. */
  connected: boolean;
  /** Notion ended the last login: "log in again". */
  needsLogin: boolean;
  workspace: string | null;
  account: string | null;
  /** The manual internal-integration token is saved. */
  manualToken: boolean;
  /** What to register as the integration's redirect URI. */
  redirectUri: string;
};

export type SharedDatabase = { id: string; title: string };

export const NO_AUTH: NotionAuthStatus = {
  hasClient: false,
  connected: false,
  needsLogin: false,
  workspace: null,
  account: null,
  manualToken: false,
  redirectUri: "http://localhost:47821/callback",
};

export function notionAuthStatus(): Promise<NotionAuthStatus> {
  return invoke<NotionAuthStatus>("notion_auth_status");
}

/** Is there any token Notion requests can use? */
export function hasNotionToken(s: Pick<NotionAuthStatus, "connected" | "manualToken">): boolean {
  return s.connected || s.manualToken;
}

export async function saveNotionClient(clientId: string, clientSecret: string): Promise<void> {
  await invoke("notion_set_client", { clientId, clientSecret });
  await emit("notion:auth");
}

export async function clearNotionClient(): Promise<void> {
  await invoke("notion_clear_client");
  await emit("notion:auth");
}

export function connectNotion(): Promise<{ workspace: string | null }> {
  return invoke("notion_connect");
}

/** Stop a login that is still waiting on the browser. */
export function cancelNotionLogin(): Promise<void> {
  return invoke("notion_cancel_login");
}

export function disconnectNotion(): Promise<{ revoked: boolean }> {
  return invoke("notion_disconnect");
}

export function listNotionDatabases(): Promise<SharedDatabase[]> {
  return invoke("notion_list_databases");
}

/** Why "Connect Notion" did not finish, in words. */
export function connectErrorText(err: unknown): string {
  const e = asApiError(err);
  const key: Partial<Record<string, I18nKey>> = {
    invalid: "n.err.setup",
    unauthorized: "n.err.refused",
    timeout: "n.err.timeout",
    offline: "n.err.port",
    noToken: "n.err.noSetup",
  };
  const k = key[e.kind];
  return k ? t(k) : apiErrorText(e, "notion");
}

export type Access = "ok" | "missing" | "unset";

/**
 * Can the token see the databases Nox needs? `missing`: an id is set but the
 * database is not among those shared with the integration.
 */
export function databaseAccess(
  ids: { assignments?: string | null; courses?: string | null },
  visible: SharedDatabase[],
): { assignments: Access; courses: Access } {
  const seen = new Set(visible.map((d) => d.id.replace(/-/g, "").toLowerCase()));
  const one = (id?: string | null): Access => {
    const clean = id?.replace(/-/g, "").trim().toLowerCase();
    if (!clean) return "unset";
    return seen.has(clean) ? "ok" : "missing";
  };
  return { assignments: one(ids.assignments), courses: one(ids.courses) };
}

/** The status tag for the Notion card. */
export function notionTag(
  auth: NotionAuthStatus,
  opts: { configured: boolean; problems: boolean; synced: boolean },
): { tone: "warn" | "done" | "neutral"; label: I18nKey } {
  if (auth.needsLogin) return { tone: "warn", label: "g.needsLogin" };
  if (opts.configured && opts.problems) return { tone: "warn", label: "int.attention" };
  if (opts.configured && opts.synced) return { tone: "done", label: "int.connected" };
  return { tone: "neutral", label: "int.notConnected" };
}
