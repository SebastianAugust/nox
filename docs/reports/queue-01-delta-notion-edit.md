# Queue 01 delta: edit title and date of Notion assignments

Status: **done**. Gate green: `tsc`, `build`, `npm test` (214), `cargo check`; `cargo test` 39.

This delta covers only what the updated `01-notion-write.md` adds to the step 01 that was
already built (Done, create, outbox, `/tugas selesai`, `/tugas tambah`): write C (update Name and
Date), the conflict rule for every update, and the commands that use them.

## What was built

- **Rust command `notion_update_assignment(pageId, name?, dateIso?, syncedAt?)`**
  (`src-tauri/src/notion.rs`):
  - It always reads the page first. An archived page fails with `notFound`. The title and date
    properties (from the existing mapping allow-list) must have the `title` and `date` types, or
    nothing is written.
  - It PATCHes only the title and/or date, and only the ones that differ from Notion's value. It
    sends nothing when the values are already equal.
  - Validation and errors:
    - The id must be 32 hex digits; the name is non-empty and at most 2000 characters.
    - `dateIso` is checked with the same `valid_date` as create; `syncedAt` must be RFC 3339.
    - At least one of name and date is required.
    - `notion_write_enabled` is checked in Rust.
    - Errors go through the shared rate limiter and error mapping, and a 403 becomes `readOnly`.
  - No code path touches Grade, Weight, Weighted Mark, Done, Courses or anything else, and
    nothing is deleted or archived.
- **Conflict rule**, shared with Done (`read_for_update`):
  - With `syncedAt`, if Notion's `last_edited_time` is at or after the local sync time, nothing is
    written and the fresh page comes back as `{ stale: true }`. The sync time is rounded down to
    the minute, because that is Notion's precision.
  - The outbox then refreshes the local copy from that page (`refreshLocal`, same mapping as the
    sync) and calls again, so the write lands on the fresh data.
  - `notion_set_done` follows the same rule. It still always re-reads the page and checks the
    checkbox type.
  - Both commands now return `{ stale, written, row }`.
- **Outbox op `update`** (`src/lib/notionOutbox.ts`, `queueUpdate`):
  - It is optimistic: the local row changes at once.
  - An update for the same page while one is pending is **merged** (newest title/date; the first
    edit's base values and sync time stay), not stacked.
  - Max 5 attempts as before, then `failed` with Retry.
  - Done payloads now also carry `synced_at`.
- **Same field changed in both places:** if the very title or date Nox wants to change was also
  changed in Notion since Bas's edit, Notion's value is kept. The write becomes `failed` with
  "This was also changed in Notion…". Retry sends Nox's value anyway.
- **Never reverted silently:** after every sync, `applyOutboxOverlay` puts pending and failed
  (non-conflict) edits back over what the sync wrote. A failure shows on Integrations (with the
  error and Retry) and on the Todos row ("Not saved to Notion"), with the reason in the details
  panel.
- **Todos page:** with writes on, a Notion row's details panel has an editable title (saved on
  Enter or blur, Escape cancels) and date + time. The banner reads "Synced with Notion. Title and
  date changes are sent there." With writes off, it is read-only as before.
- **Commands** (shared `commands.ts` / `commandRunner.ts`, so both the pet chat and Telegram):
  - `/tugas ubah <n> <new title>` (also `edit`, `rename`)
  - `/tugas tunda <n> <date>` (also `move`, `reschedule`). The date is read by the todo parser
    ("jumat", "besok 08:00") or as `YYYY-MM-DD [HH:MM]`. Leftover words or an impossible date give
    a clear error.

  Replies: "Renaming “old” to “new” in Notion.", "Moving “x” to Fri 23:59 in Notion.", or "Notion
  writes are off…". The help lists both.
- **i18n** en + id for every new string. The Integrations write hint now names title and date
  changes and says nothing is deleted.

## Files changed in this delta

- `src-tauri/src/notion.rs` (update command, conflict rule, `set_done` result, tests)
- `src-tauri/src/lib.rs` (registers `notion_update_assignment`)
- `src/lib/notionOutbox.ts` (op `update`, `queueUpdate`, conflict handling, `refreshLocal`,
  `applyOutboxOverlay`, `failedWrites`, Retry with `force`)
