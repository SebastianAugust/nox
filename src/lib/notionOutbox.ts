import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { asApiError, type ApiError } from "./api";
import {
  mapAssignment,
  normalizeId,
  resolveMapping,
  schemaOf,
  toLocalDue,
  type MappedAssignment,
  type NotionRow,
} from "./notionMapping";
import { matchName } from "./todoLogic";
import { isTestDb, sqlDb } from "./todoRepo";

/**
 * Notion write-back, through an outbox. Only three operations exist: set the
 * Done checkbox of an assignment, create an assignment page, and change the
 * title and/or date of an assignment. Nothing is written while
 * `notion_write_enabled` is off.
 *
 * Every write is a row in `notion_outbox` first, so an offline or failed call
 * is retried on app start, after each sync and right after queueing, up to
 * MAX_ATTEMPTS times; then it stays `failed` with a Retry in Integrations.
 * A queued write is never dropped silently, and a failed write is not
 * reverted locally.
 *
 * Conflict rule for title and date (no timestamps): per-field
 * compare-and-set. A queued update holds only the fields Bas really changed,
 * each with the value he saw before editing (`base_name`, `base_due`). Rust
 * reads the page right before the PATCH and writes a field only while Notion
 * still holds that base value (or skips it when Notion already holds the new
 * one). A field Notion changed to something else is never written: it comes
 * back as a conflict with Notion's value, the other field is still written,
 * and the conflict stays visible (row + Integrations) until Bas picks "use
 * my value" or "use Notion's value". Before writing, the page is read once
 * and the local copy refreshed from it; if that cannot be done, nothing is
 * written (`unverified`).
 *
 * Done keeps the older rule: each queued Done remembers the local copy's
 * sync time (`synced_at`); a page edited in Notion since then is refreshed
 * first, then the Done is written on top.
 *
 * Creates are not idempotent in Notion, so once an attempt may have reached
 * Notion (timeout, dropped connection), the next attempt passes
 * `existingSince` and Rust looks for that page before creating another.
 */

export const MAX_ATTEMPTS = 5;
/** No known sync time: treat the page as changed (refresh first). */
const EPOCH = "1970-01-01T00:00:00Z";

export type SetDonePayload = { page_id: string; done: boolean; synced_at?: string | null };
export type CreatePayload = {
  database_id: string;
  name: string;
  /** Notion date start: "2026-11-06" or "2026-11-06T18:30:00+07:00". */
  date_iso: string | null;
  /** Local due (for the mirrored row): "YYYY-MM-DD" or "YYYY-MM-DD HH:MM". */
  due_local: string | null;
  course_page_id: string | null;
  course_name: string | null;
  /** The todo this was sent from, which gets the new page id. */
  todo_id: number | null;
  /** Filled in once sent. */
  page_id?: string;
};
/**
 * Title and/or date of an existing assignment. Only fields that changed are
 * set; null = not part of this write. Each set field has its base: the value
 * Bas saw before he changed it, which Notion must still hold to be written.
 */
export type UpdatePayload = {
  page_id: string;
  name: string | null;
  /** The title Bas saw (compare-and-set base for `name`). */
  base_name: string | null;
  date_iso: string | null;
  due_local: string | null;
  /** The due Bas saw, local form ("YYYY-MM-DD[ HH:MM]"), null = no date. */
  base_due: string | null;
  /** Notion's own date start, when the base came from Notion (after "use my value"). */
  base_date_iso?: string | null;
  /** Older rows only; no longer used. */
  synced_at?: string | null;
  force?: boolean;
};

export type OutboxOp = "set_done" | "create" | "update";

export type OutboxRow = {
  id: number;
  op: OutboxOp;
  payload: string;
  /** resolved: a conflict settled with "use Notion's value" (nothing sent). */
  status: "pending" | "sent" | "failed" | "resolved";
  attempts: number;
  last_error: string | null;
  created_at: string;
  sent_at: string | null;
  uncertain_since: string | null;
};

/** What Rust's Done command returns. */
export type WriteResult = { stale: boolean; written: boolean; row: NotionRow };

