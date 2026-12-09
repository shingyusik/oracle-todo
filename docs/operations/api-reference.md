# API Reference

Raven serves one HTTP API below `/api/v1`. CLI and API adapters call the same domain
services.

`raven mcp` provides a separate authenticated `/mcp` listener for AI clients; its endpoint
does not expose HTTP API routes. See [remote MCP](mcp-reference.md).

## Authentication and bind

Standalone `raven api` requires exactly one:

- `RAVEN_API_TOKEN`
- `RAVEN_API_TOKEN_FILE`

Send `Authorization: Bearer <token>`. Tokens are 16–4096 visible ASCII bytes; duplicate or
malformed authorization headers are rejected. The token-file variant enforces
platform-specific file permissions.

Default bind is `127.0.0.1:3002`. `RAVEN_API_BIND_HOST` must be an IP address and
`RAVEN_API_BIND_PORT` must be `1..=65535`. A non-loopback cleartext bind is rejected unless
`RAVEN_API_ALLOW_UNSAFE_CLEARTEXT=true` is set exactly.

`raven ui` instead issues a fresh HTTP-only `SameSite=Strict` `raven_session` cookie from
`/__raven/session`. Its listener stays loopback-only and validates exact request authority.
Without `RAVEN_UI_PUBLIC_ORIGIN`, local behavior is unchanged.

Setting an exact HTTPS origin enables Cloudflare Access UI mode while preserving the loopback
trust boundary:

```bash
RAVEN_UI_PUBLIC_ORIGIN=https://raven.b-sir.xyz \
  raven ui --port 3001 --no-open
```

The origin host must be lowercase. An optional port is decimal `1..=65535` without leading
zeroes; explicit default port `443`, empty or malformed ports, and an authority that resolves to
the active loopback listener are rejected before serving. Invalid configuration exits `2`
without echoing the value.

Public requests must use the configured Host and one non-empty `Cf-Access-Jwt-Assertion`
validated and forwarded by `cloudflared`. Top-level document navigation may omit `Origin`, but
every supplied Origin and every public API `POST`, `PUT`, `PATCH`, or `DELETE` request must match
the configured HTTPS origin exactly. A request-target authority that conflicts with `Host`
returns `421`. Successful public `GET` responses set a `Secure`, HTTP-only `SameSite=Strict`
Raven cookie only for the UI index and extensionless SPA fallback; other static assets, including
arbitrary `.html` files, do not set it. `/api/v1/*` routes still require the current Raven cookie.
API tokens, Access JWTs or assertions, and Raven session cookies must not be logged or included
in error responses.

Exact `GET /healthz` is the only unauthenticated route:

```json
{"status":"ok","version":"x.y.z"}
```