- `src/lib/notionOutbox.test.ts`
- `src/lib/notionSync.ts` (calls `applyOutboxOverlay` after a sync)
- `src/lib/api.ts` (error kind `conflict`)
- `src/lib/commands.ts` (`notionEdit`, `notionMove`, `parseDueOnly`, render)
- `src/lib/commandRunner.ts`
- `src/lib/commandParser.test.ts`
- `src/lib/i18n.ts`
- `src/dashboard/pages/Todos.tsx` (failed writes per row, edit handler)
- `src/dashboard/todos/DetailsPanel.tsx` (editable `NotionDetails`)
- `src/dashboard/todos/TodoRow.tsx` ("Not saved to Notion" chip)
- `src/dashboard/pages/Integrations.tsx` (label for a failed update)
- `docs/ARCHITECTURE.md`

All these files also hold earlier uncommitted work (the Todos page, steps 01-04), so commit them
together or review hunks.

## Migrations

**None.** `notion_outbox.op` is free TEXT and the payload is JSON, so `update` needed no schema
change. The highest migration is still 0009.

## Tests (mocked HTTP and real SQLite only)

- Rust, against a local mock HTTP server:
  - The update body holds only Name and Date (on a page that also has Grade, Weight, Weighted
    Mark, Done, Courses), and only the fields that differ. No PATCH is sent when nothing differs,
    including a date with `.000` milliseconds.
  - A page edited since the sync comes back stale with nothing written, for update and for Done.
    An older edit is written.
  - The minute rounding.
  - A 403 on PATCH becomes `readOnly`.
  - A date mapping that points at a non-date property is refused before any PATCH.
  - An archived page gives `notFound`.
  - `syncedAt` validation.
  - Id and date validation as before.
- TypeScript (fake Notion with state, real SQLite):
  - gating (off) and empty or missing input
  - an optimistic edit plus a single update
  - merging three edits into one row
  - refresh-then-write: Notion's date edit survives Nox's title change
  - same-field conflict: Notion wins, the row is failed and visible, a sync does not overlay it,
    and Retry applies Nox's value
  - 403 after 5 attempts: failed, not reverted, and the overlay restores the edit after a sync
  - Done: refresh-then-write, and a direct write when nothing changed
- Command parsing: `ubah` and `tunda` with the parser, ISO dates and errors; rendering; the
  writes-off reply.

## Deviations

- The Rust signature has an extra optional `syncedAt` (also on `notion_set_done`). The local
  `last_synced_at` lives in SQLite, which Rust does not read, so the frontend passes it in.
- The conflict check uses the sync time **from when Bas made the edit** (stored in the outbox
  payload), not the row's current `last_synced_at`. Otherwise a sync running between the edit and
  sending it would hide a Notion edit.
- Same-field conflicts keep Notion's value instead of overwriting it (manual checklist item 5:
  "does not overwrite your Notion edit"). Retry is the explicit way to apply Nox's value.
- The date can be changed but not cleared from Nox (the spec only asks for edit/reschedule).
  Changing the date also replaces any end date or time zone on Notion's date with just a start.
- `/tugas ubah` and `/tugas tunda` index the same `/tugas` list as `/tugas selesai` (open
  assignments with a date).

## Not tested live

Nothing reached the real Notion API. Untested against real Notion:

- the PATCH of a title and date
- the real `last_edited_time` precision
- the exact 403 body when Update content is missing
- whether a PATCH that sets only a date `start` keeps other date parts as expected

The Todos page editing UI was not run in the app (types and build only).

## Manual checklist for Bas (from the spec)

1. In Notion enable Update/Insert content for the integration, then turn on "Notion writes" in Nox.
2. Mark an assignment done in Nox; it is checked in Notion within a minute.
3. Change an assignment's date in Nox; Notion shows the new date.
4. `/tugas tambah laporan test jumat @metpen` from Telegram creates one page with the right course;
   the next sync does not make a second copy.
5. Edit an assignment in Notion, then change it from Nox before the next sync: Nox refreshes first
   and does not overwrite your Notion edit.
6. Wi-Fi off, mark something done, Wi-Fi on: it syncs once, no duplicate.
7. With writes off nothing is ever written.
8. Delete the test page in Notion afterwards.

Extra for this delta: `/tugas ubah 1 <new title>` and `/tugas tunda 1 besok 23:59` from the pet
chat and Telegram, then check the reply and Notion.