export type Field = "name" | "date";
/** One title/date update for Rust: per field, the base and the new value. */
export type UpdateRequest = {
  page_id: string;
  name: { base: string; value: string } | null;
  date: { base: string | null; value: string } | null;
  check_only: boolean;
};
/** What Rust's title/date update returns. `notion`: title text or date start. */
export type UpdateOutcome = { written: Field[]; conflicts: { field: Field; notion: string | null }[]; row: NotionRow };

/** One field in conflict: Nox's value and Notion's (local forms for display). */
export type ConflictValue = {
  field: Field;
  /** Nox's value: the title, or the due "YYYY-MM-DD[ HH:MM]". */
  mine: string | null;
  /** Notion's value in the same form (null = empty in Notion). */
  notion: string | null;
  /** Notion's raw value (date start), the base for "use my value". */
  notion_raw: string | null;
};

/**
 * An outbox error: an API error; a title/date also changed in Notion
 * (`values` is missing on rows from before per-field conflicts); or the
 * current Notion value could not be checked, so nothing was written.
 */
export type ConflictError = { kind: "conflict"; fields: Field[]; values?: ConflictValue[] };
export type OutboxError = ApiError | ConflictError | { kind: "unverified" };

export const isConflict = (e: OutboxError | null | undefined): e is ConflictError =>
  !!e && e.kind === "conflict" && Array.isArray((e as ConflictError).fields);

// ── Transport (the Rust commands; tests swap it) ──

export type Transport = {
  setDone(pageId: string, done: boolean, syncedAt: string | null): Promise<WriteResult | void>;
  create(p: CreatePayload, existingSince: string | null): Promise<{ pageId: string; existed: boolean }>;
  update(req: UpdateRequest): Promise<UpdateOutcome>;
};

const tauriTransport: Transport = {
  setDone: (pageId, done, syncedAt) => invoke("notion_set_done", { pageId, done, syncedAt }),
  create: (p, existingSince) =>
    invoke("notion_create_assignment", {
      databaseId: p.database_id,
      name: p.name,
      dateIso: p.date_iso,
      coursePageId: p.course_page_id,
      existingSince,
    }),
  update: (req) =>
    invoke("notion_update_assignment", { pageId: req.page_id, name: req.name, date: req.date, checkOnly: req.check_only }),
};
let transport = tauriTransport;
/** Tests only. */
export function useOutboxTransport(t: Transport | null) {
  transport = t ?? tauriTransport;
}

function announce() {
  if (isTestDb()) return;
  emit("notion:outbox").catch(() => {});
  emit("todos:changed").catch(() => {});
}

async function setting(key: string): Promise<string | null> {
  const db = await sqlDb();
  const rows = await db.select<{ value: string }[]>("SELECT value FROM settings WHERE key = ?", [key]);
  return rows[0]?.value ?? null;
}

export async function writesEnabled(): Promise<boolean> {
  return (await setting("notion_write_enabled")) === "true";
}

const pad = (n: number) => String(n).padStart(2, "0");

/** A local due date (+ time) as a Notion date start with the local offset. */
export function toNotionDate(date: string | null | undefined, time: string | null | undefined, ref = new Date()): string | null {
  if (!date || !/^\d{4}-\d{2}-\d{2}$/.test(date)) return null;
  if (!time || !/^\d{2}:\d{2}$/.test(time)) return date;
  const [y, m, d] = date.split("-").map(Number);
  const [h, mi] = time.split(":").map(Number);
  const at = new Date(y, m - 1, d, h, mi);
  const off = -(Number.isNaN(at.getTime()) ? ref : at).getTimezoneOffset();
  const sign = off >= 0 ? "+" : "-";
  return `${date}T${time}:00${sign}${pad(Math.floor(Math.abs(off) / 60))}:${pad(Math.abs(off) % 60)}`;
}

type LocalAssignment = { name: string; due_date: string | null; last_synced_at: string | null };

async function localAssignment(id: string): Promise<LocalAssignment | null> {
  const db = await sqlDb();
  const [row] = await db.select<LocalAssignment[]>(
    "SELECT name, due_date, last_synced_at FROM notion_assignments WHERE notion_id = ? AND status != 'removed'",
    [id],
  );
  return row ?? null;
}

