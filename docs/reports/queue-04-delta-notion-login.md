# Queue 04 delta: Notion login (OAuth) instead of a pasted token

Status: **done, not tested live.** Gate green: `tsc`, `build`, `npm test` (264, 7 new),
`cargo check` (no warnings), `cargo test` (81, 22 new). Nothing was committed or pushed.

Nox could not reach Notion from here. Everything below was tested against a fake HTTP server
and a fake browser, not against notion.com. The manual checklist at the end covers what still
needs a real run.

## Step 0: what Notion's documentation says (checked 2026-11-04)

| Question | Finding | Source |
|---|---|---|
| (a) Loopback redirect `http://127.0.0.1:<port>`? | **Not as `127.0.0.1`.** Notion's own docs do not say anything about localhost or https. Two independent reports say Notion's integration form refuses IP addresses ("Redirect URIs can't use IP addresses") and allows plain `http` only for `localhost`. Redirect URIs are matched exactly (no wildcards), and the token request needs the same `redirect_uri`, so **the port must be fixed**. Nox uses `http://localhost:47821/callback`. | [Notion: Authorization](https://developers.notion.com/docs/authorization) · [Notion: Create a token](https://developers.notion.com/reference/create-a-token) · [t3code PR #184](https://github.com/adampeterhiggins/t3code/pull/184) · [django-allauth: Notion](https://docs.allauth.org/en/latest/socialaccount/providers/notion.html) |
| (b) Is `client_secret` needed for the exchange? | **Yes.** `POST /v1/oauth/token` uses HTTP Basic with `CLIENT_ID:CLIENT_SECRET`. Notion documents no PKCE. Notion says the values "should never be included in source code or version control". | [Authorization](https://developers.notion.com/docs/authorization) · [Create a token](https://developers.notion.com/reference/create-a-token) · [notion-oauth-pkce](https://github.com/JamesNZL/notion-oauth-pkce) (third party: "does not support PKCE") |
| (c) Refresh token, access token lifetime? | A `refresh_token` can be returned (string **or null**). Refreshing gives a new access token **and a new refresh token**. Notion documents no `expires_in` and no lifetime. Nox therefore does not refresh on a timer, only when a token is rejected. There are also `POST /v1/oauth/revoke` and `/introspect` endpoints. | [Refresh a token](https://developers.notion.com/reference/refresh-a-token) · [Revoke token](https://developers.notion.com/reference/revoke-token) · [Introspect token](https://developers.notion.com/reference/introspect-token) |
| (d) Can the user change page access later? | **Yes.** "Users can return to this view at a later time to update access settings". Pages can also be shared with or removed from a connection in Notion itself. Unshared pages answer with an error. | [Authorization](https://developers.notion.com/docs/authorization) |

**Verdict: workable, with one condition.** Without a backend, the client secret has to live on
the PC. That is acceptable here because Bas creates **his own** public integration: the secret
is his, it is entered once into the app and kept in Credential Manager, and it is never shipped
in Nox's code. Anyone who could read it could already read the manual token, which gives the
same access. A Nox build distributed to other people would need a backend or token proxy
instead. That is out of scope and is noted under "Open points". The manual token remains fully
supported.

## What was built

- **`src-tauri/src/notion_auth.rs`** (new):
  - **Login:**
    - Authorization Code with a random `state`, checked in equal time.
    - `owner=user`, the system browser (`rundll32`, no shell), and a loopback listener on
      `127.0.0.1:47821` (plus `::1:47821` when free).
    - Requests other than the callback (a favicon, other paths) are ignored. A wrong state is
      refused, and a cancel becomes `unauthorized`. Waiting times out after 5 minutes, and a
      taken port fails right away instead of hanging.
  - **Exchange in Rust:** HTTP Basic, JSON `{grant_type, code, redirect_uri}`,
    `Notion-Version: 2026-03-11` on the OAuth endpoints. Error mapping:
    - `invalid_client` or 401: `invalid` ("check the setup")
    - other 400/403: `unauthorized` ("refused / code expired")
    - other statuses: by status
  - **Storage:**
    - Credential Manager only: `notion_client_id`, `notion_client_secret`,
      `notion_oauth_token`, `notion_oauth_refresh`. The generic `secret_*` commands refuse
      these names, and no command returns them.
    - The workspace name and account (email, else name) go in settings.
  - **`with_token`, the token choice for every existing Notion command:**
    - Order: the OAuth token, else the manual token.
    - On a 401/403 with OAuth:
      - one refresh, serialized so a rotated refresh token cannot lose a race, then one retry;
      - without a refresh token, `GET /v1/users/me` decides whether the token is dead.
    - Dead or refused: the OAuth tokens are deleted, the state becomes `expired` ("Login needed
      again"), and the request is repeated with the manual token if there is one.
    - Offline during a refresh keeps the login. A rejection right after a good refresh is
      treated as an access problem and does not end the login.
  - **Disconnect:** revoke (best effort), then delete the local tokens. The client and the
    manual token stay.
  - **`notion_list_databases`:** `POST /v1/search` for databases, paginated.
- **`notion.rs`:** the four commands now get their token through `with_token`. The write rules
  (allow-list, conflict check, retried create, 403 → read-only) are unchanged. Retrying after a
  401 is safe because Notion did nothing.
- **`secrets.rs`:** the four new names. **`google.rs`:** `random_b64` and `same` are now
  `pub(crate)` for reuse; nothing else changed.
- **Frontend:**
  - `src/lib/notionAuth.ts`: API wrappers, `databaseAccess`, `connectErrorText`, `notionTag`,
    `hasNotionToken`.
  - `notionSync.ts`: either token counts as configured, and it syncs on `notion:auth`.
  - Integrations → Notion:
    - one-time setup (client ID + secret, write-only, showing the redirect URI to register);
    - **Connect Notion**, then "Connected to {workspace} · {account}" and **Disconnect**;
    - **Login needed again** (tag + hint, mentioning the manual token if it took over);
    - the database check: per configured database "shared with Nox" / "not visible to Nox" with
      how to share it, plus a list of visible databases with "Use for assignments / courses";
    - the manual token moved into **Advanced: manual integration token**.
  - English + Indonesian strings.
- **Docs:** `docs/NOTION_SETUP.md` (new: public integration, redirect URI, capabilities, consent,
  sharing later, a table of refusals and what to do, disconnect). `docs/ARCHITECTURE.md` (new
  section, commands, event `notion:auth`, security notes).

## Tests (fake HTTP, fake browser)

Rust (`notion_auth::tests`, 22):

- **Authorization URL and redirect:** the URL has `client_id`, `response_type=code`,
  `owner=user`, the exact redirect and the state, and no secret.
- **Callback:** right path plus state; forged or missing state; `error=access_denied`; other
  paths and methods are ignored.
- **Loopback:** skips a favicon and takes the code; refuses a wrong state; times out; a taken
  port fails as `offline`.
- **Exchange:** the Basic header is base64(id:secret), the body is exactly
  grant_type/code/redirect_uri, and the secret is never in the body.
- **Errors:** 400 `invalid_grant`/`invalid_request`, 401 and 400 `invalid_client`, 403, 500, a
  reply without `access_token`. Each error's Debug and JSON contain no secret, code or body.
- **Full connect:** setup → browser → callback → exchange → tokens stored. Connect without the
  setup fails.
- **Setup checks:** refuses empty fields, a token pasted as the client ID, spaces, ID equal to
  secret.
- **Token choice:**
  - OAuth first, manual second, nothing → `noToken`.
  - Refresh + retry, keeping the rotated refresh token.
  - A refused refresh ends the login and falls back to the manual token (the manual token and
    client are untouched); without a manual token the result is `unauthorized` + ended.
  - With no refresh token, `/users/me` 401 ends the login and 200 keeps it.
  - Offline during a refresh keeps the login.
  - A second rejection after a good refresh does not end the login.
  - Non-auth errors pass through.
- **Disconnect** (with and without network), search pagination and archived filtering, the
  "log in again" rule.
- **No logging:** the test fails if `notion.rs` or `notion_auth.rs` contains
  `println!`/`eprintln!`/`dbg!`/`log::`/`tracing::`.

TypeScript (`notionAuth.test.ts`, 7): `databaseAccess` (ok / missing / unset, with dashes),
either token is enough, card tag precedence, an error text per failure kind.

The existing Notion tests (`notion.rs`, `notionOutbox`, `notionMapping`) pass unchanged. Their
request functions still take a token, so sync/outbox/write behaviour is the same for either
token source.

## Not tested live

- The real consent page, the `localhost:47821` redirect, and whether Notion's form accepts
  exactly this URI.
- The real token response: whether `refresh_token` is non-null, and the `owner` shape for an
  account that signs in with Google.
- `Notion-Version: 2026-03-11` on `/oauth/token` and `/oauth/revoke`. The docs list it as the
  only allowed value. If Notion rejects it, change `OAUTH_VERSION` in `notion_auth.rs`.
- When an access token actually expires (undocumented), and whether refresh rotation behaves as
  documented.
- `/v1/search` with the old data version `2022-06-28` on a real workspace, and database
  visibility after page selection.
- Revoke, and the "Login needed again" path after removing the connection in Notion.
- Browsers trying `::1` first. ::1 is bound when free, but this was not tried with a real
  browser.
- The UI was type-checked and built but not clicked through (no `tauri dev` session here).
- The required fields of Notion's public-integration form (company, website, privacy policy,
  terms, support email). These come from third-party guides; the form may differ today.

## Manual checklist

1. [ ] Create the public integration per `docs/NOTION_SETUP.md`: the redirect URI
   `http://localhost:47821/callback` is accepted, and Read/Update/Insert content are ticked.
2. [ ] Integrations → Notion → One-time setup: save the ID + secret. The fields empty, and the
   connect button appears.
3. [ ] **Connect Notion**: the browser opens Notion, you log in with Google and select the pages
   with both databases. The tab says "Nox is connected"; the card shows the workspace and
   account.
4. [ ] The database check shows both as "shared with Nox"; "Use for assignments/courses" fills
   the IDs and a sync runs.
5. [ ] Sync now: assignments and courses arrive. Turn on Notion writes, tick Done on an
   assignment: it changes in Notion.
6. [ ] In Notion, remove one database from the connection, then **Check access again**: "not
   visible to Nox" plus the how-to.
7. [ ] Cancel on the consent page: "Notion refused the login…". Leave it open for 5 min: the
   timeout text.
8. [ ] With another program on port 47821 (e.g. `python -m http.server 47821`): the port
   message.
9. [ ] Enter a wrong secret (Change setup), then connect: "rejected the client ID or secret…".
10. [ ] Remove the connection in Notion (Settings → Connections), Sync now: the tag says "Login
    needed again". With a manual token saved, the sync still works with it.
11. [ ] **Disconnect**: the "revoked" message. Credential Manager (`com.lenovo.nox`) no longer
    has `notion_oauth_token`/`notion_oauth_refresh`; the manual token still works.
12. [ ] Check Credential Manager and `nox.db`: no token or secret in the database
    (`SELECT * FROM settings WHERE key LIKE 'notion_auth%'` shows only state, workspace,
    account).

## Open points

- Distributing Nox to other users would need a backend or proxy for the token exchange, because
  Notion has no PKCE. Not needed for Bas's own integration.
- The fixed port 47821 cannot be changed from the UI. If it is often taken, make it a setting,
  plus a second registered redirect URI.
- `int.notion` still says "Read-only: Nox never writes to Notion". That predates this delta (the
  writes came in queue 01) and was left as is.

## Fix: "Change setup" did nothing after a wrong client ID

Bas reported it: with a wrong client ID, Notion shows its own error page and never redirects
back to Nox. The login therefore waited the full 5 minutes. While it waited, "Change setup" was
disabled, and a new Connect was refused.

- Added `notion_cancel_login`. While Nox waits, the card now shows **Cancel** instead of
  Connect, plus a hint about errors in the browser.
- **Change setup** stays usable while Nox waits. It ends the login first, then deletes the
  client ID/secret, and the setup form comes back. A failure there now shows a message instead
  of nothing.
- A new **Connect** cancels a login left waiting (e.g. after a dashboard reload) instead of
  being blocked.
- Two new tests: Cancel ends a wait that never gets a redirect, frees the port, and does not
  wait for the timeout; Cancel with no login running does nothing. Gate green again (`npm test`
  264, `cargo test` 83).