## Perbaikan konflik

Gate green after this fix: `tsc`, `build`, `npm test` (316), `cargo check` (no warnings),
`cargo test` (125, 2 ignored as before). Nothing committed.

### The bug

Bas's manual test:

1. Rename an assignment directly in Notion ("TES dari Notion").
2. Before the next sync, change only the date of the same assignment in Nox.

Result: the title went back to the old one. Expected: Notion's title stays, and only the date
changes.

### What was found (reproduced, not guessed)

Before any fix, a temporary test file ran five scenarios against the old code, with a fake
transport that behaves like the old Rust (the minute-rounded `last_edited_time` check, and a write
of whatever name or date the payload holds):

| # | Scenario on the old code | Result |
|---|---|---|
| R1 | Title renamed in Notion in the sync's minute; Nox sends only the date | passed: title kept |
| R2 | Same, renamed in a later minute | passed: title kept |
| R3 | The date write refreshes the local name to "TES dari Notion"; the details panel then reports the title it still shows ("Essay") on blur | **failed**: "Essay" written over Notion |
| R4 | `refreshLocal` returns null (the mapping cannot read the page), and the payload has a title | **failed**: the conflict check was skipped and the title was written |
| R5 | The Notion edit is not reflected in `last_edited_time` (lag or clock skew), and the payload carries the unchanged title | **failed**: the old title was written |

What this proves for each candidate in the brief:

- **(b) Minute rounding:** not the cause. R1 shows that an edit in the sync's minute is caught.
- **(d) Optimistic local update:** not the cause. It uses `COALESCE(null, name)`, so a date-only
  edit never touches the local title.
- **(e) A sync in between:** not the cause. A sync only makes the local copy fresher and writes
  nothing to Notion.
- **The date-only path itself** never wrote the title. Old Rust `update_inner` only puts the title
  in the PATCH body when `name` is `Some` (R1, R2). So in Bas's run, **a title must have been in
  the payload**.
- **(a) NotionDetails.** Defect found. The panel sends a title from exactly one place,
  `saveTitle` on blur (the only other sender is `/tugas ubah`):
  - The effect that follows `assignment.name` skips the update while the title textarea has
    focus (`document.activeElement?.id !== "nd-title"`).
  - `saveTitle` then compares that stale text with the *current* `assignment.name`, so the old
    title counts as a change and is queued.
  - `queueUpdate` took `base_name` and `synced_at` from the local row, which had just been
    refreshed to Notion's title. The timestamp check and the base check therefore both passed,
    and the old title was written (R3).
- **(c) `refreshLocal` null.** Defect found. With `if (fresh && !p.force)` the conflict check was
  skipped and the payload was written as it was (R4).
- **Timestamps as the guard.** Weak spot found. Whenever `last_edited_time` does not show the
  Notion edit, any title in the payload is written unchecked (R5).

**Not proven: the exact UI event in Bas's run.** It was not observed live (there is no UI test
harness, and the real Notion was not reachable). From the code, it is (a). The panel can only send
a title Bas did not type when the title had focus while the local name changed. The likely timing:
the panel's title field got focus during the 1 to 3 seconds the date write takes (the write calls
`refreshLocal`, which changes the name), and the panel was left or closed afterwards, which fires
blur. (c) and R5 are real defects whether or not they played a part in his run.

### The fix (no timestamps): per-field compare-and-set

- **Rust** (`notion_update_assignment(pageId, name?: {base, value}, date?: {base, value},
  checkOnly?)`):
  - It reads the page right before the PATCH, then for each field:
    - Notion holds `value`: skip.
    - Notion holds `base`: write.
    - Otherwise: **not written**, reported as `{ field, notion }`.
  - The other field is still written.
  - Dates compare by day, or by instant when they have a time.
  - It returns `{ written, conflicts, row }`. `checkOnly` never writes.
  - The Done rule is unchanged.