async function pendingFor<T extends { page_id: string }>(op: OutboxOp, id: string): Promise<(OutboxRow & { p: T }) | null> {
  const db = await sqlDb();
  const rows = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE op = ? AND status = 'pending'", [op]);
  for (const r of rows) {
    const p = JSON.parse(r.payload) as T;
    if (p.page_id === id) return { ...r, p };
  }
  return null;
}

// ── Queueing ──

/** unchanged: every given field already had the value Bas saw (nothing to send). */
export type QueueResult = "queued" | "off" | "notConfigured" | "linked" | "empty" | "missing" | "unchanged";

/**
 * Mark an assignment done (or not) in Notion. The local row changes at once
 * (optimistic); a pending write for the same page is updated, not doubled.
 */
export async function queueSetDone(pageId: string, done: boolean): Promise<QueueResult> {
  if (!(await writesEnabled())) return "off";
  const id = normalizeId(pageId);
  const db = await sqlDb();
  const local = await localAssignment(id);
  await db.execute("UPDATE notion_assignments SET status = ? WHERE notion_id = ? AND status != 'removed'", [
    done ? "done" : "pending",
    id,
  ]);
  const same = await pendingFor<SetDonePayload>("set_done", id);
  // Merged: the first edit's sync time stays, so the conflict rule still sees it.
  const payload: SetDonePayload = { page_id: id, done, synced_at: same ? (same.p.synced_at ?? null) : (local?.last_synced_at ?? null) };
  if (same) await db.execute("UPDATE notion_outbox SET payload = ? WHERE id = ?", [JSON.stringify(payload), same.id]);
  else await db.execute("INSERT INTO notion_outbox (op, payload) VALUES ('set_done', ?)", [JSON.stringify(payload)]);
  announce();
  return "queued";
}

const parseError = (raw: string | null): OutboxError | null => (raw ? (JSON.parse(raw) as OutboxError) : null);

/** Fields of a conflict row, from its error (all set fields for older rows). */
function conflictFields(p: UpdatePayload, e: OutboxError | null): Field[] {
  if (!isConflict(e)) return [];
  return e.fields.filter((f) => (f === "name" ? p.name !== null : p.date_iso !== null));
}

/** Drop fields from an update payload. */
function withoutFields(p: UpdatePayload, fields: Field[]): UpdatePayload {
  const out = { ...p };
  if (fields.includes("name")) Object.assign(out, { name: null, base_name: null });
  if (fields.includes("date")) Object.assign(out, { date_iso: null, due_local: null, base_due: null, base_date_iso: null });
  return out;
}

const isEmptyUpdate = (p: UpdatePayload) => p.name === null && p.date_iso === null;

/**
 * Change an assignment's title and/or date in Notion (nothing else). Only
 * what Bas really changed is queued: a field equal to the value he saw
 * (`base_name` / `base_due`, default: the local copy now) is left out, so an
 * untouched title never rides along with a date change. The local row
 * changes at once for the queued fields. A pending update for the same page
 * is merged (newest value; each field keeps the base from its first edit),
 * and a new edit of a field that is in conflict settles that conflict.
 */
