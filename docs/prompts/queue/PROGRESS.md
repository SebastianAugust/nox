# Queue progress

Run started 2026-11-04 in `auto` mode (no waiting between steps; stops on failure).
Base: commit `5304e9b` plus the uncommitted full Todos page (migration 0005).

| # | Step | Status | Report |
|---|---|---|---|
| 01 | Notion write-back | done | docs/reports/queue-01-notion-write.md |
| 02 | iCal calendar | done | docs/reports/queue-02-ical-calendar.md |
| 03 | Ollama capture | done | docs/reports/queue-03-ollama-capture.md |
| 04 | Backup | done | docs/reports/queue-04-backup.md |
| 05 | Notification spike | pending | |
| 06 | Now playing and lyrics | done (2026-11-30; not tested live in the app, see report) | docs/reports/queue-06-now-playing-lyrics.md |
| 07 | AI provider layer (Gemini default) | done (2026-11-30; not tested live against Gemini, see report) | docs/reports/queue-07-ai-provider.md |

Note: the run stopped during 04 when the laptop crashed. 04 was resumed and finished in a new
session (2026-11-04); the run stops after 04 as Bas asked. 05 has not been started.

06 was run on its own on 2026-11-30 at Bas's request (05 is still pending). Migration 0011.
07 (delta, 2026-11-30): AI provider layer with Gemini as the default. Migration 0012.
