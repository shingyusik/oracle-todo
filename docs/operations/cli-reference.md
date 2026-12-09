# CLI Reference

[한국어](cli-reference.ko.md)

The native command is `raven`. Inputs are structured flags or schema-validated JSON; Raven
does not parse natural-language journal text.

## Global options

```text
raven [--home <path>] [--error-format text|json] [--request-key <key>] <command>
```

`--home` overrides `RAVEN_HOME` and the default `$HOME/.raven`. Windows uses
`%USERPROFILE%/.raven` when `HOME` is absent or empty. It may precede any native command.
Help does not require a data home and does not initialize stores or logging.

`--error-format json` emits one structured error document on stderr and suppresses
console tracing. Successful command output still follows that command's output contract.
Place global options before the domain command, especially for delegated ToDo commands.
`raven --version` prints the release version compiled from the tag (`RAVEN_RELEASE_VERSION`);
builds without it, such as `cargo run`, print `<crate version>-dev`.

See [AI CLI usage](ai-cli-usage.md) for a complete query, update, and retry workflow.

## System commands

| Command | Behavior |
| --- | --- |
| `raven init` | Idempotently initialize all stores and Health media |
| `raven health-check` | Read-only health/schema report for all stores and media |
| `raven import todo [--source-home <path>]` | Safely copy a source `todo.sqlite`; default source home is `$HOME/.todo-engine` |
| `raven api` | Serve bearer-authenticated HTTP API |
| `raven mcp [--port <u16>]` | Serve Access-authenticated Streamable HTTP MCP at loopback `/mcp`; default port `3003` |
| `raven ui [--ui-path <dir>] [--port <u16>] [--no-open]` | Serve loopback UI and cookie-authenticated API |
| `raven maintenance retention show\|set`, `raven maintenance purge` | Retention purge settings, preview, and manual run; see [Maintenance](#maintenance) |
| `raven google-calendar ...` | Google Calendar sync client, connection, calendar, settings, and manual sync; see [Google Calendar](#google-calendar) |
| `raven linear ...` | Linear one-way sync client, connection, teams/projects, settings, and manual sync; see [Linear](#linear) |

`RAVEN_UI_PATH` supplies the UI artifact when `--ui-path` is absent.

Under the npm wrapper, `raven ui` exits with code `75` after an accepted
`POST /api/v1/system/update`; the wrapper updates the bundle and relaunches the UI. Exit `75`
is internal to that handshake. See [Setup](setup.md#updating-from-the-ui).

MCP requires `--public-origin`, `--access-issuer` and `--access-audience`, or their
`RAVEN_MCP_PUBLIC_ORIGIN`, `RAVEN_MCP_ACCESS_ISSUER` and `RAVEN_MCP_ACCESS_AUDIENCE` environment
values, plus a caller allowlist: `--gateway-client-id` with `--gateway-public-key`, and/or
`--service-clients` (`RAVEN_MCP_GATEWAY_CLIENT_ID`, `RAVEN_MCP_GATEWAY_PUBLIC_KEY`,
`RAVEN_MCP_SERVICE_CLIENTS`). Without callers it refuses to start. See
[remote MCP](mcp-reference.md) for Tunnel, authentication, scopes and tool usage.

`RAVEN_UI_PUBLIC_ORIGIN` enables the Cloudflare Access UI mode and must contain one canonical
HTTPS origin. The host must be lowercase; an optional port must be decimal `1..=65535` without
leading zeroes and must omit the default `443`. Credentials, paths, queries, fragments,
malformed ports, and an authority that resolves to the active loopback listener are rejected:

```bash
RAVEN_UI_PUBLIC_ORIGIN=https://raven.b-sir.xyz \
  raven ui --port 3001 --no-open
```

The value is validated before the listener binds; invalid public-origin configuration exits `2`
without echoing the value. The UI listener remains loopback-bound, and local Host behavior is
unchanged. Requests for the public Host require the `cloudflared`-verified Access assertion.
Top-level navigation may omit `Origin`; every supplied Origin and public API `POST`, `PUT`,
`PATCH`, or `DELETE` Origin must match exactly. The UI index and extensionless SPA fallback issue
a secure Raven session cookie, which remains mandatory on API routes; arbitrary `.html` assets
do not issue one. A request-target authority that conflicts with `Host` returns `421`. Tokens,
assertions, and cookies must not be logged.

## ToDo

`raven todo` delegates domain commands to the reusable ToDo CLI:

```text
init, health, list, show, options, table query|lookups,
area create,
project create,
goal create,
task create,
routine create|materialize,
event create,
pause, miss, postpone, resume, complete, reopen,
archive, update,
archive-list, pending, today
```

Examples:

```bash
raven todo project create "Monthly close" \
  --definition-of-done "Statements reconciled"
raven todo routine create "Morning review" \
  --recurrence-rule "RRULE:FREQ=DAILY"
raven todo task create "Call dentist" --scheduled today
raven todo list --format json --limit 100
raven todo show <item-id>
raven todo complete <item-id>
```

Projects require a non-blank `definition_of_done`; routines require a non-blank RRULE;
events require `scheduled`. ToDo uses its status lifecycle and does not expose purge;
hidden items are removed only by the [retention purge](#maintenance).
`postpone --scheduled <date>` accepts today only for work scheduled before today; other
postpone targets must be later than today.
Use authenticated `raven api` or `raven ui` for HTTP access.
`create` creates an active item; `propose` remains a compatibility alias.
`list`, `pending`, `today`, and `archive-list` support `--format json`, `--offset`, and
`--limit`. Their JSON result is `{items,next}`; `next` is the next offset or null.
Markdown output includes item IDs. `show` returns the complete item as JSON.
`update --expected-updated-at <updated_at>` rejects stale records atomically. Use the
timestamp from `show`; omitting it keeps unconditional update behavior.
`today` only reads existing tasks; run `routine materialize` explicitly to generate
routine occurrences. Materialization returns one JSON array, including `[]` when empty.
ToDo, Ledger, and Health read commands do not create or initialize databases. A Ledger
read upgrades an existing, initialized store with an older supported schema first. Run `raven init`
before querying an uninitialized home.
Run `raven todo --help` and `raven todo <command> --help` for the complete existing flags.

`options [--type <type> | --id <item-id>]` returns JSON with fixed enums, type-specific
update fields, UI `status_choices`, and separate lifecycle `actions`. Item inspection
accounts for its current status. Read status filters include historical states; they are
not a list of writable statuses.

| Type | Status selector for open items |
| --- | --- |
| Area | `active`, `archived` |
| Task | `active`, `completed` |
| Event, Project, Routine, Goal | `active`, `paused`, `completed` |

Terminal items retain their current status. Completed Tasks and Events also allow
`active` through `reopen`. Archive and planner miss/postpone remain separate actions.
Existing historical states are retained in the selector, with only reachable transitions
offered. A paused Routine requires a recurrence rule before `active` is available.
`update --clear-priority` removes a Task, Routine, or Event priority and conflicts with
`--priority`; numeric priorities are `1..10`.

`list --query <text>` searches title, note, legacy description, and outcome with the
same Unicode case folding as UI text filters. Literal `%` and `_` remain literal.
Use `table query` for field-specific filters, sorting, and grouping.
`list --include-archived` includes statuses hidden by the default list. Use
`archive-list` to list terminal items (`completed,cancelled,dropped,archived,missed,rejected`);
`show <item-id>` also reads terminal items.

## Ledger

Top-level groups:

| Command | Operations |
| --- | --- |
| `ledger entry` | `add`, `update`, `list`, `show`, `archive`, `restore` |
| `ledger transfer` | Create an atomic idempotent paired transfer |
| `ledger transfer-show` | Show a transfer pair |
| `ledger transfer-update` | Update both sides through the atomic transfer service |
| `ledger currency` | `create`, `update`, `list` |
| `ledger account-category` | `create`, `update`, `list`, `purge` |
| `ledger account` | `create`, `update`, `list` |
| `ledger category` | `create`, `update`, `list` |
| `ledger reports` | Summary or category report for an inclusive range |
| `ledger balances` | Current account balances |
| `ledger compare` | Compare an inclusive range with the preceding equal-length range |
| `ledger audit` | Audit page for one record; alias `history` |
| `ledger doctor` | Bounded read-only consistency diagnostics |
| `ledger export` | Deterministic schema-v3 JSON export |
| `ledger table` | `query --json <body>`, `lookups --scope <scope>` |

Mutating add/create/update commands accept either `--json <object>` or field flags, not a
mixture. Dates use `YYYY-MM-DD`; timestamps use RFC 3339. Lists default to
`--offset 0 --limit 100 --format table`; `--format json` is script-friendly.

Entry example:

```bash
raven ledger entry add \
  --date 2026-07-31 --type expense --amount 12000 --currency KRW \
  --account Wallet --category Food --content Lunch
raven ledger entry list --from 2026-07-01 --to 2026-07-31 --format json
```

Transfer example:

```bash
raven ledger transfer \
  --operation-key 018f31c0-5c2a-4e75-9c18-a14d7bddb2a1 \
  --date 2026-07-31 --amount 10000 --currency KRW \
  --from-account Checking --to-account Savings --content Transfer
```

The operation key is a canonical UUID v4. Retrying the same operation is idempotent.

`transfer-update <group-id> --json <object>` replaces the paired transfer's date,
content, accounts, amount, currency, and notes through the transfer service. The strict
object requires `date`, `content`, `from_account`, `to_account`, `amount` (a decimal
string), and `currency`. Optional field is `notes`; omitting
`notes` clears it. Both entry amounts change atomically.

```bash
raven ledger transfer-update <group-id> --json \
  '{"date":"2026-09-30","content":"Savings","from_account":"Checking","to_account":"Savings","amount":"10000","currency":"KRW"}'
```

### Ledger lifecycle

Entries support `archive <id>` and `restore <id>`. Master data uses
`update --active <true|false>`. Only account-category purge is exposed; preview first,
then repeat with `--confirm <confirmation-id>`. Audit history remains available.
Archived entries and transfers are removed later by the [retention purge](#maintenance).
`entry list --include-archived` includes archived entries in search results. The list
contains their complete CLI record; `entry show` reads only non-archived entries.
`ledger audit --record-type <type> --record-id <id>` accepts `ledger_entry` (alias `entry`),
`transfer` with the transfer group ID, `currency`, `account_category`, `account`, and
`transaction_category`. Transfer history covers paired create, update, archive, and restore.

Entry source, actor, and written timestamp are assigned by the adapter. Adjustment
records remain readable; creation and conversion to adjustment types are rejected.
Manual entry add/update type choices are `expense` and `income`; create transfers through
`ledger transfer`. Read filters also support historical transfer and adjustment types.
Accounts have an optional free-text purpose. `account create --purpose <text>` and
`account update --purpose <text>` set it (trimmed, at most 500 characters); an empty value or
`account update --clear-purpose` clears it. Strict JSON accepts `purpose` on create and
`purpose` or `clear_purpose: true` on update. `account list` prints a trailing `PURPOSE`
column, and JSON output includes `purpose` (`null` when unset).

Currency, account-category, account, and category lists accept `--query <text>` and
`--include-inactive`. Name/code search uses Unicode case folding and filters before
pagination; inactive records remain available for recovery without becoming active choices.

## Health Journal

| Command | Operations |
| --- | --- |
| `health diet` | `add`, `update`, `list`, `show`, `archive`, `restore` |
| `health bowel` | same lifecycle |
| `health medication` | same lifecycle |
| `health metric` | `daily-upsert`, `list`, `show`, `archive`, `restore` |
| `health reports` | Report for explicit inclusive `--from` and `--to` dates |
| `health audit` | Paginated audit history for a record |
| `health table` | `query --json <body>`, `lookups --scope <scope>` |

Create/update commands accept strict `--json` or typed flags. Timestamps use RFC 3339.
Mutation JSON rejects unknown fields.

```bash
raven health diet add \
  --at 2026-07-31T12:00:00+09:00 --meal lunch --food "Rice bowl" \
  --tags rice,vegetables --image ./meal.jpg
raven health medication add \
  --at 2026-07-31T08:00:00+09:00 --name Vitamin-D --dose 1 --unit tablet
raven health metric daily-upsert \
  --json '[{"at":"2026-07-31T07:00:00+09:00","category":"weight","key":"body_weight","name":"Body weight","value":70.2,"unit":"kg"}]'
raven health reports --from 2026-07-01 --to 2026-07-31 --format json
raven health audit health_event <id> --limit 100 --format json
```

Daily metrics use fixed UTC+09:00 dates and canonical weight, sleep, CRP, fecal calprotectin, and overall-condition identities. Existing daily values require `expected_updated_at` when replaced. Per-metric notes are absent; overall condition uses `condition_note`.

Meal choices are `breakfast,lunch,dinner,snack,late_night`. Medication units are
`tablet,capsule,packet,mg,g,ml,drop,dose`. Metric category filters accept only
`weight,sleep,lab,symptom`; Bowel and Medication use their own commands.
Diet, Bowel, and Medication lists accept inclusive `--from`/`--to` dates in UTC+09:00.
Diet also accepts `--food`, `--meal`, and comma-separated `--tags`; Medication accepts
`--name` and `--unit`. These filters use the UI table service. Daily metric date/value
filters use `health table query`; `metric list` retains individual historical records.

Health audit record types are `diet_entry`, `health_event`, and `media_file`. Audit JSON has
`items` with RFC 3339 occurrence timestamps, before/after snapshots, and reasons. Reports
JSON returns the complete report projection; the table view summarizes record counts.

Health archive/restore accept optional `--expected-updated-at <RFC3339>` for optimistic
concurrency. The public Health CLI does not expose purge; archived records are removed only by the
[retention purge](#maintenance). Archived and legacy records remain
available for inspection and supported restore operations in the UI.
Health lists omit archived records and have no `--include-archived` flag. Use the matching
`diet|bowel|medication|metric show <id> --format json` command to inspect a known archived
record, and `health audit <record-type> <id> --format json` for its audit history.

## Maintenance

`raven maintenance` manages the [retention purge](../architecture/data-model.md#retention-purge)
of the selected home. It uses the same core as the `raven ui`/`raven api` scheduler and the
[maintenance API](api-reference.md#maintenance-retention), including the pre-purge backup.

```text
raven maintenance retention show [--format table|json]
raven maintenance retention set [--enabled true|false] [--days <7..=3650>] [--backup-keep <1..=30>] [--format table|json]
raven maintenance purge (--dry-run|--apply) [--limit <1..=200>] [--format table|json]
```

- `retention show` prints the settings, `env_override`, and the last run. JSON output is the
  `GET /api/v1/maintenance/retention` document; from the CLI process `scheduler_active` is
  `false` and `next_run_at` is `null`. Reading never creates `maintenance/` files.
- `retention set` requires at least one option; omitted options keep their value. It writes
  `maintenance/retention.json` and prints the new status.
- `purge --dry-run` is read-only and prints the preview document (per-domain status, counts by
  kind, skip reasons, and up to `--limit` items, default `50`).
- `purge --apply` runs immediately with trigger `cli`, ignoring the 24-hour schedule, the
  `enabled` setting, and `RAVEN_RETENTION=off`. It backs up the affected databases, then
  permanently deletes the due records. There is no confirmation step. Never use it on a live
  home for testing.

Local dates for routine protection use UTC+09:00.

| Exit | `purge --apply` result |
| --- | --- |
| `0` | Outcome `ok` or `nothing_due` |
| `2` | `retention_in_progress` (another run holds the lock; retryable), `clock_regressed` (clock earlier than the last run), or `validation_error` |
| `1` | Outcome `partial` or `failed` (`retention_failed`), `insufficient_disk`, or `storage_error` |

For `partial`, `failed`, and `insufficient_disk` the run report is printed on stdout before
the error. `retention set` validation failures exit `2` with the field in `fields`; unreadable
settings or state exit `1` with `storage_error`.

## Google Calendar

`raven google-calendar` manages [Google Calendar sync](../architecture/data-model.md#google-calendar-sync)
for the selected home. It uses the same core as the `raven ui`/`raven api` scheduler and the
[Google Calendar API](api-reference.md#google-calendar-integration). First-time setup, including
the Google Cloud Console steps, is in [Setup](setup.md#google-calendar-sync).

```text
raven google-calendar client set --file <path>
raven google-calendar client show [--format table|json]
raven google-calendar connect [--no-open] [--timeout-secs 300]
raven google-calendar status [--format table|json]
raven google-calendar calendars [--format table|json]
raven google-calendar calendar select <calendar-id>
raven google-calendar calendar create [--summary Raven]
raven google-calendar set [--enabled true|false] [--poll-interval-secs <60..=3600>] [--default-duration-minutes <1..=1440>] [--sync-note true|false]
raven google-calendar sync [--dry-run] [--allow-mass-delete] [--format table|json]
raven google-calendar disconnect [--forget-links]
```

- `client set --file` validates the downloaded Google "Desktop app" client JSON and copies only
  `client_id` and `client_secret` to `integrations/google-calendar/oauth-client.json` (`0600`).
  Delete the downloaded file afterwards. It prints `{"configured":true,"client_id":"…"}`.
  `client show` prints `configured` and `client_id` (JSON: `{"configured":false,"client_id":null}`
  when none), never the secret. `RAVEN_GOOGLE_OAUTH_CLIENT_FILE` overrides the stored file.
  The status field `configured` means such a client file is present and valid.
- `connect` starts a temporary loopback listener on `127.0.0.1:0` (random port, redirect
  `http://127.0.0.1:<port>/__raven/google-calendar/callback`), prints the consent URL on
  stderr, opens it in the browser (`open` on macOS; `--no-open` only prints it), and waits up to
  `--timeout-secs` (`10..=3600`, default `300`) for the redirect. On success it prints the
  status document as compact JSON on stdout. It must run on a machine with a browser; a
  timeout exits `1` with `google_calendar_connect_timeout`.
- `status` prints the `GET /api/v1/integrations/google-calendar` document; from the CLI process
  `scheduler_active` is `false` and `next_run_at` is `null`. Reading never creates
  `integrations/` files.
- `calendars` lists writable calendars (JSON equals `GET /calendars`); `calendar select` and
  `calendar create` choose the synced calendar and print the status document. `calendar create`
  makes the calendar in `settings.time_zone` (default `Asia/Seoul`). Changing it unlinks the old
  calendar's events (they stay in Google) and makes the first sync pending again.
- `set` requires at least one option; omitted options keep their value. It prints the status
  document. `set`, `calendar select|create`, `disconnect`, and `client set` are mutations and
  print compact JSON.
- `sync` runs immediately with trigger `cli`, ignoring `enabled`, the poll interval, and
  `RAVEN_GOOGLE_CALENDAR=off`. `--dry-run` prints the preview counts and writes nothing. While
  the first sync is pending, run `sync --dry-run` to preview, then `sync` to start syncing (the
  confirmation), then `set --enabled true` for scheduled syncs. JSON output equals the
  `POST /sync` body (`{"dry_run":…,"last_sync":{…}}`); a dry run is not recorded.
  `--allow-mass-delete` lets a run apply deletions held back by the mass-change guard.
- `disconnect` revokes the Google grant and deletes `token.json`; settings and links are kept so
  reconnecting resumes. `--forget-links` also deletes `sync.sqlite`, after which existing events
  may be duplicated on the next sync. Google events and calendars are never deleted.

Errors use the shared exit codes: `google_calendar_not_configured`,
`google_calendar_not_connected`, `google_calendar_reauth_required`,
`google_calendar_calendar_not_selected`, `google_calendar_sync_in_progress` (retryable), and
`validation_error` exit `2`; `upstream_unavailable` and storage failures (`storage_error`) exit
`1`. A recorded sync prints its report on stdout first; then outcome `partial` or `failed` exits
`1` with `google_calendar_sync_failed` (retryable), `guard_tripped` exits `2` with
`google_calendar_guard_tripped`, and `reauth_required` exits `2` with
`google_calendar_reauth_required`.
Output never contains tokens, authorization codes, client secrets, event titles, or email
addresses.

## Linear

`raven linear` manages [Linear one-way sync](../architecture/decisions/adr-0008-linear-sync.md)
for the selected home. It shares the same core as the `raven ui`/`raven api` scheduler and the
[Linear API](api-reference.md#linear-integration). First-time setup, including creating a
Linear OAuth application, is in [Setup](setup.md#linear-integration-setup).

```text
raven linear client set --client-id <id> [--client-secret-file <path>]
raven linear client show [--format table|json]
raven linear connect [--port <port>] [--no-open] [--timeout-secs 300]
raven linear status [--format table|json]
raven linear teams [--format table|json]
raven linear projects [--team <key|id>] [--format table|json]
raven linear set [--enabled true|false] [--poll-interval-secs <60..=3600>] \
  [--teams <id,...>] [--assignee me|all] [--projects <id,...>] \
  [--include-backlog true|false] [--include-triage true|false] \
  [--include-completed true|false] [--sync-description true|false] \
  [--title-format identifier-prefix|title-only]
raven linear sync [--dry-run] [--allow-mass-archive] [--format table|json]
raven linear disconnect [--forget-links]
```

- `client set` stores `client_id` (and optional `client_secret` read from `--client-secret-file`)
  in `integrations/linear/oauth-client.json` (`0600`). Delete any temporary secret file
  afterwards. It prints `{"configured":true,"client_id":"…","has_client_secret":false}`.
  `client show` prints `configured`, `client_id`, and `has_client_secret`
  (JSON: `{"configured":false,"client_id":null,"has_client_secret":false}` when unset),
  never the secret. `RAVEN_LINEAR_OAUTH_CLIENT_FILE` overrides the stored file.
- `connect` starts a loopback OAuth PKCE flow (`scope=read`) on `127.0.0.1:<port>` (`--port 0`
  uses an ephemeral port), prints the Linear authorization URL on stderr, opens it in the
  browser (`open` on macOS; `--no-open` only prints it), and waits up to `--timeout-secs`
  (`1..=3600`, default `300`) for the callback. On success it prints the status document as
  compact JSON on stdout; a timeout exits `1` with `linear_connect_timeout`.
- `status` prints the `GET /api/v1/integrations/linear` document; from the CLI process
  `scheduler_active` is `false` and `next_run_at` is `null`. Reading never creates
  `integrations/linear/` files.
- `teams` lists accessible Linear teams (`id`, `key`, `name`), and `projects` lists accessible
  Linear projects (optionally filtered by `--team <key|id>`).
- `set` requires at least one option; omitted options keep their current values. It validates
  and saves `settings.json` and prints the updated status document as compact JSON.
- `sync` runs immediately with trigger `cli`, ignoring `enabled`, `poll_interval_secs`, and
  `RAVEN_LINEAR=off`. `--dry-run` prints the preview counts without writing or recording a run.
  While `first_sync_pending` is true, run `sync --dry-run` to preview, `sync` to perform the
  first sync, and `set --enabled true` to enable background polling. `--allow-mass-archive`
  allows a run to apply archives held back by the mass-archive guard.
- `disconnect` revokes the Linear grant (best effort) and deletes `token.json`; settings and
  links are kept so reconnecting resumes. `--forget-links` also deletes `sync.sqlite`, after
  which existing synced items may be recreated on the next sync. Linear data is never modified.

Errors use the shared exit codes: `linear_not_configured`, `linear_not_connected`,
`linear_reauth_required`, `linear_no_teams_selected`, `linear_sync_in_progress` (retryable),
and `validation_error` exit `2`; `upstream_unavailable` and storage failures (`internal_error`)
exit `1`. A recorded sync prints its report on stdout first; then outcome `partial` or `failed`
exits `1` with `linear_sync_failed` (retryable), `guard_tripped` exits `2` with
`linear_guard_tripped`, and `reauth_required` exits `2` with `linear_reauth_required`.
Output never contains tokens, authorization codes, client secrets, issue/project titles, or
email addresses.

## UI table queries and choice lookups

All three domains expose `table query --json <body>` and `table lookups --scope <scope>`.
Query JSON uses the same validated schema, filters, sorts, groups, and projections as the
corresponding UI table API. Query pages return `{items,next_offset}`; pass `next_offset`
back as JSON `offset`, keeping the other conditions. Ordinary list pages use `{items,next}`.
Run the command's `--help` for schema and examples; the API reference defines each scope's
fields and operators.
Each query accepts at most 50 filters and a page limit of `1..50` (default 50).
Ledger queries require 1..10 sort rules; ToDo and Health accept 0..10. Each rule has a scope-specific
`field` and `direction` (`asc` or `desc`).
`filters` combine with `filter_mode: "and"` or `"or"`. `sorts` apply in their array order.
`group_by` accepts one grouping field supported by the scope; `group_settings` controls
group order and visibility. Table queries follow the selected UI scope's visibility:
ToDo Workspace and linked tables hide `archived,dropped,cancelled`; Planner work tables
also hide `rejected`, while Planner goal tables exclude all terminal statuses.
Completed and missed work can remain visible. Ledger/Health tables omit archived records.

| Domain | Scopes |
| --- | --- |
| ToDo | `workspace.area/project/goal/routine/task/event`, plus the UI planner and linked scopes |
| Ledger | `ledger.transactions`, `ledger.accounts`, `ledger.categories` |
| Health | `health.diet`, `health.bowel`, `health.medication`, `health.metrics` |

Lookups return UI choice IDs and labels. ToDo returns `{items}`; Ledger and Health return
scope-specific lookup maps. ToDo accepts `--id <item-id>` to exclude invalid current-item
relations and `--horizon week|month|year` for Goal parent choices at a proposed horizon.
Goal parents must be non-terminal, strictly coarser, and must not create a cycle.

```bash
raven todo options --type task
raven todo options --id <item-id>
raven todo table lookups --scope workspace.task
raven todo table lookups --scope workspace.goal --id <goal-id> --horizon month
raven health table lookups --scope health.medication
raven ledger table lookups --scope ledger.transactions
```

## Output and exit codes

- Successful mutations print compact JSON.
- Reads default to tabular output where supported; use `--format json`.
- User results go to stdout. Errors and console logs go to stderr.

Paginated CLI lists and audit history return `{items,next}` in JSON mode. `next` is the
next numeric offset or null; reuse the same filters and limit. This includes Health diet,
bowel, medication, metric, and audit lists, and Ledger lists and audit history.
Reports and single-record reads retain their own object shapes. Offset pages are not a
snapshot: concurrent inserts or removals can move records between pages.

With `--error-format json`, stderr contains a single object with `code`, `message`,
`fields`, `committed`, and `retryable`; committed cleanup failures also include
`record_id`. `committed` is true after a committed mutation, false for a known rejected
request, and null when the outcome is unknown. Do not automatically repeat a mutation
when `committed` is true or null. Help and version remain successful text output.

| Exit | Meaning |
| --- | --- |
| `0` | Success, including clap help/version output |
| `2` | Validation, policy, conflict, unsafe configuration, or confirmation mismatch |
| `4` | Record not found |
| `1` | Storage, migration, cleanup, import integrity, or internal failure |

## Safe creation retries

Use a stable `--request-key` before the domain command when creating a record:

```bash
raven --error-format json --request-key dentist-2026-09-30 \
  todo task create "Call dentist" --scheduled today
raven --error-format json --request-key lunch-2026-09-30 \
  health diet add --at 2026-09-30T12:00:00+09:00 --meal lunch --food Rice
```

The same key and exact argument payload replay the original stdout without creating
another record. Reusing a key with different arguments fails with `request_key_conflict`.
Keys contain 1–128 ASCII letters, digits, `-`, `_`, `.`, or `:`. Receipts belong to one
data home and are stored in `retry.sqlite`; argument order and creation aliases are part
of the payload. Omit the key only when a duplicate creation is intentional or the caller
can reconcile an uncertain result itself.

Keyed child execution defaults to 120 seconds; `--request-timeout-seconds <1..3600>`
overrides the limit and requires a request key. Timeout returns `request_timeout` with
`committed: null` and preserves the pending receipt. The timeout is not part of payload identity.

Supported operations are ToDo area/item creation, Ledger entry/master-data creation,
and Health diet/bowel/medication add. Reads, updates, lifecycle commands, and
daily metric upsert do not accept request keys. Ledger transfers use their existing
`--operation-key` instead.

A pending receipt after interruption returns `request_outcome_unknown` and does not run
the mutation again. Inspect domain records before using a new key. Keep `retry.sqlite`
with backups that will be used to resume keyed requests; deleting the receipt history
removes duplicate protection. The receipt and domain databases do not share a transaction.