export async function queueUpdate(
  pageId: string,
  change: {
    name?: string | null;
    due_date?: string | null;
    due_time?: string | null;
    /** The title Bas saw before editing. */
    base_name?: string;
    /** The due Bas saw before editing ("YYYY-MM-DD[ HH:MM]", null = none). */
    base_due?: string | null;
  },
): Promise<QueueResult> {
  if (!(await writesEnabled())) return "off";
  const id = normalizeId(pageId);
  const local = await localAssignment(id);
  if (!local) return "missing";
  const typedName = change.name?.trim() || null;
  const dateIso = change.due_date ? toNotionDate(change.due_date, change.due_time) : null;
  if (typeof change.name === "string" && !typedName) return "empty";
  if (!typedName && !dateIso) return "empty";
  const typedDue = dateIso ? `${change.due_date}${change.due_time ? ` ${change.due_time}` : ""}` : null;

  const seenName = (change.base_name ?? local.name).trim();
  const seenDue = change.base_due !== undefined ? change.base_due : local.due_date;
  const db = await sqlDb();
  const same = await pendingFor<UpdatePayload>("update", id);

  // Per field: new value + base, or "back to the base" (drops a pending edit).
  let next: UpdatePayload = same
    ? { ...same.p }
    : { page_id: id, name: null, base_name: null, date_iso: null, due_local: null, base_due: null };
  const touched: Field[] = [];
  if (typedName) {
    const base = same && same.p.name !== null ? same.p.base_name : seenName;
    if (typedName === (base ?? "").trim()) next = withoutFields(next, ["name"]);
    else Object.assign(next, { name: typedName, base_name: base });
    if (typedName !== seenName || (same && same.p.name !== null)) touched.push("name");
  }
  if (dateIso) {
    const keep = same && same.p.date_iso !== null;
    const base = keep ? same.p.base_due : seenDue;
    if (typedDue === base) next = withoutFields(next, ["date"]);
    else
      Object.assign(next, {
        date_iso: dateIso,
        due_local: typedDue,
        base_due: base,
        base_date_iso: keep ? (same.p.base_date_iso ?? null) : null,
      });
    if (typedDue !== seenDue || keep) touched.push("date");
  }
  if (!touched.length) return "unchanged";

  // The local row shows what Bas typed for the fields he touched.
  await db.execute(
    "UPDATE notion_assignments SET name = COALESCE(?, name), due_date = COALESCE(?, due_date) WHERE notion_id = ?",
    [touched.includes("name") ? typedName : null, touched.includes("date") ? typedDue : null, id],
  );
  // A conflict on a field Bas has now edited again is settled by this edit.
  const failed = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE op = 'update' AND status = 'failed'");
  for (const r of failed) {
    const p = JSON.parse(r.payload) as UpdatePayload;
    const e = parseError(r.last_error);
    if (p.page_id !== id || !isConflict(e)) continue;
    const settled = conflictFields(p, e).filter((f) => touched.includes(f));
    if (!settled.length) continue;
    const rest = withoutFields(p, settled);
    const left = e.fields.filter((f) => !settled.includes(f));
    const err: OutboxError = { ...e, fields: left, values: e.values?.filter((v) => !settled.includes(v.field)) };
    await db.execute("UPDATE notion_outbox SET payload = ?, status = ?, last_error = ? WHERE id = ?", [
      JSON.stringify(rest),
      isEmptyUpdate(rest) ? "resolved" : "failed",
      JSON.stringify(err),
      r.id,
    ]);
  }

  if (same) {
    await db.execute("UPDATE notion_outbox SET payload = ?, status = ? WHERE id = ?", [
      JSON.stringify(next),
      isEmptyUpdate(next) ? "resolved" : "pending",
      same.id,
    ]);
  } else if (!isEmptyUpdate(next)) {
    await db.execute("INSERT INTO notion_outbox (op, payload) VALUES ('update', ?)", [JSON.stringify(next)]);
  }
  announce();
  return isEmptyUpdate(next) && !same ? "unchanged" : "queued";
}

/**
 * Create an assignment page. `course` is matched by name against the synced
 * courses; no match leaves the relation empty (`courseMatched` false). A
 * todo already linked to Notion, or already queued, cannot be sent twice.
 */
export async function queueCreate(input: {
  name: string;
  due_date?: string | null;
  due_time?: string | null;
  course?: string | null;
  todo_id?: number | null;
}): Promise<{ result: QueueResult; courseMatched: boolean; course: string | null }> {
  const none = { courseMatched: false, course: null };
  const name = input.name.trim();
  if (!name) return { result: "empty", ...none };
  if (!(await writesEnabled())) return { result: "off", ...none };
  const databaseId = (await setting("notion_assignments_db_id"))?.trim();
  if (!databaseId) return { result: "notConfigured", ...none };
  const db = await sqlDb();

  if (input.todo_id) {
    const [todo] = await db.select<{ source_notion_id: string | null }[]>("SELECT source_notion_id FROM todos WHERE id = ?", [
      input.todo_id,
    ]);
    const queued = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE op = 'create' AND status != 'sent'");
    const already = queued.some((r) => (JSON.parse(r.payload) as CreatePayload).todo_id === input.todo_id);
    if (todo?.source_notion_id || already) return { result: "linked", ...none };
  }

  const courses = await db.select<{ notion_id: string; name: string }[]>(
    "SELECT notion_id, name FROM notion_courses WHERE status != 'removed'",
  );
  const course = input.course?.trim() ? matchName(courses, input.course) : null;

  const payload: CreatePayload = {
    database_id: databaseId,
    name,
    date_iso: toNotionDate(input.due_date, input.due_time),
    due_local: input.due_date ? `${input.due_date}${input.due_time ? ` ${input.due_time}` : ""}` : null,
    course_page_id: course?.notion_id ?? null,
    course_name: course?.name ?? null,
    todo_id: input.todo_id ?? null,
  };
  await db.execute("INSERT INTO notion_outbox (op, payload) VALUES ('create', ?)", [JSON.stringify(payload)]);
  announce();
  return { result: "queued", courseMatched: !!course || !input.course?.trim(), course: course?.name ?? null };
}

