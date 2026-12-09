# AGENTS.md

## Project Overview

`Raven` is a local-first personal engine written in Rust 2024.

- One `raven` executable exposes `todo`, `ledger`, `health`, `api`, `ui`, and `mcp`.
- `todo.sqlite`, `ledger.sqlite`, and `health.sqlite` are independent sources of truth.
- Every domain mutation goes through its application service and writes audit history.
- CLI, HTTP and MCP are adapters; none may bypass service policy.
- The UI Dashboard shows ToDo analytics, Ledger highlights, and Health Journal trends
  with a diet-tag Bristol comparison heatmap. Ledger and Health Journal do not
  have duplicate Overview pages.

Read `README.md` and the relevant operations reference before changing schemas, commands,
API behavior, or lifecycle policy.

## Architecture

Dependencies point inward: interfaces/infrastructure → application → domain. Domain crates
do no I/O and never depend on another engine.

| Package | Responsibility |
| --- | --- |
| `raven-cli` | Native `raven` binary, paths, logging, dispatch, import, API/UI/MCP startup |
| `raven-api` | Auth, `/api/v1` composition, safe errors, Dashboard, UI session/static serving, MCP adapter |
| `todo-engine` | ToDo item graph, recurrence, lifecycle, SQLite, reusable adapters |
| `ledger-engine` | Money/master data, entries, transfers, reports, audit, SQLite |
| `health-engine` | Diet/media, health events, reports, record inspection, audit, SQLite |
| `frontend` | Static ToDo Dashboard and ToDo/Ledger/Health workspaces |
| `backend` | Namespaced presentation preferences stored in `todo.sqlite` |

## Docs Map

| Need | Read |
| --- | --- |
| Models and invariants | `docs/architecture/data-model.md` |
| Layer boundaries | `docs/architecture/overview.md`, `docs/architecture/layers.md` |
| CLI/API | `docs/operations/cli-reference.md`, `docs/operations/api-reference.md` |
| Remote MCP | `docs/operations/mcp-reference.md` |
| Home, setup, logging | `docs/operations/{setup,data-home,logging-and-rotation}.md` |
| Verification | `docs/operations/verification-and-smoke.md` |
| CI, branch protection | `docs/operations/ci.md` |

## Commands

```bash
cargo run -p raven-cli -- init
cargo run -p raven-cli -- health-check
cargo run -p raven-cli -- todo pending
cargo run -p raven-cli -- ledger --help
cargo run -p raven-cli -- health --help
cargo run -p raven-cli -- mcp --help
cargo run -p raven-cli -- ui --ui-path frontend/out --no-open
cargo fmt --check
cargo test --workspace
cargo clippy --all-targets --all-features -- -D warnings
npm --prefix frontend test
npm --prefix frontend run typecheck
npm --prefix frontend run build
npm --prefix npm/raven test
```

## Data Home & Configuration

- Home: `--home`, `RAVEN_HOME`, then `~/.raven`.
- Layout: three SQLite files, `media/health/`, `logs/raven.log.jsonl(.1-.3)`,
  `maintenance/` (retention settings/state/lock), `backups/retention/<UTC stamp>/`, and
  `integrations/google-calendar/` (sync settings/state/token/client, `sync.sqlite`, lock), and
  `integrations/linear/` (sync settings/state/token/client, `sync.sqlite`, `sync.lock`,
  `token.lock`).
- Logs: `RAVEN_CONSOLE_LOG`, `RAVEN_FILE_LOG`, `RAVEN_LOG_MAX_BYTES`, `RAVEN_LOG_MAX_FILES`.
- API auth: exactly one of `RAVEN_API_TOKEN` or `RAVEN_API_TOKEN_FILE`.
- API bind: `RAVEN_API_BIND_HOST`, `RAVEN_API_BIND_PORT`; non-loopback cleartext also
  requires exact `RAVEN_API_ALLOW_UNSAFE_CLEARTEXT=true`.
