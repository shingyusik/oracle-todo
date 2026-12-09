# ADR-0008: Linear one-way sync

## Status

Accepted.

## Context

Users track engineering projects and issues in Linear while using Raven's ToDo engine as their
local-first daily workspace. Copying Linear projects and issues into Raven by hand drifts out
of date, yet writing Raven changes back to Linear risks unexpected mutations in shared team
workspaces. Raven is a local-first engine: `todo.sqlite` is the source of truth (ADR-0001),
every mutation goes through the ToDo service with audit history (ADR-0002), and nothing is hard
deleted outside the retention purge (ADR-0004). The public UI is reachable only through
Cloudflare Access; the Raven listener itself is loopback-only.

## Decision

### Scope: one-way Linear → Raven for Projects and Issues

- Sync is **one-way from Linear into Raven**. Raven never creates, edits, completes, or deletes
  anything in Linear.
- **Linear Projects → Raven `project` items**, and **Linear Issues → Raven `task` items**
  (linked under the corresponding synced Raven project when the issue belongs to a synced
  project). Other ToDo item kinds (events, routines, goals, areas) are untouched.
- Every Raven mutation goes through the ToDo application service as `Actor::System` with audit
  history (`reason = "linear_sync"`, and `reason = "linear_archived"`, `"linear_canceled"`, or
  `"linear_out_of_scope"` when archiving an item that was archived/trashed, canceled, or left
  the sync scope in Linear).
- **Default sync scope**:
  - `assignee_filter = "me"` (issues assigned to the authenticated Linear viewer; optional
    `"all"` for team-wide issues),
  - selected `team_ids` (at least one team must be selected; optional `project_ids` narrows the
    scope further),
  - active workflow states only (`include_backlog = false`, `include_triage = false`,
    `include_completed_on_first_sync = false`).
- **Default title format**: `identifier_prefix` (`[SHI-123] Issue title`), with an optional
  plain title mode (`title_only` / plain) configurable in settings.
- **Polling, not webhooks**: Raven polls Linear's GraphQL API (`https://api.linear.app/graphql`)
  every `poll_interval_secs` (default `300`, range `60..=3600`) only while `raven ui` or
  `raven api` is running. Linear webhooks require a public unauthenticated HTTPS endpoint,
  whereas Raven sits behind Cloudflare Access on loopback.

### OAuth 2.0 PKCE, `read` scope, and `token.lock` refresh rotation

- The user creates a personal Linear OAuth application in Linear (**Settings → API → OAuth
  Applications**) with loopback callback URL `http://127.0.0.1:3001/__raven/linear/callback`
  (matching the `raven ui` port).
- Raven uses Authorization Code + **PKCE (S256)** with a random single-use `state` (32 bytes,
  base64url, constant-time compare, 10-minute lifetime in memory), `prompt=consent`, and the
  minimum read-only scope **`read`**. Both public PKCE clients (`client_id` only) and
  confidential clients (`client_id` + `client_secret`) are supported.
- Endpoints are hard-coded (`https://linear.app/oauth/authorize`,
  `https://api.linear.app/oauth/token`, `https://api.linear.app/oauth/revoke`); the only
  override is the test-only plain-`http` loopback base `RAVEN_LINEAR_API_URL`.
- **Refresh token rotation**: Linear rotates refresh tokens on refresh. Because `raven ui`,
  `raven api`, and `raven linear` CLI runs can overlap, reading and rotating `token.json` is
  serialized under an OS advisory exclusive lock (`integrations/linear/token.lock`). The
  refresh token is stored in `token.json` (`0600` inside a `0700` directory, opened with
  `O_NOFOLLOW` and owner/mode checks); the short-lived access token stays in memory only.
  An `invalid_grant` response transitions `connection` to `reauth_required`.

### Separate `integrations/linear/sync.sqlite`, not `todo.sqlite` v1

- Sync bookkeeping (`cursors`, `links`, `pending_inbound`) lives in
  `$RAVEN_HOME/integrations/linear/sync.sqlite` with its own `user_version` (`1`).