// ── Refreshing the local copy ──

const MAP_SETTINGS = {
  title: "notion_map_title",
  due: "notion_map_due",
  course: "notion_map_course",
  status: "notion_map_status",
  done: "notion_map_done",
} as const;

/**
 * Write one page as Notion has it into the local copy (as a sync would) and
 * mark it synced now. Returns the mapped values, or null when the page
 * cannot be mapped (then the local row is left as it is).
 */
export async function refreshLocal(row: NotionRow): Promise<MappedAssignment | null> {
  const db = await sqlDb();
  const config: Record<string, string> = {};
  for (const [field, key] of Object.entries(MAP_SETTINGS)) {
    const v = await setting(key);
    if (v) config[field] = v;
  }
  const mapping = resolveMapping(schemaOf([row]), config);
  if (!mapping.ok) return null;
  const courses = await db.select<{ notion_id: string; name: string }[]>("SELECT notion_id, name FROM notion_courses");
  const a = mapAssignment(row, mapping.mapping, new Map(courses.map((c) => [c.notion_id, c.name])));
  if (!a.name) return null;
  const status = a.archived ? "removed" : a.done ? "done" : "pending";
  await db.execute(
    `UPDATE notion_assignments SET name = ?, due_date = ?, course = ?, course_notion_id = ?, notion_status = ?,
       status = ?, synced_at = datetime('now'), last_synced_at = ?
     WHERE notion_id = ?`,
    [a.name, a.due_date, a.course, a.course_notion_id, a.notion_status, status, new Date().toISOString(), a.notion_id],
  );
  return a;
}

/** Show a queued title/date edit on the local row. */
async function overlayUpdate(p: UpdatePayload) {
  const db = await sqlDb();
  await db.execute(
    "UPDATE notion_assignments SET name = COALESCE(?, name), due_date = COALESCE(?, due_date) WHERE notion_id = ? AND status != 'removed'",
    [p.name, p.due_local, p.page_id],
  );
}

/**
 * After a sync: put local edits that are still queued or failed back on top
 * of what the sync wrote, so a write that has not reached Notion is never
 * reverted silently. A conflict is not re-applied (Notion's value stands
 * until Retry).
 */
export async function applyOutboxOverlay(): Promise<void> {
  const db = await sqlDb();
  const rows = await db.select<OutboxRow[]>(
    "SELECT * FROM notion_outbox WHERE op IN ('set_done', 'update') AND status IN ('pending', 'failed') ORDER BY id",
  );
  for (const r of rows) {
    const e = parseError(r.last_error);
    if (r.status === "failed" && isConflict(e)) continue;
    if (r.op === "set_done") {
      const p = JSON.parse(r.payload) as SetDonePayload;
      await db.execute("UPDATE notion_assignments SET status = ? WHERE notion_id = ? AND status != 'removed'", [
        p.done ? "done" : "pending",
        p.page_id,
      ]);
    } else {
      await overlayUpdate(JSON.parse(r.payload) as UpdatePayload);
    }
  }
}

// ── Sending ──

/** Errors after which a create might nevertheless have happened. */
const UNCERTAIN: ApiError["kind"][] = ["timeout", "offline", "badResponse", "http"];

/** Notion's created_time has minute precision: look from a minute earlier. */
function sinceIso(stamp: string): string {
  const d = new Date(stamp.replace(" ", "T") + "Z");
  d.setUTCSeconds(0, 0);
  d.setUTCMinutes(d.getUTCMinutes() - 1);
  return d.toISOString().replace(".000Z", "Z");
}