- UI artifact: `--ui-path` or `RAVEN_UI_PATH`.
- Public UI origin: optional canonical HTTPS `RAVEN_UI_PUBLIC_ORIGIN`; UI remains loopback-only.
- Version/update: build-time `RAVEN_RELEASE_VERSION` (else `<crate>-dev`); wrapper-set
  `RAVEN_UPDATE_SUPERVISOR`, `RAVEN_BUNDLE_VERSION`, `RAVEN_UI_VERSION`; optional
  `RAVEN_UPDATE_RESTART_LABELS` (launchd labels restarted after an update) and
  `RAVEN_GITHUB_TOKEN`; test-only loopback `RAVEN_GITHUB_API_URL`. `/api/v1/system/{version,update}` are UI-only; update exits `75`.
- Retention purge: `maintenance/retention.json` (default enabled, 30 days, `backup_keep` 3).
  `RAVEN_RETENTION=off` disables only the `raven ui`/`raven api` scheduler; manual
  API/CLI runs still work. Maintenance routes are not exposed via MCP.
- Google Calendar sync (ToDo events only, ADR-0007): `RAVEN_GOOGLE_CALENDAR=off` disables only
  the `raven ui`/`raven api` scheduler; manual sync still works. `RAVEN_GOOGLE_OAUTH_CLIENT_FILE`
  overrides `integrations/google-calendar/oauth-client.json`; test-only loopback
  `RAVEN_GOOGLE_API_URL`. Routes `/api/v1/integrations/google-calendar*` and
  `raven google-calendar`; not exposed via MCP. Never call real Google in tests.
- Linear sync (one-way Projects & Issues → Raven, ADR-0008): `RAVEN_LINEAR=off` disables only
  the `raven ui`/`raven api` scheduler; manual sync still works. `RAVEN_LINEAR_OAUTH_CLIENT_FILE`
  overrides `integrations/linear/oauth-client.json`; test-only loopback `RAVEN_LINEAR_API_URL`.
  Routes `/api/v1/integrations/linear*` and `raven linear`; not exposed via MCP. Never call real
  Linear in tests.
- MCP: loopback port `3003`; requires `RAVEN_MCP_PUBLIC_ORIGIN`, `RAVEN_MCP_ACCESS_ISSUER`
  and `RAVEN_MCP_ACCESS_AUDIENCE`; validates Cloudflare Access JWT signatures and application claims.
  Requires a caller allowlist (`RAVEN_MCP_GATEWAY_CLIENT_ID` + `RAVEN_MCP_GATEWAY_PUBLIC_KEY`
  and/or `RAVEN_MCP_SERVICE_CLIENTS`) and enforces per-tool OAuth scopes.

## Gotchas

- Never run destructive smoke, import, migration, or purge probes against a live home.
- ToDo uses a status lifecycle; Ledger entries and Health records use archive/restore;
  Ledger master data uses activation. User-facing hard delete is only the confirmed Ledger
  account-category purge. The automatic retention purge (daily in `raven ui`/`raven api`,
  first check 5 min after start) permanently deletes ToDo `archived|dropped|cancelled`
  items and archived Ledger entries/transfers and Health records (plus their photos) older
  than `retention_days`, after a backup. Their audit history becomes one payload-free
  `purge`/`retention` tombstone; recovery is only from `backups/retention/` until rotated out.
- Never run `raven maintenance purge --apply` or `POST /api/v1/maintenance/retention/run`
  against a live home for verification; use the preview endpoint or `--dry-run`.
- `raven todo api` is unsupported; all HTTP access uses authenticated Raven API/UI routes.
- Health database and `media/health` must be backed up together.
- Dashboard reads must not create or migrate missing stores; domain failures stay isolated.
- Do not expose API token/session values, image bytes, paths, SQL, or raw storage errors.
- Never log or return Google or Linear tokens, codes, `state`, client secrets, URLs/bodies,
  event/issue/project titles, or emails. `token.json` and `oauth-client.json` are excluded from
  retention backups.
- ToDo import is read-only source → temporary validated copy → no-clobber destination.

## Skills & Hooks

Installable Raven CLI skills live in root `skills/` and are versioned with application code;
install them manually into the target environment. Development skills live under
`.claude/plugins/` and are mirrored under `.codex/skills/`, with `.claude/plugins/` as their
source of truth. Use docs skills after code changes, verification
skills before completion, and structured-commit rules when committing. Codex hooks are in
`.codex/hooks.json`.

- When creating a Linear issue for this project, always assign it to the authenticated user (`me`).