- `todo.sqlite` stays on schema v1 with no migration: imported projects and tasks are tagged
  via existing `metadata.external_source` (`{"system":"linear_project","id":"<linear_id>"}` for
  projects and `{"system":"linear_issue","id":"<linear_id>"}` for issues), keeping
  the ToDo store readable by older binaries and allowing `disconnect --forget-links` to reset
  sync state without touching ToDo data.
- Reading status never creates `integrations/linear/` or `sync.sqlite`; read paths tolerate
  their absence.

### Field ownership and local-edit preservation

- Each link in `sync.sqlite` stores `base_hashes` of the last synced Linear values and
  `synced_labels` (the Linear label names Raven last applied).
- **Linear-owned fields** (title, description/note when `sync_description` is enabled, due/target
  date, priority, status transitions, parent project link, and Linear-sourced tags) are updated
  from Linear when Linear changes them.
- **Local-edit preservation**: if the user edits a field locally in Raven (its current value
  differs from the stored base hash) while Linear has not changed that field, Raven preserves
  the local edit. User-added Raven tags outside `synced_labels`, local scheduling, and Raven-only
  fields are preserved.

### Out-of-scope auto-archive, mass-archive guard, and retention purge orphans

- When a previously linked Linear project or issue leaves the active sync scope (for example
  reassigned away under `assignee_filter = "me"`, moved to an unselected team/project,
  canceled, archived, or trashed in Linear), Raven transitions its link to `out_of_scope` and
  archives the active Raven item via the ToDo service. Already-completed Raven items are not
  re-opened or overwritten.
- **Mass-archive guard**: if a single sync pass would archive more than `max(10, 20% of active
  links)` Raven items, no archives are applied and the run records outcome `guard_tripped`.
  Archives proceed only after the user reviews the scope/preview and runs a manual sync with
  `allow_mass_archive` (`raven linear sync --allow-mass-archive` or confirming in the UI).
  This prevents an accidental team/filter change or upstream query anomaly from archiving a
  user's active workspace.
- **Retention purge orphan behavior**: if a linked Raven item disappears from `todo.sqlite`
  (for example after the automatic retention purge permanently deletes an old archived item),
  Raven marks the link `orphaned` in `sync.sqlite` instead of recreating the deleted item or
  failing the sync pass.

## Consequences

- No `todo.sqlite` schema migration is required; `todo.sqlite` remains v1.
- Linear data can never be modified or deleted by Raven (`read` scope only, no GraphQL
  mutations).
- Sync runs only while `raven ui` or `raven api` is running; there is no standalone daemon and
  no MCP surface. `RAVEN_LINEAR=off` disables only the background scheduler; manual CLI/API/UI
  syncs still work.
- `token.json` and `oauth-client.json` are excluded from retention backups and never logged.
- Users must create a personal Linear OAuth application once with the loopback callback URL.
  See [Setup](../../operations/setup.md#linear-integration-setup).
- Details: [API](../../operations/api-reference.md#linear-integration),
  [CLI](../../operations/cli-reference.md#linear),
  [Data Home](../../operations/data-home.md#linear-integration).

## Alternatives considered

- **Personal API key instead of OAuth 2.0 PKCE**: simpler to paste, but Linear personal API
  keys inherit full read/write permissions of the user's account and cannot be restricted to
  `read`-only scope. OAuth 2.0 PKCE enforces least privilege (`read` only) and supports clean
  revocation.
- **Two-way sync**: rejected for v1 because mutating shared team issues/projects from a
  personal local-first tool introduces conflict, permission, and notification hazards that
  outweigh the benefit.
- **Linear webhooks**: rejected because Raven's public listener is protected by Cloudflare
  Access and intentionally does not expose unauthenticated webhook routes.
- **Storing sync tables inside `todo.sqlite`**: rejected to avoid a `todo.sqlite` schema bump
  across all read paths (CLI, HTTP, MCP, Dashboard) and to keep integration state cleanly
  removable.