async function mirrorCreated(p: CreatePayload, pageId: string) {
  const db = await sqlDb();
  const id = normalizeId(pageId);
  // The row the next sync will upsert, so the page shows at once and is
  // never added a second time.
  await db.execute(
    `INSERT OR IGNORE INTO notion_assignments (notion_id, name, due_date, course, course_notion_id, status)
     VALUES (?, ?, ?, ?, ?, 'pending')`,
    [id, p.name, p.due_local, p.course_name, p.course_page_id ? normalizeId(p.course_page_id) : null],
  );
  if (p.todo_id) {
    try {
      await db.execute("UPDATE todos SET source_notion_id = ?, updated_at = datetime('now') WHERE id = ? AND source_notion_id IS NULL", [
        id,
        p.todo_id,
      ]);
    } catch {
      // Another todo already holds this page (unique index): leave both as they are.
    }
  }
}

class Conflict extends Error {
  constructor(
    readonly fields: Field[],
    readonly values: ConflictValue[],
    /** The payload left to send: only the fields in conflict. */
    readonly rest: UpdatePayload,
  ) {
    super("conflict");
  }
}

/** The current Notion value could not be checked: nothing was written. */
class Unverified extends Error {
  constructor() {
    super("unverified");
  }
}

/** Done: refresh first when the page changed in Notion, then write. */
async function sendSetDone(p: SetDonePayload) {
  const r = await transport.setDone(p.page_id, p.done, p.synced_at ?? EPOCH);
  if (r?.stale) {
    await refreshLocal(r.row);
    const again = await transport.setDone(p.page_id, p.done, null);
    if (again) await refreshLocal(again.row);
  } else if (r) {
    await refreshLocal(r.row);
  }
}

/** The request for Rust: each set field with its base. */
function requestOf(p: UpdatePayload, checkOnly: boolean): UpdateRequest {
  const baseDate =
    p.base_date_iso !== undefined && p.base_date_iso !== null
      ? p.base_date_iso
      : p.base_due
        ? toNotionDate(p.base_due.slice(0, 10), p.base_due.length >= 16 ? p.base_due.slice(11, 16) : null)
        : null;
  return {
    page_id: p.page_id,
    // Older rows always had base_name; a title without one cannot be checked.
    name: p.name !== null ? { base: p.base_name ?? "", value: p.name } : null,
    date: p.date_iso !== null ? { base: baseDate, value: p.date_iso } : null,
    check_only: checkOnly,
  };
}

/**
 * Title/date, compare-and-set per field:
 * 1. Read the page (`check_only`) and refresh the local copy from it. If the
 *    copy cannot be refreshed, stop before writing anything (`unverified`).
 * 2. Write: Rust reads the page again right before the PATCH and writes only
 *    the fields whose Notion value is still the base. Fields Notion changed
 *    otherwise come back as conflicts (never written); the rest is written.
 */
async function sendUpdate(p: UpdatePayload) {
  if (isEmptyUpdate(p)) return;
  const check = await transport.update(requestOf(p, true));
  if (!(await refreshLocal(check.row))) throw new Unverified();
  // Keep Bas's unsent edit visible while it is being written.
  await overlayUpdate(p);
  const r = await transport.update(requestOf(p, false));
  const fresh = await refreshLocal(r.row);
  if (!r.conflicts.length) return;

  const values: ConflictValue[] = r.conflicts.map((c) => ({
    field: c.field,
    mine: c.field === "name" ? p.name : p.due_local,
    notion: c.field === "name" ? c.notion : toLocalDue(c.notion),
    notion_raw: c.notion,
  }));
  const fields = values.map((v) => v.field);
  if (!fresh) {
    // Never show Nox's value as if it were saved: the row shows Notion's.
    const db = await sqlDb();
    for (const v of values) {
      await db.execute(`UPDATE notion_assignments SET ${v.field === "name" ? "name" : "due_date"} = ? WHERE notion_id = ?`, [
        v.notion,
        p.page_id,
      ]);
    }
  }
  const written = (["name", "date"] as Field[]).filter((f) => !fields.includes(f));
  throw new Conflict(fields, values, withoutFields(p, written));
}