- **Outbox** (`notionOutbox.ts`):
  - `queueUpdate` queues only fields that differ from the value Bas saw (`base_name` and
    `base_due` from the panel; otherwise the local copy). It returns `"unchanged"` when nothing
    differs.
  - On merge, each field keeps the base from its first edit.
  - `sendUpdate` does a `checkOnly` read and then `refreshLocal`. If that returns null, it stops
    with `unverified` and writes nothing (fail safe). Then it does the CAS write.
  - Conflicts become `failed` at once and carry `values: [{ field, mine, notion, notion_raw }]`.
    The payload is cut down to the fields in conflict, and the local row shows Notion's value.
  - `resolveConflict(id, "mine" | "notion")`:
    - "mine" uses Notion's value at the time of the conflict as the new base, so a newer Notion
      edit becomes a new conflict and is not overwritten. Retry does the same.
    - "notion" drops Nox's edit (`resolved`).
  - A new edit of a field in conflict settles that field.
  - Never lost silently: a row is marked `sent` only if its payload did not change while it was
    being sent, and a write queued during a flush makes that flush run again.
- **Panel** (`NotionDetails`):
  - The title's base is the text shown when typing began.
  - An untouched title follows the latest name, even while focused.
  - Blur sends nothing unless the text differs from what Bas saw, and the change carries that
    base. Date and time changes carry `base_due`.
  - A conflict shows Nox's and Notion's values with **Pakai nilai saya** and **Pakai nilai
    Notion**.
- **Row and Integrations:**
  - The row chip reads "Juga diubah di Notion".
  - Integrations shows the conflict with both values and the same two buttons, instead of Retry.
- **Commands:** `/tugas ubah` and `/tugas tunda` with an unchanged value reply as before and send
  nothing.

Files: `src-tauri/src/notion.rs`, `src/lib/notionOutbox.ts`, `src/lib/notionOutbox.test.ts`,
`src/lib/api.ts`, `src/lib/i18n.ts`, `src/lib/commandRunner.ts`, `src/dashboard/pages/Todos.tsx`,
`src/dashboard/pages/Integrations.tsx`, `src/dashboard/todos/DetailsPanel.tsx`,
`src/dashboard/todos/TodoRow.tsx`, `docs/ARCHITECTURE.md`. No migration: the new `resolved`
status fits the free `status` text column. Old outbox rows still work: they always carried
`base_name` and `base_due`, and `synced_at` and `force` are ignored.

### Tests

- **Rust** (mock HTTP):
  - title changed in Notion, then the date in Nox: only Date is in the body
  - also with a stale title sent along: the title is a conflict and is not in the body
  - date changed in Notion, then the title in Nox
  - both fields changed on both sides: no PATCH, two conflicts
  - an old `last_edited_time` does not hide a change
  - `checkOnly` never writes
  - date compare by day or instant
  - empty date base
  - kept from before: the allow-list body, nothing sent when equal, 403 → `readOnly`, wrong
    property type → `invalid`, archived → `notFound`, Done stale rule, minute rounding
- **TypeScript** (fake Notion with CAS, real SQLite):
  - title renamed in Notion then date in Nox: run three times, with `last_edited_time` in the
    sync's minute, after it, and before it. Each time, the panel's stale title is then reported as
    `"unchanged"`.
  - a stale title sent along becomes a conflict
  - date changed in Notion then title in Nox
  - one field in conflict, the other written
  - both fields in conflict, "use Notion's value"
  - retry after a conflict ("use my value", including Notion changing again)
  - a Notion edit between check and write
  - re-editing a field in conflict settles it
  - refresh fails → `unverified`, nothing written, Retry
  - an edit merged in during a send is not lost
  - a timed base is sent with the local offset
  - kept from before: gating, merging, 403 not reverted plus the overlay, Done rules
- The temporary repro file was removed after the fix. R3, R4 and R5 are covered by the new tests
  above.

### Not tested live

- None of this ran against the real Notion API or in the running app:
  - the real Notion PATCH and GET
  - whether Notion returns a title's `plain_text` exactly as typed, which the title comparison
    relies on
  - date round trips with offsets
  - the panel's focus and blur behaviour in WebView2
  - the conflict UI on the Todos page and on Integrations: types and build only, no screenshot
- The remaining race is not covered by tests: a Notion edit in the few hundred milliseconds between
  Rust's GET and PATCH. Notion offers no conditional write.

Manual check for Bas:

1. Repeat the original test: rename in Notion, then change only the date in Nox. Notion should
   keep "TES dari Notion" with the new date.
2. Rename in Notion, then rename in Nox before a sync. The row should show "Juga diubah di Notion",
   and both buttons should work.