`version` is the running engine version, resolved as in [System version and
update](#system-version-and-update). `/healthz/` and descendants are not health probes.

## Shared error contract

Raven errors are:

```json
{
  "code": "validation_error",
  "message": "The request is invalid.",
  "fields": {"amount": ["invalid"]},
  "request_id": "uuid"
}
```

| Status | Default/common code |
| --- | --- |
| `400` | `validation_error` |
| `401` | `unauthorized` |
| `403` | `forbidden` |
| `404` | `not_found` |
| `409` | `conflict` |
| `413` | `payload_too_large` |
| `414` | `uri_too_long` |
| `415` | `unsupported_media_type` |
| `431` | `header_too_large` |
| `500` | `internal_error` |

Messages are intentionally generic except for the authenticated ToDo detail exception below.
`request_id` correlates an internal failure without exposing database paths, SQL, record
contents, tokens, sessions, or arbitrary metadata.

## Dashboard and preferences

| Method | Route | Behavior |
| --- | --- | --- |
| `GET` | `/api/v1/dashboard` | Combined ToDo, Ledger, Health, and recent activity |
| `GET` | `/api/v1/changes` | Authenticated SSE notifications for changed data domains |
| `GET` | `/api/v1/preferences/:key` | Read namespaced presentation state |
| `PUT` | `/api/v1/preferences/:key` | Store an object-valued preference |

Preference keys are `planner.v1`, `workspace.views.v1`, `ledger.views.v1`, and `health.views.v1`. Preferences live in `todo.sqlite` and cannot mutate domain tables.

`/api/v1/changes` uses the same authentication as other API routes, including the UI
session cookie. It returns `text/event-stream` with `Cache-Control: no-store`. Events use
the name `changes` and a JSON payload such as `{"domains":["todo","health"]}`. Domain names
are `todo`, `ledger`, and `health`; notifications contain no records, paths, or credentials.
Each connection starts with all three domains so clients can resync after reconnecting.
Idle connections receive a keepalive comment every 15 seconds.

One shared watcher per API router checks each store's SQLite `data_version` every second
while subscribers exist. Read-only monitoring does not create or migrate stores. Commits
through other database connections, including CLI and separate MCP processes using the same
home, trigger notifications. Rolled-back writes do not. The detection interval adds up to
roughly one second before client reads; this is not an instantaneous commit stream.

The UI shares one SSE connection and reloads affected tables, requested reference data, and
reports. Open forms retain their drafts and detail snapshots, including when another client
archives the edited record. Saving still follows the domain's validation and conflict rules.
Multiple notifications during a controller refresh are combined into one trailing refresh.

Dashboard returns HTTP `200` even when one domain cannot load. Each `todo`, `ledger`, and
`health` member is independently:

```json
{"status":"ok","data":{}}
```

or:

```json
{
  "status":"error",
  "code":"domain_unavailable",
  "message":"This data is currently unavailable.",
  "request_id":"uuid"
}
```

## Table group summaries

`POST /api/v1/{todo,ledger,health}/table/groups` accepts the same validated JSON body
as that domain's `/table/query` route. It counts matching active row occurrences across
the complete scope and context, including rows beyond the first table page. Pagination,
hidden groups, manual order, and `hide_empty` do not limit this summary. `group_by: "none"`
returns an empty list.

```json
{"groups":[{"key":"2026-10","label":"October 2026","count":120}]}
```

Only group keys, labels, and counts are returned. Full record payloads are not
deserialized or transferred to the frontend; the response contains no notes, media, or
audit history. Multi-tag rows and transfers
follow the same occurrence rules as table pages. Empty fixed groups and relation choices
are supplied by the UI's existing lookup and group definitions.

Ledger and Health group menus request unfiltered active counts. ToDo group menus retain
the current table filters and Planner or linked-item context. These reads use the same
authentication, service policy, strict field validation, and missing-store behavior as
other table reads.

## ToDo routes

The existing ToDo router is mounted below `/api/v1/todo`:

| Method | Relative route |
| --- | --- |
| `GET` | `/health`, `/items`, `/items/:id`, `/options`, `/items/archive` (bounded `{items,next}` archive pages) |
| Table views | `POST /table/query`, `POST /table/groups`, `GET /table/lookups?scope=<scope>` |
| `POST` | `/areas`, `/goals/propose`, `/projects/propose`, `/routines/propose`, `/routines/:id/materialize`, `/events/propose`, `/tasks/propose` |
| `PATCH` | `/items/:id` |
| `POST` | `/items/:id/pause`, `/miss`, `/postpone`, `/resume`, `/complete`, `/reopen`, `/archive` |

Example full route: `GET /api/v1/todo/items`. Item history uses `GET /items/:id/history?offset=0&limit=50` and returns `{items,next}`.

`GET /items/:id` returns the full record. `GET /options?type=task` returns the same choices
as CLI `todo options`; `id=<item-id>` supplies current lifecycle actions and editable fields.
When both `type` and `id` are supplied, their item types must match. Reads do not initialize stores.

`POST /items/:id/postpone` requires caller-local `today` and a target `scheduled` date.
The target may be today only when the source schedule is earlier than today; otherwise it
must be later than today.

The standalone ToDo API command is not part of Raven's supported surface:
`raven todo api` is rejected. Use `raven api` or `raven ui`, both of which apply Raven
authentication and bind policy.

ToDo preserves its service policies: direct-active creation, required project
`definition_of_done`, required routine RRULE, canonical goal anchors, status-machine
transitions, and an audit event for every mutation.
`PATCH /items/:id` preserves priority when omitted and clears it with `"priority":null`.
The `expected_updated_at` condition applies to clearing as well as ordinary updates.

Authenticated ToDo routes have a narrow safe-detail exception within the shared error
envelope. Only `400 goal_invalid_anchor` and `400 goal_parent_horizon_not_coarser` retain
their corresponding safe message detail. For these two errors, the `fields` object may
contain only `parent_horizon`, `child_horizon`, `horizon`, `scheduled`, and `parent_id`, and
each present value is a one-element string array.

ToDo `400 policy_error` uses the generic `validation_error` code and message, and ToDo
`404 not_found` uses the generic `not_found` message. Both have an empty `fields` object.

Malformed, oversized, status-mismatched, conflicting, payload-too-large, and internal ToDo
errors use the generic shared contract. They do not expose paths, SQL, raw storage errors,
tokens, sessions, or arbitrary metadata.

### ToDo table views

`POST /table/query` filters, groups, and sorts the complete active scope before returning a
page. `offset` defaults to `0`; `limit` defaults to and cannot exceed `50`. JSON bodies are
limited to 128 KiB and recursively deny unknown fields. Existing `/items`
routes keep their array response shapes.

Scopes and contexts use these exact lowercase values:

- Workspace: `workspace.area`, `.project`, `.goal`, `.routine`, `.task`, or `.event`, with
  `"context": {}`.
- Planner goal tables: `planner.yearly-period-goals`, `.yearly-month-goals`,
  `.monthly-period-goals`, `.monthly-week-goals`, `.weekly-month-goals`, or
  `.weekly-week-goals`.
- Planner work tables: `planner.monthly-calendar`, `.weekly-day-grid`, `.daily-today`,
  `.daily-overdue`, or `.daily-unscheduled`.
- Linked tables: `linked.<parent>.<child>` for `area` to `project|routine|task|event`,
  `project` to `routine|task|event`, `routine` to `task`, and `goal` to `goal|task`.

Planner context is `{"from":"YYYY-MM-DD","to":"YYYY-MM-DD"}` using the selected local
period, inclusive. Linked context is
`{"parent_type":"project","parent_id":"<id>"}` and must match the scope. Any context may
also carry `reference_date:"YYYY-MM-DD"`; it is required whenever a relative-date filter is
used. Dates require zero-padded calendar form and are never inferred from the server clock.

```json
{
  "scope": "workspace.task",
  "offset": 0,
  "limit": 50,
  "filter_mode": "and",
  "filters": [{"field":"title","operator":"contains","value":{"text":"review"}}],
  "sorts": [{"field":"updated","direction":"desc"}],
  "group_by": "tag",
  "group_settings": {
    "sort": "manual",
    "hide_empty": true,
    "manual_order": [],
    "hidden_group_keys": []
  },
  "context": {"reference_date":"2026-08-22"}
}
```

`filter_mode` is `and|or`; sort direction is `asc|desc`; group sort is
`manual|alphabetical|reverse_alphabetical`. Filter values have exactly one shape:
`{"text":"..."}`, `{"list":["..."]}`, `{"range":{"start":"YYYY-MM-DD","end":"YYYY-MM-DD"}}`,
`{"relative":{"amount":"1","unit":"day|week|month"}}`, or `{"empty":true}`. Operators are
`is`, `is_not`, `contains`, `does_not_contain`, `starts_with`, `ends_with`, `is_before`,
`is_after`, `is_on_or_before`, `is_on_or_after`, `is_between`, `is_relative_to_today`,
`greater_than`, `less_than`, `is_empty`, and `is_not_empty`. Text fields accept
`contains|does_not_contain|is|is_not|starts_with|ends_with` with `text`; date fields accept
`is|is_not|is_before|is_after|is_on_or_before|is_on_or_after` with `text`, `is_between` with
`range`, or `is_relative_to_today` with `relative`; select, multi-select, and relation fields
accept `is|is_not|contains|does_not_contain` with `list`. Every field accepts
`is_empty|is_not_empty` with `empty:true`. Priority is a select field, not a numeric field;
no current ToDo field accepts `greater_than|less_than`.

Workspace fields are scope-specific: area has `title,status,tags,note`; project adds
`area,due`; goal has `title,status,tags,horizon,scheduled,parent,note`; routine has
`title,status,tags,area,project,recurrence_rule,materialization_policy,priority,description,note`;
task has `title,status,tags,area,project,routine,scheduled,due,priority,description,note`; and
event has `title,status,tags,area,project,scheduled,due,priority,location,participants,commitment_type,description,note`.
Linked tables use their child Workspace fields. Planner goal fields are
`title,status,tags,horizon,scheduled,due,parent,note`; Planner work fields are
`title,status,tags,area,project,routine,scheduled,due,priority,recurrence_rule,materialization_policy,location,participants,commitment_type,description,note`.
Every corresponding sort field is allowed, plus `updated`.

Workspace groups are `none,tag,status`, plus `area` for project/routine/task/event, `project`
for routine/task/event, and `routine` for task. Linked tables use their child groups. Planner
goal groups are `none,tag,status`; Planner work groups are
`none,month,week,day,area,project,routine,tag,item_type,status`. Group keys in
`manual_order` and `hidden_group_keys` are bounded saved-view keys; `hide_empty` suppresses
empty relation/date groups.

The page response is exactly `{"items":[...],"next_offset":50|null}`. Each occurrence has
`key`, nullable `group_key`, nullable `group_label`, and `record`. `key` is deterministic for
the logical record and group occurrence. The full display record contains `id`, `type`,
`title`, `status`, `tags`, relation IDs, description/note/outcome/definition fields, recurrence
and scheduling fields, timestamps, and `metadata_` (`location`, `participants`, and
`commitment_type`). Enum values use the snake-case forms shown above.

`GET /table/lookups?scope=...` accepts the same scope strings and returns
`{"items":[{"id":"...","type":"task","title":"...","tags":["..."]}]}`. Results contain
only non-terminal records relevant to the displayed and filter/group fields. Area returns
`area`; project returns `area,project`; goal and Planner goal scopes return `goal`; routine
returns `area,project,routine`; task returns `area,goal,project,routine,task`; event returns
`area,event,project`; linked scopes use their child set; Planner work scopes return
`area,event,project,routine,task`. Stored tag labels keep their trimmed casing and deduplicate
only exact matches. Lookups contain no note, description, full record, or audit data.
Optional `item_id` excludes the current item and narrows Goal parent choices using the
same nesting policy as mutations. Optional `horizon=week|month|year` uses a proposed Goal
horizon; it applies only to Goal scopes. Goal parents must be non-terminal and strictly
coarser, without a prospective parent cycle. A supplied item must match the workspace or
linked child type.

## Ledger routes

All routes below use prefix `/api/v1/ledger`.

| Resource | Routes |
| --- | --- |
| Entries | `GET/POST /entries`, `GET/PATCH /entries/:id`, `POST /entries/:id/archive`, `POST /entries/:id/restore` |
| Transfers | `POST /transfers`, `GET/PATCH /transfers/:id` |
| Currencies | `GET/POST /currencies`, `PATCH /currencies/:id` |
| Account categories | `GET/POST /account-categories`, `PATCH/DELETE /account-categories/:id`, `GET /account-categories/:id/purge` |
| Accounts | `GET/POST /accounts`, `PATCH /accounts/:id`, `GET /accounts/:id/balance` |
| Transaction categories | `GET/POST /transaction-categories`, `PATCH /transaction-categories/:id` |
| Table views | `POST /table/query`, `POST /table/groups`, `GET /table/lookups?scope=<scope>` |
| Reads | `GET /account-balances`, `/audit/:record_type/:record_id`, `/reports/summary`, `/reports/categories`, `/reports/compare`, `/reports/trend` |

JSON bodies deny unknown fields and are limited to 128 KiB. List pagination defaults to
offset `0`, limit `100`; limits are bounded. Reports accept `from`+`to`; comparison and trend reads use the UI period contract. Comparison derives the preceding equal-length period; trend granularity is chosen by the service.

Account objects include `purpose`: optional free text describing what the account is used
for, or `null`. `POST /accounts` accepts an optional `purpose`; `PATCH /accounts/:id` keeps it
when omitted and clears it for `null` or blank text. The service trims it and rejects more
than 500 characters with `validation_error` on field `purpose`. The `ledger.accounts` table
scope supports `purpose` as a text filter and sort field.

`GET /accounts/:id/balance` returns the same account, currency precision, and current
balance fields as one `/account-balances` item. It reads only the active account identified
by UUID, including when names repeat. A missing or inactive account returns `404`.

Only account-category purge `GET` returns a confirmation preview. Its `DELETE`
requires `{"confirmation":"<confirmation-id>"}` matching the preview; audit events survive.
Only entries expose archive/restore. Currency, account-category, account, and transaction
category lifecycle uses the `active` field on update.

### Ledger table views

`POST /table/query` reads one page from `ledger.transactions`, `ledger.accounts`, or
`ledger.categories`. The default and maximum `limit` are `50`; `offset` defaults to `0`.
Filters, group visibility and ordering, and user sorts apply to the complete active dataset
before paging. Existing Ledger list routes and their response shapes are unchanged.

```json
{
  "scope": "ledger.transactions",
  "offset": 0,
  "limit": 50,
  "filter_mode": "and",
  "filters": [{"field":"content","operator":"contains","value":{"text":"lunch"}}],
  "sorts": [{"field":"date","direction":"desc"}],
  "group_by": "month",
  "group_settings": {
    "sort": "alphabetical",
    "hide_empty": true,
    "manual_order": [],
    "hidden_group_keys": []
  },
  "context": {"reference_date":"2026-08-21"}
}
```

`context.reference_date` is an optional caller-local `YYYY-MM-DD` date and is required when
an `is_relative_to_today` date filter is present. Filter values use exactly one of `text`,
`list`, `range` (`start` and `end`), `relative` (`amount` and `unit`), or `empty:true`.
Unknown fields are rejected at every request-object level. The response is
`{"items":[{"key":"...","group_key":null,"group_label":null,"record":{}}],"next_offset":50}`;
`next_offset` is `null` on the final page.
Transaction records include `amount_minor`, `currency_code`, and the currency's validated
`decimal_places`, so clients can format minor units without loading the currency list.

With `group_settings.sort:"manual"` and an empty manual order, Month, Week and Day
transaction groups follow the leading Date sort direction. Explicit alphabetical,
reverse-alphabetical and nonempty manual group orders keep their selected order.

`GET /table/lookups` accepts the same three scope values. Transaction lookups return compact
active `accounts`, `categories`, and `currencies`; account lookups return `account_types` and
`currencies`; category lookups return `categories`. Every option contains only `id` and
`label`.

### Ledger reports

`POST /table/analysis` accepts the same validated body as `/table/query` with scope
`ledger.transactions`. It aggregates all matching active logical transactions, ignoring
`offset`, `limit` and sort order. Hidden groups are honored; transfers visible under two
accounts count once. The response is `{"buckets":[...]}`; an empty match returns an empty
array. Each bucket contains `currency_id`, `currency_code`, `decimal_places`, `month`
(`YYYY-MM`), `kind`, `category_id`, `category_label`, `count` and `total_minor`. Buckets
group by currency, month, transaction kind and category; amounts remain integer minor
units. Transfers are separate from income and spending. Unsupported scopes return 400.

In Transactions, **Analyze** opens statistics and charts for the active view. Filters and
hidden group changes refresh the analysis; saved table views retain these conditions.
Currencies are analyzed separately. Monthly average spending divides spending by the
calendar-month span from the first to last matching transaction, including empty months
between them. Months outside that matched span are excluded even if a date filter allows
them. Monthly values are available in an accessible table alongside the graph.

`GET /reports/compare` accepts either the legacy explicit four-date selector or a period
selector:

| Selector | Query | Comparison period |
| --- | --- | --- |
| Explicit ranges | `current_from`, `current_to`, `previous_from`, `previous_to` | Explicitly supplied current and previous ranges |
| Current month | `period=current_month` | Current calendar month vs. the preceding calendar month |
| Previous month | `period=previous_month` | Previous calendar month vs. the calendar month before it |
| Current year | `period=current_year` | Current calendar year vs. the preceding calendar year |
| Custom | `period=custom&from=YYYY-MM-DD&to=YYYY-MM-DD` | The immediately preceding range of equal inclusive length |

The three presets use the configured local date to select calendar periods. `custom` requires
both `from` and `to`; its preceding range has the same inclusive number of days and ends the
day before the custom range. The response retains `current` and `previous` summaries and
also returns aligned `currencies` rows. Each currency remains separate: minor units from
different currencies are never combined or converted, and a currency missing from one side
has zero totals on that side. Summary and comparison currency rows include `decimal_places`
so clients can format integer minor units correctly even when a referenced currency is inactive.

`GET /reports/trend` requires `from` and `to` and accepts optional
`granularity=auto|daily|weekly|monthly`. Ranges are inclusive. Series are partitioned by
currency; each currency with activity receives zero-filled points for missing buckets. Daily,
weekly (Monday-based), and monthly (calendar-month) buckets are clipped to the requested range. Archived
entries are excluded. With no activity, `currencies` is an empty array. A trend request may
produce at most 366 buckets; larger requests return the standard validation error.

Report dates in JSON retain Raven's established `[year, ordinal]` representation for ranges
and trend-point `start`/`end` values; they are not ISO date strings.

## Health routes

All routes below use prefix `/api/v1/health`.

| Resource | Routes |
| --- | --- |
| Diet | `GET/POST /diet`, `GET/PATCH /diet/:id`, lifecycle `POST /diet/:id/archive|restore` |
| Saved diet image | `GET /diet/:id/image` (authenticated, `Cache-Control: no-store`) |
| Record inspector | `GET /records?offset=0&limit=100` returns `{items}` including archived and legacy records |
| Diet image upload | `POST /diet/with-image` and `PATCH /diet/:id/with-image` with raw image bytes |
| Health events | `GET/POST /events`, `GET/PATCH /events/:id`, lifecycle `POST /events/:id/archive|restore` |
| Metrics | `POST /metrics/daily` |
| Table pages | `POST /table/query`, `POST /table/groups`, `GET /table/lookups?scope=...` |
| Reads | `GET /reports`, `/audit/:record_type/:record_id` |

`GET /events` accepts `offset`, `limit`, `category`, `metric_key`, and
`daily_only=true|false`. `daily_only=true` returns only active events created through the
daily-upsert workflow; ordinary metric events are excluded.

`POST /metrics/daily` atomically saves one local date. The body contains 1 through 366
combined `metrics` and `archives` operations. `archives` defaults to `[]`, and the existing
metrics-only body remains valid. Each operation may include `expected_updated_at` for
optimistic concurrency:

```json
{
  "metrics": [{
    "occurred_at": "2026-08-20T09:00:00+09:00",
    "details": {"kind": "weight", "value": 68.2, "unit": "kg"},
    "expected_updated_at": "2026-08-20T01:00:00Z"
  }],
  "archives": [{
    "id": "00000000-0000-4000-8000-000000000001",
    "expected_updated_at": "2026-08-20T01:00:00Z"
  }]
}
```

All operations must target the same UTC+09:00 calendar date. Existing values require `expected_updated_at`. The service rejects stale versions,
ordinary or inactive archive targets, duplicate identities, and an identity present in both
arrays. Any validation, conflict, audit, or storage failure rolls back the entire request.
The response `items` contains the created or updated active events; archived events are not
included.

### Health table pages

`POST /table/query` serves the exact scopes `health.diet`, `health.bowel`,
`health.medication`, and `health.metrics`. The strict JSON body contains `scope`, `offset`,
`limit`, `filter_mode`, `filters`, `sorts`, `group_by`, `group_settings`, and `context`.
`limit` defaults to 50 and may not exceed 50. `context.reference_date`, when present, is a
local calendar date in `YYYY-MM-DD` form and is required by `is_relative_to_today` filters.

Filter values use one of the strict envelopes `{"text":"..."}`, `{"list":["..."]}`,
`{"range":{"start":"YYYY-MM-DD","end":"YYYY-MM-DD"}}`,
`{"relative":{"amount":"1","unit":"day|week|month"}}`, or `{"empty":true}`.
Sort rules contain `field` and `direction` (`asc` or `desc`). `group_settings` contains
`sort` (`manual`, `alphabetical`, or `reverse_alphabetical`), `hide_empty`, `manual_order`,
and `hidden_group_keys`. Fields are validated against the selected scope. Filtering,
grouping, hidden-group removal, and sorting apply to the complete active dataset before the
requested offset page is selected.

The response has the following envelope; `next_offset` is `null` after the final page:

```json
{
  "items": [{
    "key": "8:untagged:record-id",
    "group_key": "untagged",
    "group_label": "Untagged",
    "record": {"kind": "diet", "id": "record-id"}
  }],
  "next_offset": 50
}
```

Every row has `key`, nullable `group_key`, nullable `group_label`, and `record`. `key`
identifies a displayed occurrence, including separate tag-group occurrences. Records use
these exact snake-case fields:

| `kind` | Record fields |
| --- | --- |
| `diet` | `kind`, `id`, `entry`, `date`, `meal_label`, `food`, `tags`, `has_photo`, `note` |
| `bowel` | `kind`, `id`, `event`, `date`, `bristol_scale`, `blood_visible`, `blood_label`, `note` |
| `medication` | `kind`, `id`, `event`, `date`, `medication_name`, `dose`, `unit`, `unit_label`, `note` |
| `metrics` | `kind`, `id`, `date`, `events`, `weight`, `sleep`, `crp`, `calprotectin`, `condition`, `note`, `created_at`, `updated_at` |

`date` is an ISO `YYYY-MM-DD` local calendar date. A Metrics record combines all active
fixed-metric events for that local date; missing metric columns are `null`.

`GET /table/lookups?scope=...` returns compact `{id,label}` arrays only. Diet exposes active
normalized tags plus fixed meal and photo choices; Bowel exposes Bristol-scale and blood
visibility choices; Medication exposes unit choices; Metrics exposes its fixed metric fields.
The existing `/diet` and `/events` list response shapes are unchanged.

### Health reports

`GET /reports` requires exact local calendar dates `from` and `to` in `YYYY-MM-DD` format:

```bash
curl 'http://127.0.0.1:3002/api/v1/health/reports?from=2026-07-22&to=2026-08-20' \
  -H "Authorization: Bearer $RAVEN_API_TOKEN"
```

The range is inclusive and may contain at most 366 days. The response also includes the
immediately preceding period of equal inclusive length. Only active Diet and Health records
contribute to reports; archived records are excluded.

The five fixed daily metrics are body weight, sleep duration, CRP, fecal calprotectin, and
overall condition. Each summary returns the latest reading in the selected range as `current`
and that reading's immediate predecessor as `previous`; series contain the selected-range
readings. A missing count, average, or metric reading is `null`, not zero.

Bowel points and medication and Diet-tag frequencies cover the selected range. Diet-tag bowel
response rows include every tag plus `positive_meals`, `eligible_meals`, and `rate`. A response
uses bowel events in the interval `(meal, meal + 24 hours]`; a meal whose full response window
has not elapsed is excluded from both numerator and denominator. Historical ranges therefore
read through the selected end plus 24 hours so complete boundary responses remain visible.

`diet_tag_bristol_comparisons` contains one row per recorded tag with `with_tag` and
`without_tag` meal groups. Both groups include `eligible_meals` (completed 24-hour windows),
`observed_meals` (eligible meals with any bowel record), `pending_meals` (incomplete windows),
and `bristol_meals` (seven meal counts ordered by Bristol 1 through 7). Each score counts
at most once per meal; different scores may count for the same meal. Meals without the tag,
including untagged meals, form the comparison group. Only selected-period meals contribute;
their bowel observations use the same `(meal, meal + 24 hours]` interval.

The Reports heatmap displays `100 * (with_score / with_observed - without_score /
without_observed)` in percentage points. Meals without bowel records are excluded from both
percentage denominators, not classified as normal. Cells are gray when either group has fewer
than five observed meals, including tags present on every meal. This display threshold does
not establish statistical significance. Cells show a compact signed difference or a dash for
insufficient data. Selecting a cell reveals raw counts, percentages, and unrecorded/pending
meal counts below the heatmap. The minimum meal requirement stays visible above the table;
method details are collapsed under About this chart. Dashboard and Reports heatmaps scroll
within a 400px height with Bristol column headings fixed at the top. Green indicates
a higher score frequency with the tag, amber a lower frequency, without health judgments.
Missing food tags, shared foods, and overlapping observation windows limit interpretation;
this is an unadjusted descriptive comparison, not a causal estimate or correlation coefficient.

The response includes this exact interpretation warning:

```text
Observed associations only; they do not establish causation.
```

JSON bodies are limited to 128 KiB. The Diet image routes are not multipart:

- Body: raw JPEG, PNG, or WebP bytes, at most 10 MiB
- `Content-Type`: exactly `image/jpeg`, `image/png`, or `image/webp`
- `X-Raven-Diet-Metadata`: required strict, HTTP-header-safe ASCII JSON
  metadata, at most 8 KiB; escape non-ASCII text in the JSON header value

The metadata object is:

```json
{
  "occurred_at": "2026-07-31T12:00:00+09:00",
  "meal_type": "lunch",
  "food_name": "Rice bowl",
  "note": null,
  "tags": ["rice", "vegetables"]
}
```

`note` is optional, `tags` defaults to `[]`, and actor is assigned by the adapter. Unknown
metadata fields are rejected. Declared content type must agree with detected image bytes.
The same limits, MIME validation, and safe API errors apply to
`PATCH /diet/:id/with-image`. Its metadata accepts the optional Diet update fields plus
`expected_updated_at` for optimistic concurrency. The new
image and record fields are committed by one service mutation. `remove_image:true` is
rejected because this route replaces the image.

JSON `PATCH /diet/:id` accepts the same update fields. `remove_image` defaults to `false`,
which preserves the current image; `remove_image:true` removes it. Record and media changes
commit atomically as one service mutation.

```bash
curl -X POST http://127.0.0.1:3002/api/v1/health/diet/with-image \
  -H "Authorization: Bearer $RAVEN_API_TOKEN" \
  -H "Content-Type: image/jpeg" \
  -H 'X-Raven-Diet-Metadata: {"occurred_at":"2026-07-31T12:00:00+09:00","meal_type":"lunch","food_name":"Rice bowl","tags":["rice"]}' \
  --data-binary @meal.jpg
```

Generic event creation accepts bowel and medication only. Daily metrics use canonical
weight, sleep, CRP, fecal calprotectin, and overall-condition keys. Names and units are
service policy. Generic updates cannot change metric identity or date. Archive and
restore accept optimistic timestamps. Public Health purge routes are absent.

A committed media cleanup failure returns `cleanup_pending`, `committed: true`, and a
safe UUID `record_id` when available. Refresh the saved record; do not repeat creation.
Domain reads open existing stores read-only and do not create or initialize data homes.
A Ledger read first upgrades an initialized store with an older supported schema.

Legacy stored workspace preferences remain readable through the canonical key.

## System version and update

These routes exist only on the `raven ui` listener, not on standalone `raven api`. They use
the Raven session cookie like other `/api/v1` routes and work from both the local origin and
the configured `RAVEN_UI_PUBLIC_ORIGIN`.

`GET /api/v1/system/version[?refresh=1]` returns:

```json
{
  "current_version": "x.y.z",
  "ui_version": "x.y.z",
  "latest_version": "x.y.w",
  "update_available": true,
  "update_supported": true,
  "checked_at": "2026-11-19T01:00:00Z",
  "check_error": null,
  "release_url": "https://github.com/shingyusik/oracle-todo/releases/tag/vx.y.w"
}
```

- `current_version` is `RAVEN_BUNDLE_VERSION` when set, otherwise the compile-time
  `RAVEN_RELEASE_VERSION` (`<crate version>-dev` for builds without it). `ui_version` is
  `RAVEN_UI_VERSION` or `null`.
- `update_supported` is true only when `RAVEN_UPDATE_SUPERVISOR=1`, which the npm wrapper sets.
- `latest_version` comes from GitHub `repos/shingyusik/oracle-todo/releases/latest`
  (User-Agent `raven`, optional `Authorization: Bearer` from `RAVEN_GITHUB_TOKEN`, 5 s timeout,
  ETag revalidation). The result is cached for 6 hours; `refresh=1` forces a re-check at most
  once per minute. `checked_at` is RFC 3339 or `null`; `latest_version` and `release_url` may
  be `null`.
- `update_available` is true only when `latest_version` is semver-greater than
  `current_version` and the release has `raven-<v>-<host target>.tar.gz` (or `.zip`),
  `raven-ui-<v>.tar.gz`, and `SHA256SUMS`. A version at or below the installed one is never
  offered.
- A failed check sets `check_error` to `"unavailable"`.

`POST /api/v1/system/update` starts a supervised update:

```http
POST /api/v1/system/update
Origin: <exact UI origin>
X-Raven-Update: 1
Content-Type: application/json

{"target_version":"x.y.w"}
```

The exact `Origin` is required even on the local origin, together with `X-Raven-Update: 1` and
the session cookie. Only one update runs at a time.

| Status | Code / body | Meaning |
| --- | --- | --- |
| `202` | `{"status":"restarting","target_version":"x.y.w"}` | Accepted; the server exits with code `75` about 300 ms later |
| `403` | — | Missing or mismatched `Origin` or `X-Raven-Update` |
| `409` | `update_in_progress` | Another update is already running |
| `422` | `update_not_available` | `target_version` is not the cached newer latest release |
| `501` | `update_unsupported` | Not running under the npm wrapper supervisor |

The request is logged as `ui_update_requested` with versions only. Exit code `75` tells the npm
wrapper to update the bundle (only to a newer version than installed), restart the launchd
labels listed in `RAVEN_UPDATE_RESTART_LABELS`, and relaunch `raven ui` with the new UI path.
A failed update is logged and the old version is relaunched. The wrapper writes each attempt to
`<cacheRoot>/update-status.json` (`at`, `from`, `to`, `ok`, `error`).

## Maintenance retention

These routes control the [retention purge](../architecture/data-model.md#retention-purge).
They exist on both the `raven ui` listener (session cookie) and standalone `raven api`
(bearer token), never on MCP. Successful responses carry `Cache-Control: no-store`.
Unreadable settings or state return `500 internal_error`.

| Method | Route | Behavior |
| --- | --- | --- |
| `GET` | `/api/v1/maintenance/retention` | Settings, scheduler status, and last run |
| `PUT` | `/api/v1/maintenance/retention` | Update settings; returns the `GET` document |
| `GET` | `/api/v1/maintenance/retention/preview[?limit=1..200]` | Read-only plan of what a run would delete |
| `POST` | `/api/v1/maintenance/retention/run` | Back up, then purge now |

`GET /api/v1/maintenance/retention`:

```json
{
  "settings": {"enabled": true, "retention_days": 30, "backup_keep": 3},
  "env_override": null,
  "schedule": {"interval_hours": 24, "scheduler_active": true, "next_run_at": "2026-11-20T00:05:00Z"},
  "last_run": {
    "run_id": "3f0c2a8e-5b1d-4c7a-9e2f-6a1b0c9d8e7f",
    "trigger": "scheduled",
    "started_at": "2026-11-19T00:05:00Z",
    "finished_at": "2026-11-19T00:05:02Z",
    "outcome": "ok",
    "domains": {
      "todo": {"status": "ok", "purged": {"todo_item": 12}, "skipped": {"referenced": 1}},
      "ledger": {"status": "nothing_due", "purged": {}, "skipped": {}},
      "health": {"status": "ok", "purged": {"health_diet": 3, "health_media": 2}, "skipped": {}}
    },
    "backup": {"name": "20261119T000500Z"},
    "media_cleanup_pending": 0
  }
}
```

- `env_override` is `"disabled"` when the process started with `RAVEN_RETENTION=off`, which
  stops only the scheduler. The UI then disables its controls and **Run now**; API and CLI
  runs remain possible.
- `scheduler_active` is true only in a process whose scheduler is running. The scheduler
  checks 5 minutes after start and then hourly, and runs when `enabled` is true and at least
  24 hours have passed since the last run finished. `next_run_at` is the first such check, or
  `null` when no scheduled run will happen.
- `last_run` is `null` before the first run. `trigger` is `scheduled`, `api`, or `cli`.
  `outcome` is `ok`, `partial` (some domains failed), `failed`, `nothing_due` (no backup was
  taken), or `insufficient_disk` (nothing deleted). Domain `status` is `ok`, `failed`,
  `nothing_due` (also for an uninitialized store), or `unavailable`. `purged` counts by kind;
  `skipped` counts by reason, summing plan-time and apply-time skips. Zero counts are omitted.
  `backup` is `null` when no backup was created.

`PUT /api/v1/maintenance/retention` accepts `{"enabled":true,"retention_days":30,"backup_keep":3}`.
`enabled` and `retention_days` (`7..=3650`) are required, `backup_keep` (`1..=30`) is optional,
and unknown fields are rejected with `400 validation_error`.

`GET /api/v1/maintenance/retention/preview` (default `limit=50`; any other query parameter or
out-of-range value is `400 validation_error` on `limit`) never writes or creates stores:

```json
{
  "cutoff": "2026-10-20T00:00:00Z",
  "retention_days": 30,
  "domains": {
    "todo": {
      "status": "ok",
      "counts": {"todo_item": 12},
      "skipped": {"routine_anchor": 1},
      "items": [{"kind": "todo_item", "id": "...", "label": "...", "archived_at": "2026-09-01T00:00:00Z"}],
      "truncated": false
    }
  }
}
```

Domain `status` is `ok`, `unavailable`, or `not_initialized`. `items` lists at most `limit`
candidates per domain, and `truncated` reports whether more exist.

`POST /api/v1/maintenance/retention/run` takes no body and requires exactly one `Origin` and
`X-Raven-Maintenance: 1`. On `raven ui` the Origin must equal the served UI origin (local or
`RAVEN_UI_PUBLIC_ORIGIN`) and the session cookie is required. On bearer `raven api` the Origin
must equal `http://<Host>` from the request's single `Host` header, for example:

```bash
curl -X POST -H "Authorization: Bearer $RAVEN_API_TOKEN" \
  -H 'Origin: http://127.0.0.1:3002' -H 'X-Raven-Maintenance: 1' \
  http://127.0.0.1:3002/api/v1/maintenance/retention/run
```

A manual run ignores the schedule, `enabled`, and `RAVEN_RETENTION`.

| Status | Body / code | Meaning |
| --- | --- | --- |
| `200` | `{"last_run":{...},"skipped":null}` | Run recorded; inspect `last_run.outcome` |
| `200` | `{"last_run":<previous or null>,"skipped":"clock_regressed"}` | System clock is earlier than the last run's finish; nothing ran |
| `403` | `forbidden` | Missing or mismatched `Origin` or `X-Raven-Maintenance` |
| `409` | `retention_in_progress` | Another run holds `maintenance/retention.lock` |

## Google Calendar integration

These routes control [Google Calendar sync](../architecture/data-model.md#google-calendar-sync).
Base path: `/api/v1/integrations/google-calendar`. They exist on the `raven ui` listener
(session cookie) and on standalone `raven api` (bearer token), except the connect routes,
which are UI-only. They are never exposed via MCP. Responses carry `Cache-Control: no-store`.
Error bodies never contain Google URLs, response bodies, tokens, authorization codes, `state`
values, client secrets, event titles, or email addresses.

| Method | Route | Behavior |
| --- | --- | --- |
| `GET` | `/api/v1/integrations/google-calendar` | Status, settings, schedule, and last sync |
| `PUT` | `/api/v1/integrations/google-calendar` | Update settings; returns the status document |
| `GET` | `/api/v1/integrations/google-calendar/calendars` | Writable calendars of the connected account |
| `POST` | `/api/v1/integrations/google-calendar/calendar` | Select an existing calendar or create a dedicated one |
| `GET` | `/api/v1/integrations/google-calendar/preview` | Read-only counts of what the next sync would do |
| `POST` | `/api/v1/integrations/google-calendar/sync` | Sync now (also confirms the first sync) |
| `POST` | `/api/v1/integrations/google-calendar/disconnect` | Revoke the grant and delete the token |
| `POST` | `/api/v1/integrations/google-calendar/connect` | UI only: start OAuth |
| `POST` | `/api/v1/integrations/google-calendar/connect/complete` | UI only: finish OAuth from a pasted redirect URL |
| `GET` | `/__raven/google-calendar/callback` | UI only, unauthenticated: OAuth loopback redirect target |

`GET /api/v1/integrations/google-calendar`:

```json
{
  "configured": true,
  "connection": "connected",
  "scopes": [
    "https://www.googleapis.com/auth/calendar.events",
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
    "https://www.googleapis.com/auth/calendar.app.created"
  ],
  "calendar": {"id": "…@group.calendar.google.com", "summary": "Raven", "time_zone": null, "primary": false},
  "settings": {
    "enabled": true, "calendar_id": "…@group.calendar.google.com", "calendar_summary": "Raven",
    "time_zone": "Asia/Seoul", "poll_interval_secs": 120, "default_duration_minutes": 60,
    "sync_note": true, "push_since": "2026-11-13"
  },
  "env_override": null,
  "schedule": {"scheduler_active": true, "next_run_at": "2026-11-20T01:02:00Z"},
  "first_sync_pending": false,
  "last_sync": {
    "run_id": "3f0c2a8e-5b1d-4c7a-9e2f-6a1b0c9d8e7f",
    "trigger": "scheduled",
    "started_at": "2026-11-20T01:00:00Z",
    "finished_at": "2026-11-20T01:00:01Z",
    "outcome": "ok",
    "counts": {
      "google_created": 1, "google_updated": 0, "google_deleted": 0,
      "raven_created": 0, "raven_updated": 2, "raven_archived": 0,
      "conflicts": 0, "skipped_recurring": 3, "skipped_terminal": 0, "failed": 0
    },
    "error_kind": null
  },
  "links": {"total": 42, "error": 0}
}
```

- `configured` is true when an OAuth client is available (`oauth-client.json` or
  `RAVEN_GOOGLE_OAUTH_CLIENT_FILE`). `connection` is `disconnected`, `connected`, or
  `reauth_required` (Google rejected the refresh token; reconnect). `calendar` is `null` until
  one is selected; its `time_zone` is always `null` (Raven does not store the calendar's zone;
  `GET /calendars` shows it) and `primary` is true only for the literal id `primary`.
  `settings` mirrors `settings.json`: `time_zone` is the zone written with synced times and
  `push_since` the first-sync window start (`YYYY-MM-DD`, set when the first sync completes).
  `first_sync_pending` is true while a calendar is selected and the first sync is not
  confirmed. `scopes` come from `token.json` (`[]` when disconnected).
- `env_override` is `"disabled"` when the process started with `RAVEN_GOOGLE_CALENDAR=off`. That
  stops only the scheduler; manual syncs through the UI, API, and CLI still work.
- `scheduler_active` is true only in a process whose scheduler is running; `next_run_at` is
  `null` when no scheduled sync will happen.
- `last_sync` is `null` before the first sync. `trigger` is `scheduled`, `api`, or `cli`.
  `outcome` is `ok`, `partial` (some events failed), `failed`, `guard_tripped` (deletions held
  back by the mass-change guard), `reauth_required`, or `nothing_to_do`. `error_kind` is a
  short kind such as `network` or `rate_limited`, never a message.

`PUT /api/v1/integrations/google-calendar` accepts
`{"enabled":true,"sync_note":true,"poll_interval_secs":120,"default_duration_minutes":60}`;
every field is optional and omitted fields keep their value. It returns the status document.
`poll_interval_secs` is `60..=3600` and `default_duration_minutes` `1..=1440`; unknown fields or
out-of-range values return `400 validation_error`. The calendar and time zone are not set here.

`GET /api/v1/integrations/google-calendar/calendars` lists the calendars the account can write
to (`accessRole` `writer` or `owner`):

```json
{"calendars": [{"id": "primary@example.com", "summary": "Personal", "primary": true, "access_role": "owner", "time_zone": "Asia/Seoul"}]}
```

`POST /api/v1/integrations/google-calendar/calendar` takes either `{"select":"<calendar id>"}`
or `{"create":{"summary":"Raven"}}` (exactly one) and returns the status document. Select
accepts only a writable calendar of the connected account (else `400 validation_error` on
`select`); create makes a new secondary calendar in `settings.time_zone` (summary 1..255
characters). Choosing a different calendar than the current one unlinks every link of the old
calendar (its events stay in Google), clears its sync token and `push_since`, and makes the
first sync pending again.

`GET /api/v1/integrations/google-calendar/preview` writes nothing to Raven or Google (no
lock, and no `sync.sqlite` is created) and returns
`{"counts":{...},"guard_tripped":false,"first_sync":true}` with the same count keys as
`last_sync.counts`; `guard_tripped` tells whether the mass-change guard would hold deletions
back.

`POST /api/v1/integrations/google-calendar/sync` accepts
`{"dry_run":false,"allow_mass_delete":false}` (both optional; an empty body equals `{}`) and
returns `{"dry_run":false,"last_sync":{...}}` with the recorded run. A dry run returns the
planned counts in the same shape (`"dry_run":true`) without recording it. It ignores
`enabled`, the poll interval, and `RAVEN_GOOGLE_CALENDAR=off`. When `first_sync_pending` is
true, a non-dry run is the **Start syncing** confirmation: the first run that finishes `ok`,
`partial`, or `nothing_to_do` sets `first_sync_completed_at` and `push_since`. The UI then sends
`PUT {"enabled":true}` so the scheduler takes over. Set `allow_mass_delete` only after checking
why a previous run reported `guard_tripped`.

`POST /api/v1/integrations/google-calendar/disconnect` accepts `{"forget_links":false}` and
returns the status document. It revokes the Google grant (best effort), deletes `token.json`,
and keeps settings and links; `forget_links: true` also deletes `sync.sqlite` and makes the
first sync pending again. Google events and calendars are never deleted.

### Connecting Google Calendar (UI only)

`POST /api/v1/integrations/google-calendar/connect` returns
`{"authorization_url":"https://accounts.google.com/…","expires_at":"…"}`. The URL uses PKCE and
a single-use `state` valid for 10 minutes (kept in memory of that `raven ui` process), and
redirects to `http://127.0.0.1:<UI port>/__raven/google-calendar/callback` — the actual
listener port (`3001` for the usual service). The callback needs no session (the `state`
authenticates it), stores the refresh token, and returns a no-store, `Referrer-Policy:
no-referrer` HTML page linking to `/?google_calendar=connected` (`200`) or
`/?google_calendar=error` (`400`); the UI opens the Google Calendar dialog for that parameter
and removes it from the address bar.

The callback only reaches Raven from the Mac running it. From another device (for example the
Cloudflare Access origin), sign in, copy the address of the page that fails to load, and send
it to `POST /api/v1/integrations/google-calendar/connect/complete` as
`{"redirect_url":"http://127.0.0.1:3001/__raven/google-calendar/callback?..."}`. It returns the
status document; an unknown, expired, or reused `state` returns `400 validation_error` on
`state`, and a redirect carrying `error=` (consent denied) or no `code` on `code`.

## Linear integration

These routes control [Linear one-way sync](../architecture/decisions/adr-0008-linear-sync.md).
Base path: `/api/v1/integrations/linear`. They exist on the `raven ui` listener (session
cookie) and on standalone `raven api` (bearer token), except the connect and callback routes,
which are UI-only. **They are never exposed via MCP.** All responses carry
`Cache-Control: no-store`. Error bodies never contain Linear URLs, response bodies, tokens,
authorization codes, `state` values, client secrets, issue/project titles, or email addresses.

| Method | Route | Behavior |
| --- | --- | --- |
| `GET` | `/api/v1/integrations/linear` | Status, workspace account, settings, schedule, and last sync |
| `PUT` | `/api/v1/integrations/linear` | Update settings; returns the status document |
| `GET` | `/api/v1/integrations/linear/workspace` | Accessible Linear teams and projects for scope selection |
| `GET` | `/api/v1/integrations/linear/preview` | Read-only counts of what the next sync would do |
| `POST` | `/api/v1/integrations/linear/sync` | Sync now (also confirms the first sync) |
| `POST` | `/api/v1/integrations/linear/disconnect` | Revoke the grant and delete `token.json` |
| `POST` | `/api/v1/integrations/linear/connect` | UI only: start OAuth (PKCE + `state`) |
| `POST` | `/api/v1/integrations/linear/connect/complete` | UI only: finish OAuth from a pasted redirect URL |
| `GET` | `/__raven/linear/callback` | UI only, unauthenticated: OAuth loopback redirect target |

`GET /api/v1/integrations/linear`:

```json
{
  "configured": true,
  "connection": "connected",
  "account": {
    "workspace_name": "Acme",
    "workspace_url_key": "acme",
    "viewer_name": "Ada",
    "viewer_email": null
  },
  "settings": {
    "enabled": true,
    "poll_interval_secs": 300,
    "team_ids": ["team-uuid-1"],
    "assignee_filter": "me",
    "project_ids": [],
    "include_backlog": false,
    "include_triage": false,
    "include_completed_on_first_sync": false,
    "sync_description": true,
    "title_format": "identifier_prefix"
  },
  "env_override": null,
  "schedule": {"scheduler_active": true, "next_run_at": "2026-12-09T06:05:00Z"},
  "first_sync_pending": false,
  "last_sync": {
    "run_id": "3f0c2a8e-5b1d-4c7a-9e2f-6a1b0c9d8e7f",
    "trigger": "scheduled",
    "started_at": "2026-12-09T06:00:00Z",
    "finished_at": "2026-12-09T06:00:02Z",
    "outcome": "ok",
    "counts": {
      "projects_create": 1, "projects_update": 0, "projects_complete": 0, "projects_archive": 0,
      "tasks_create": 3, "tasks_update": 2, "tasks_complete": 1, "tasks_archive": 0,
      "failed": 0
    },
    "error_kind": null,
    "error_message": null
  },
  "links": {"projects": 4, "tasks": 19, "error": 0}
}
```

- `configured` is true when a valid OAuth client is available (`oauth-client.json` or
  `RAVEN_LINEAR_OAUTH_CLIENT_FILE`). `connection` is `disconnected`, `connected`, or
  `reauth_required` (Linear rejected the refresh token; reconnect). `account` is `null` when
  disconnected.
- `settings` mirrors `settings.json`: `poll_interval_secs` (`60..=3600`, default `300`),
  `team_ids`, `assignee_filter` (`"me"` or `"all"`), `project_ids` (empty means all projects in
  selected teams), `include_backlog`, `include_triage`, `include_completed_on_first_sync`,
  `sync_description`, and `title_format` (`"identifier_prefix"` for `[SHI-123] title`, or
  plain title mode).
- `env_override` is `"disabled"` when the process started with `RAVEN_LINEAR=off`, otherwise
  `null`. `first_sync_pending` is true while connected and before the first confirmed sync
  completes.
- Reading status never creates `integrations/linear/` or `sync.sqlite`.

`PUT /api/v1/integrations/linear` accepts a partial settings JSON body (any subset of the
fields in `settings` above), validates and saves `settings.json`, and returns the updated
status document.

`GET /api/v1/integrations/linear/workspace` returns `{"teams":[{"id","key","name"}],"projects":[{"id","name","state","team_ids"}]}`
for the connected Linear account.

`GET /api/v1/integrations/linear/preview` writes nothing to Raven or Linear (no sync lock and
no `sync.sqlite` created) and returns
`{"first_sync":true,"guard_tripped":false,"projects_create":…,"projects_update":…,"projects_complete":…,"projects_archive":…,"tasks_create":…,"tasks_update":…,"tasks_complete":…,"tasks_archive":…}`.
`guard_tripped` indicates whether the mass-archive guard would hold archives back.

`POST /api/v1/integrations/linear/sync` accepts
`{"dry_run":false,"allow_mass_archive":false}` (both optional; an empty body equals `{}`) and
returns the sync report (`dry_run`, `guard_tripped`, `outcome`, per-entity counts, `failed`,
`error_kind`, `error_message`, and `last_sync`). A dry run writes nothing and is not recorded.
Manual sync ignores `enabled`, `poll_interval_secs`, and `RAVEN_LINEAR=off`. When
`first_sync_pending` is true, a non-dry run confirms the first sync. Set
`allow_mass_archive: true` only after verifying why a previous pass reported `guard_tripped`.

`POST /api/v1/integrations/linear/disconnect` accepts `{"forget_links":false}` and returns the
status document. It revokes the Linear token (best effort), deletes `token.json`, and keeps
settings and links; `forget_links: true` also deletes `sync.sqlite` and makes the first sync
pending again. Linear projects and issues are never modified or deleted.

### Connecting Linear (UI only)

`POST /api/v1/integrations/linear/connect` returns
`{"authorization_url":"https://linear.app/oauth/authorize?…","expires_at":"…"}`. The URL uses
PKCE (S256), `scope=read`, `prompt=consent`, and a single-use `state` valid for 10 minutes
(kept in memory of that `raven ui` process). It redirects to
`http://127.0.0.1:<UI port>/__raven/linear/callback` (`3001` for the default service). The
callback needs no session cookie (the `state` authenticates it), exchanges the code for a
refresh token stored in `token.json`, and responds with `303 See Other` (`Cache-Control: no-store`,
`Referrer-Policy: no-referrer`, `Content-Security-Policy: default-src 'none'`) redirecting to
`/?linear=connected` or `/?linear=error`.

From another device (for example through Cloudflare Access), complete consent in Linear, copy
the full address of the loopback page that fails to load, and send it to
`POST /api/v1/integrations/linear/connect/complete` as
`{"redirect_url":"http://127.0.0.1:3001/__raven/linear/callback?..."}`. An unknown, expired, or
reused `state` returns `400 validation_error` on `state`; consent denial or missing `code`
returns `400 validation_error` on `code`.

### Integration request guard and errors

Every `POST` and `PUT` under `/api/v1/integrations/google-calendar` and
`/api/v1/integrations/linear` requires exactly one `Origin` header and `X-Raven-Integration: 1`,
with the same Origin rules as the [maintenance run](#maintenance-retention): the served UI origin
(local or `RAVEN_UI_PUBLIC_ORIGIN`) plus the session cookie on `raven ui`, and `http://<Host>` on
bearer `raven api`:

```bash
curl -X POST -H "Authorization: Bearer $RAVEN_API_TOKEN" \
  -H 'Origin: http://127.0.0.1:3002' -H 'X-Raven-Integration: 1' \
  -H 'Content-Type: application/json' -d '{"dry_run":true}' \
  http://127.0.0.1:3002/api/v1/integrations/google-calendar/sync

curl -X POST -H "Authorization: Bearer $RAVEN_API_TOKEN" \
  -H 'Origin: http://127.0.0.1:3002' -H 'X-Raven-Integration: 1' \
  -H 'Content-Type: application/json' -d '{"dry_run":true}' \
  http://127.0.0.1:3002/api/v1/integrations/linear/sync
```

| Status | Code | Meaning |
| --- | --- | --- |
| `400` | `validation_error` | Invalid body or field |
| `403` | `forbidden` | Missing or mismatched `Origin` or `X-Raven-Integration` |
| `409` | `google_calendar_not_configured` | No Google OAuth client; run `raven google-calendar client set` |
| `409` | `google_calendar_not_connected` | No Google account connected |
| `409` | `google_calendar_reauth_required` | Google rejected the refresh token; reconnect |
| `409` | `google_calendar_calendar_not_selected` | Choose a calendar first |
| `409` | `google_calendar_sync_in_progress` | Another Google Calendar sync holds `sync.lock`; retry later |
| `409` | `linear_not_configured` | No Linear OAuth client; run `raven linear client set` |
| `409` | `linear_not_connected` | No Linear account connected |
| `409` | `linear_reauth_required` | Linear rejected the refresh token; reconnect |
| `409` | `linear_no_teams_selected` | Select at least one team before syncing |
| `409` | `linear_sync_in_progress` | Another Linear sync holds `sync.lock`; retry later |
| `502` | `upstream_unavailable` | Google or Linear could not be reached or returned an error |
| `500` | `internal_error` | Unreadable integration settings, state, or store, or no ToDo store |

## UI static boundary

`raven ui` serves the startup snapshot of the static artifact. `/api`, `/__raven`, and
`/healthz` namespaces never use SPA fallback. Static files have bounded count, depth,
individual size, and total size; symlinks/reparse points are rejected during artifact load.

### Bounded data adapter reads

`GET /api/v1/todo/items/page` returns `{items,next}` with CLI list filters plus
`scope=list|archive|today`, `offset`, `limit`; today scope requires explicit `today`.
`POST /api/v1/todo/routines/materialize` accepts `{}` and sweeps active routines.
Single-routine materialization accepts optional `future_occurrences`; routine create/update
also accept that target.

`GET /api/v1/ledger/doctor` accepts `max_records`/`max_bytes` and returns read-only
diagnostics. `/api/v1/ledger/export` accepts the same budgets plus `include_archived`
and returns the service's structured snapshot. Master lists accept `query` before paging;
entry get accepts `include_archived=true`.

Health diet/event get accepts `include_archived=true`.
`GET /api/v1/health/events/page` accepts `metrics_only`
in addition to category/key/daily filters and returns `next_offset` (a final empty page
may occur). Existing defaults and version guards remain unchanged.

Every Ledger write (entry and transfer create/edit, archive/restore, master-data
create/update, account-category purge and its preview, active-currency precision lookup)
retries a busy transaction in the engine (whole transaction, 4 attempts, about 1.3 s worst
case) before reporting busy. Each retry emits a `ledger_busy_retry` warning and the final
give-up emits `ledger_busy_exhausted`, both under the `ledger_engine` target with the
`operation` name and attempt counts but no raw database error text. They follow the Raven
logging levels: stderr per `RAVEN_CONSOLE_LOG` and `logs/raven.log.jsonl` per
`RAVEN_FILE_LOG`; `--error-format json` disables tracing, so neither event is written.
Database-busy responses from
Ledger/Health retain HTTP 409 and the generic conflict code,
with `committed: false` and `retryable: true`. Ordinary conflicts do not carry that safe-retry
classification; internal/uncertain errors must not be treated as rolled back.

## Archived Linear records (2026-10-27)

Korean transcription of records from Linear issues archived on 2026-10-27. Each entry names its
source issue. Times are KST.

### Ledger Busy 재시도 계층 결정 (출처: Linear SHI-194·SHI-454, 2026-10-27 보관)

- 요약: 동시 쓰기 Busy 재시도를 엔진(ledger-engine) 계층에 두기로 결정.
- 사용자 결정(10/20 16:24 KST): "Busy 재시도는 엔진(ledger-engine) 계층에 넣는다. 한도와 백오프를 두고, 한도를 다 쓰면 호출자에게 명확한 오류를 돌려준다. 앱 화면과 MCP 경로 모두 엔진을 거치므로 한 곳에서 해결된다."
- 배경 사고: 커밋 45f8574f는 테스트만 완화했고 운영 코드에는 재시도가 없었음(품질 검토 10/17 지적). 재발 방지 기준: "운영 코드만 되돌리면 테스트가 다시 실패해야 한다."
- 완료: v0.4.35(`7cc1706`, PR oracle-todo#8). transfers 통합 테스트 17개 50회 반복 통과.
- 알려진 한계: 앱과 MCP를 실제로 동시에 띄운 사용자 경로는 미검증(엔진 테스트로만 확인). SHI-454로 넘긴 Low 빈틈 2건(거래 입력 경로 한도 초과 테스트, 재시도 로그·카운터)은 SHI-454 Done 처리됐지만 댓글에 구현 근거가 없음. (확인 필요: 두 빈틈의 구현 여부를 코드에서 확인)
- 유지 규칙: 같은 operation key 수렴, 이체 행 수·entries 검증 같은 기존 멱등성 유지.