let flushing: Promise<{ sent: number; failed: number }> | null = null;
/** A write was queued while a flush ran: run once more for it. */
let flushAgain = false;

/** Send every pending write, oldest first. One run at a time; never throws. */
export function flushOutbox(): Promise<{ sent: number; failed: number }> {
  if (flushing) {
    flushAgain = true;
    return flushing;
  }
  flushing = (async () => {
    let sent = 0;
    let failed = 0;
    // Rows already tried in this run, with the payload they had: a row is
    // tried again in the same run only if its payload changed meanwhile.
    const tried = new Map<number, string>();
    try {
      do {
        flushAgain = false;
        if (!(await writesEnabled())) return { sent, failed };
        const db = await sqlDb();
        const all = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE status = 'pending' ORDER BY id");
        const rows = all.filter((r) => tried.get(r.id) !== r.payload);
        let stop = false;
        for (const row of rows) {
          tried.set(row.id, row.payload);
          // Marks done only if the payload is still the one sent: an edit
          // merged in meanwhile stays pending and goes out next.
          const done = (extra = "") =>
            db.execute(
              `UPDATE notion_outbox SET status = 'sent', sent_at = datetime('now'), last_error = NULL${extra} WHERE id = ? AND payload = ?`,
              [row.id, row.payload],
            );
          try {
            if (row.op === "set_done") {
              await sendSetDone(JSON.parse(row.payload) as SetDonePayload);
              await done();
            } else if (row.op === "update") {
              await sendUpdate(JSON.parse(row.payload) as UpdatePayload);
              await done();
            } else {
              const p = JSON.parse(row.payload) as CreatePayload;
              const r = await transport.create(p, row.uncertain_since ? sinceIso(row.uncertain_since) : null);
              await mirrorCreated(p, r.pageId);
              await db.execute(
                "UPDATE notion_outbox SET status = 'sent', sent_at = datetime('now'), last_error = NULL, payload = ? WHERE id = ?",
                [JSON.stringify({ ...p, page_id: normalizeId(r.pageId) }), row.id],
              );
            }
            sent++;
          } catch (err) {
            if (err instanceof Conflict || err instanceof Unverified) {
              // Not a transient error: retrying would hit it again. Shown at once.
              failed++;
              const e: OutboxError =
                err instanceof Conflict ? { kind: "conflict", fields: err.fields, values: err.values } : { kind: "unverified" };
              const payload = err instanceof Conflict ? JSON.stringify(err.rest) : row.payload;
              await db.execute(
                "UPDATE notion_outbox SET attempts = attempts + 1, status = 'failed', last_error = ?, payload = ? WHERE id = ?",
                [JSON.stringify(e), payload, row.id],
              );
              continue;
            }
            const e = asApiError(err);
            if (e.kind === "writesOff") {
              stop = true; // switched off meanwhile: wait, do not count
              break;
            }
            const attempts = row.attempts + 1;
            const status = attempts >= MAX_ATTEMPTS ? "failed" : "pending";
            if (status === "failed") failed++;
            const uncertain = row.op === "create" && UNCERTAIN.includes(e.kind) && !row.uncertain_since;
            await db.execute(
              `UPDATE notion_outbox SET attempts = ?, status = ?, last_error = ?,
                 uncertain_since = CASE WHEN ? THEN COALESCE(uncertain_since, created_at) ELSE uncertain_since END
               WHERE id = ?`,
              [attempts, status, JSON.stringify(e), uncertain ? 1 : 0, row.id],
            );
          }
        }
        if (stop) break;
      } while (flushAgain);
    } catch (err) {
      console.error(err);
    }
    if (sent || failed) announce();
    return { sent, failed };
  })().finally(() => {
    flushing = null;
    flushAgain = false;
  });
  return flushing;
}

/**
 * Retry a failed write (Integrations): back to pending with fresh attempts.
 * A conflict is settled with Bas's value instead (`resolveConflict` "mine").
 */
export async function retryOutbox(id: number): Promise<void> {
  const db = await sqlDb();
  const [row] = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE id = ? AND status = 'failed'", [id]);
  if (!row) return;
  if (row.op === "update" && isConflict(parseError(row.last_error))) return resolveConflict(id, "mine");
  await db.execute("UPDATE notion_outbox SET status = 'pending', attempts = 0 WHERE id = ?", [id]);
  announce();
}

