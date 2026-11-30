# Notion setup: "Connect Notion" (one time)

Nox can connect to Notion in two ways:

- **Connect Notion (OAuth).** Your browser opens Notion, you log in (with Google, if that is
  how your Notion account signs in), pick the pages to share, and you are done. This needs a
  one-time setup: your own **public integration**, described below.
- **Manual token (Advanced).** The old way: an internal integration token pasted under
  Integrations → Notion → *Advanced*. It keeps working, and Nox falls back to it whenever there
  is no Notion login.

Nox has no server of its own. The public integration belongs to you, and its client secret
stays on your PC in Windows Credential Manager. It is not in Nox's code, its database or a log.

## 1. Create the public integration

1. Open <https://www.notion.so/my-integrations> and click **New integration**.
2. **Type: Public.** Pick the workspace that holds your assignments and courses databases.
3. Fill in the required details. They show on Notion's consent page and only you will see them,
   so simple values are fine (name: `Nox`; company name, website, privacy policy and terms URLs:
   anything you own, e.g. a GitHub profile; support email: your own).
4. **Redirect URIs:** add exactly

   ```
   http://localhost:47821/callback
   ```

   - It must match exactly: `localhost`, not `127.0.0.1` (Notion refuses IP addresses), port
     `47821`, path `/callback`, no trailing slash. Nox also shows this value on its setup form.
   - Add only this one URI. Nox sends it with both the login and the code exchange.
5. **Capabilities:** tick **Read content**, **Update content** and **Insert content**.
   - User information is not needed. Nox shows the email Notion returns with the login when
     there is one, else your name.
   - Without Update/Insert, syncing still works, but writes (Done, title/date edits, new
     assignments) fail with "read-only access".
6. Save. On the integration's **Configuration** tab, copy the **OAuth client ID** and the
   **OAuth client secret**.

You do not need Notion's Marketplace review: a public integration can be used before it is
submitted.

## 2. Save the setup in Nox

Go to Dashboard → Integrations → Notion → **One-time setup**, paste the client ID and the client
secret, then **Save setup**. Both fields empty themselves afterwards, and Nox never shows the
values again. **Change setup** deletes them (and the login).

## 3. Connect

1. Click **Connect Notion**. Your default browser opens Notion's consent page.
2. Log in, then **pick the pages to share**. Choose the pages that contain your
   **assignments** database and your **courses** database (or the databases themselves).
3. Click **Allow access**. The tab says "Nox is connected to Notion" and can be closed.
4. Back in Nox, the card shows the workspace and checks the databases. It lists every database
   Nox can see, with buttons to use one for assignments or courses. If a configured database is
   not shared, the card says "not visible to Nox".

### Sharing more pages later

You can change which pages Nox sees at any time:

- in Notion, open the database (or a page above it) → **•••** → **Connections** → add your
  integration (or remove it to take access away), or
- click **Connect Notion** again and change the selection.

Then click **Check access again** in Nox.

## When Notion refuses

| What Nox says | Why | What to do |
|---|---|---|
| "Notion rejected the client ID or secret, or the redirect URI doesn't match" | A wrong or old client ID/secret (`invalid_client`), or the redirect URI in the integration differs from `http://localhost:47821/callback` | Check the URI letter by letter, copy the ID/secret again, **Change setup**, save again |
| "Notion refused the login (cancelled, or the code expired)" | You clicked Cancel, or the code was used or expired (`invalid_grant`) | Click Connect Notion again |
| Notion shows an error in the browser, Nox says "Waiting for the browser…" | Usually a wrong client ID: Notion never sends you back to Nox | Click **Cancel** or **Change setup** in Nox, paste the right ID/secret, connect again |
| "No answer from the browser within 5 minutes" | The consent page was left open | Try again |
| "Nox could not listen for the login on port 47821…" | Another program uses port 47821 | Close it and try again |
| "Login needed again" (card tag) | Notion no longer accepts the token (you removed the connection, or it expired and could not be refreshed) | Click **Login again**. Until then Nox uses the manual token if you saved one, and otherwise shows the last synced data |
| "Database not found. Check the link and share it with the integration." | The database is not shared with the integration | Share it (above), then Sync now |
| "read-only access" on a write | The integration lacks Update/Insert content | Tick those capabilities on the integration, then Retry |

## Disconnect

**Disconnect** asks Notion to revoke the token, then deletes it from Credential Manager. If
Notion cannot be reached, the token is still deleted locally. You can also remove the connection
in Notion under Settings → Connections. The client ID/secret stay, so connecting again is one
click. A saved manual token is not touched and takes over.