/**
 * Settle a title/date conflict.
 * - "mine": send Nox's value, but only over the value Notion had when the
 *   conflict was found (that becomes the base). If Notion changed again
 *   since, it is a new conflict, not an overwrite.
 * - "notion": keep Notion's value; Nox's edit is dropped and the local row
 *   shows Notion's value.
 */
export async function resolveConflict(id: number, choice: "mine" | "notion"): Promise<void> {
  const db = await sqlDb();
  const [row] = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE id = ? AND op = 'update' AND status = 'failed'", [
    id,
  ]);
  const e = row ? parseError(row.last_error) : null;
  if (!row || !isConflict(e)) return;
  const p = JSON.parse(row.payload) as UpdatePayload;
  const fields = conflictFields(p, e);
  const value = (f: Field) => e.values?.find((v) => v.field === f);
  const local = await localAssignment(p.page_id);

  if (choice === "notion") {
    for (const f of fields) {
      // Older conflicts carry no values: the local row already shows Notion's (refreshed then).
      const v = value(f);
      if (v) {
        await db.execute(`UPDATE notion_assignments SET ${f === "name" ? "name" : "due_date"} = ? WHERE notion_id = ?`, [
          v.notion,
          p.page_id,
        ]);
      }
    }
    const rest = withoutFields(p, fields);
    await db.execute("UPDATE notion_outbox SET payload = ?, status = ?, last_error = NULL WHERE id = ?", [
      JSON.stringify(rest),
      isEmptyUpdate(rest) ? "resolved" : "pending",
      id,
    ]);
  } else {
    const next = { ...p };
    for (const f of fields) {
      const v = value(f);
      if (f === "name") next.base_name = v ? (v.notion ?? "") : (local?.name ?? p.base_name);
      else {
        next.base_due = v ? v.notion : (local?.due_date ?? p.base_due);
        next.base_date_iso = v ? v.notion_raw : null;
      }
    }
    delete next.force;
    await db.execute("UPDATE notion_outbox SET payload = ?, status = 'pending', attempts = 0, last_error = NULL WHERE id = ?", [
      JSON.stringify(next),
      id,
    ]);
    await overlayUpdate(next);
  }
  announce();
}

export async function outboxStatus(): Promise<{ pending: number; failed: (OutboxRow & { title: string })[] }> {
  const db = await sqlDb();
  const [pending] = await db.select<{ n: number }[]>("SELECT COUNT(*) AS n FROM notion_outbox WHERE status = 'pending'");
  const failed = await db.select<OutboxRow[]>("SELECT * FROM notion_outbox WHERE status = 'failed' ORDER BY id DESC LIMIT 20");
  const names = await db.select<{ notion_id: string; name: string }[]>("SELECT notion_id, name FROM notion_assignments");
  const byId = new Map(names.map((n) => [n.notion_id, n.name]));
  return {
    pending: pending?.n ?? 0,
    failed: failed.map((r) => {
      const p = JSON.parse(r.payload) as SetDonePayload & CreatePayload;
      return { ...r, title: r.op === "create" ? p.name : (byId.get(p.page_id) ?? p.page_id) };
    }),
  };
}

/** A failed Done/title/date write, for the row and details panel. */
export type FailedWrite = { id: number; op: OutboxOp; error: OutboxError };

/**
 * Failed Done/title/date writes by page id, for the rows on the Todos page.
 * A conflict wins over another failure of the same page (it needs a choice).
 */
export async function failedWrites(): Promise<Map<string, FailedWrite>> {
  const db = await sqlDb();
  const rows = await db.select<OutboxRow[]>(
    "SELECT * FROM notion_outbox WHERE status = 'failed' AND op IN ('set_done', 'update') ORDER BY id",
  );
  const out = new Map<string, FailedWrite>();
  for (const r of rows) {
    const p = JSON.parse(r.payload) as { page_id: string };
    const error = parseError(r.last_error) ?? { kind: "badResponse" };
    if (isConflict(out.get(p.page_id)?.error) && !isConflict(error)) continue;
    out.set(p.page_id, { id: r.id, op: r.op, error });
  }
  return out;
}
