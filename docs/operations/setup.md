# Setup

## Prerequisites

- Node.js 18+ for `npx @shings/raven`
- Node.js 22.13+ for frontend source builds and tests
- Rust 2024 toolchain for source builds

SQLite is bundled through `rusqlite`.

## npm release bundle

```bash
npx @shings/raven init
npx @shings/raven health-check
npx @shings/raven ui
```

The wrapper installs the matching native `raven` archive and `raven-ui` archive from
`shingyusik/oracle-todo` GitHub Releases into `RAVEN_CACHE_DIR` or
`~/.local/share/raven`. User data remains under `RAVEN_HOME`; the release cache is not a
data backup.

Wrapper-only commands:

```bash
npx @shings/raven install
npx @shings/raven update
npx @shings/raven version
npx @shings/raven doctor
```

Other arguments are forwarded to the native binary. `ui` and `install` reuse the
installed bundle without contacting GitHub when the engine is executable, the UI
index is readable, and their recorded versions match. `RAVEN_VERSION`, if set,
must also match the installed version. Otherwise the wrapper downloads a matching
bundle before delegating `ui` to native `raven ui`.

`update` explicitly checks GitHub for the requested or latest release. A new bundle
is activated only after both archives pass checksum verification and extraction;
a download failure for a newer version leaves the active bundle unchanged.
The `npx` launcher itself may still need npm access to obtain the wrapper package.

### Updating from the UI

When `raven ui` runs through the npm wrapper, the sidebar footer shows `Raven v<version>`.
Raven checks GitHub every 6 hours (also on page load, plus a `Check now` action); the browser
never calls GitHub itself. When a newer release is available, the footer shows
`Update to v<latest>`. After confirmation the UI calls `POST /api/v1/system/update`, shows an
`Updating to v<latest>…` overlay, and polls `/healthz` every 1.5 s for up to 3 minutes. When
the server answers again, the page reopens `/__raven/session` and reports `Updated to v<latest>`
or `Update failed, still on v<current>`. A few seconds of downtime are expected. The button works
on both the local origin and the Cloudflare Access public origin.

The native server exits with code `75`; the wrapper then updates the bundle (never to a version
at or below the installed one), restarts the launchd labels listed in
`RAVEN_UPDATE_RESTART_LABELS`, and relaunches `raven ui` with the new UI path. If the update
fails, the wrapper logs it and relaunches the old version. If you passed `--ui-path` yourself,
the wrapper keeps it. Each attempt is recorded in `<cacheRoot>/update-status.json`.

Without the wrapper (for example `cargo run -p raven-cli -- ui`), the footer shows the version
and a disabled update button: "Restart Raven through the npm wrapper to enable updates".

| Variable | Set by | Purpose |
| --- | --- | --- |
| `RAVEN_RELEASE_VERSION` | `release.yml` at build time | Release version compiled into `raven`; builds without it report `<crate version>-dev` |
| `RAVEN_UPDATE_SUPERVISOR` | wrapper (`1`) | Enables `POST /api/v1/system/update` |
| `RAVEN_BUNDLE_VERSION` | wrapper | Installed engine version reported by the UI and `/healthz` |
| `RAVEN_UI_VERSION` | wrapper | Installed UI version |
| `RAVEN_UPDATE_RESTART_LABELS` | operator, optional | Comma-separated launchd labels (for example `com.raven.mcp`) restarted with `launchctl kickstart -k gui/<uid>/<label>` after a successful update; macOS only, failures are logged and never fatal |
| `RAVEN_GITHUB_TOKEN` | operator, optional | Bearer token for the GitHub release check; keep it out of logs and evidence |
| `RAVEN_GITHUB_API_URL` | tests only | Replaces `https://api.github.com` for the Rust release check and the npm wrapper (for example a local fake release server). Only plain-`http` loopback URLs (`127.0.0.1`, `localhost`, `[::1]`) are honored; other values are ignored. `RAVEN_GITHUB_TOKEN` is never sent to it |

Do not set the wrapper-owned variables by hand.

## Source build

```bash
cargo build -p raven-cli
cargo run -p raven-cli -- init
cargo run -p raven-cli -- health-check
```

`init` creates the Raven home, all three databases, and `media/health`. It is idempotent.
`health-check` is read-only and reports each schema version and media-directory readiness;
it fails if any component is missing, corrupt, or unsupported.

## Data home

Resolution order:

1. `--home <path>`
2. `RAVEN_HOME` from the process or `.env`
3. `$HOME/.raven`
4. `%USERPROFILE%/.raven` on Windows when `HOME` is absent or empty

```bash
RAVEN_HOME=/path/to/data raven init
raven --home /path/to/data health-check
```

An invalid `.env` aborts instead of falling back. Single-quote values containing
backslashes:

```dotenv
RAVEN_HOME='C:\Users\me\raven-data'
```

See [data-home.md](data-home.md).

## Standalone API

Provide exactly one token source:

```bash
export RAVEN_API_TOKEN='replace-with-at-least-16-visible-ASCII-characters'
raven api
```

or:

```bash
export RAVEN_API_TOKEN_FILE=/path/to/secure-token-file
raven api
```

The token file must satisfy platform permission checks. Default bind is
`127.0.0.1:3002`; configure `RAVEN_API_BIND_HOST` and `RAVEN_API_BIND_PORT` when needed.
Non-loopback cleartext requires the explicit
`RAVEN_API_ALLOW_UNSAFE_CLEARTEXT=true` override.

## Local UI

The release bundle supplies the UI path automatically:

```bash
raven ui
raven ui --no-open
raven ui --port 3202
```

The command prints both the listening address and an `Open Raven UI` session URL. With
`--no-open`, open the latter URL manually to establish the authenticated UI session.

For a source build:

```bash
npm --prefix frontend install
npm --prefix frontend run build
cargo run -p raven-cli -- ui --ui-path frontend/out --no-open
```

`RAVEN_UI_PATH` is the environment alternative to `--ui-path`.

## Cloudflare Access UI

Set the exact public HTTPS origin and keep Raven on its loopback listener:

```bash
RAVEN_UI_PUBLIC_ORIGIN=https://raven.b-sir.xyz \
  raven ui --port 3001 --no-open
```

Local UI behavior is unchanged when `RAVEN_UI_PUBLIC_ORIGIN` is absent. The value is validated
before the listener binds. Its host must be lowercase; its optional decimal port must be
`1..=65535` without leading zeroes and must omit the default `443`. Credentials, paths, queries,
fragments, malformed ports, and an authority that resolves to the active loopback listener are
rejected with validation exit `2` without echoing the value.

Public mode accepts the configured public Host and requires one non-empty
`Cf-Access-Jwt-Assertion`. Top-level document navigation may omit `Origin`; every supplied
Origin and every public API `POST`, `PUT`, `PATCH`, or `DELETE` request must use the exact
configured HTTPS origin. A request-target authority that conflicts with `Host` is rejected with
`421`.

Configure `cloudflared` to connect only to Raven's loopback listener and verify the Access JWT
before forwarding its assertion:

```yaml
- hostname: raven.b-sir.xyz
  service: http://127.0.0.1:3001
  originRequest:
    access:
      required: true
      teamName: divine-hill-da47
      audTag:
        - 5650a5c6613fcfd8d13652e94c82339a8cc68e311c93d241dcb6fc394c046de9
```

Do not place another untrusted proxy or listener between `cloudflared` and Raven. The public UI
index and extensionless SPA fallback issue a `Secure`, HTTP-only `SameSite=Strict` Raven session
cookie; arbitrary `.html` and other static assets do not. API routes require that cookie in
addition to the Access assertion. API tokens, Access JWTs or assertions, and Raven session
cookies must not appear in console output, JSONL logs, proxy logs, shell history, or saved
verification evidence.

Remote AI access uses a separate loopback `raven mcp` listener and Cloudflare Access application.
See [remote MCP](mcp-reference.md) for startup, Tunnel routing and client authentication.

## Linear Integration Setup

Raven supports **one-way sync** from Linear Projects and Issues into Raven Projects and Tasks
([ADR-0008](../architecture/decisions/adr-0008-linear-sync.md)). Raven requests only Linear's
`read` OAuth scope and never writes back to Linear. You create a personal OAuth application in
Linear once (takes about five minutes).

### 1. Create an OAuth Application in Linear

1. Open Linear and go to **Settings → API → OAuth Applications → New OAuth Application**.
2. Fill in the application fields:
   - **Application name**: `Raven` (any name works).
   - **Developer name** / **Developer URL**: your name and personal URL (or `http://127.0.0.1:3001`).
   - **Callback URLs**: add

     ```text
     http://127.0.0.1:3001/__raven/linear/callback
     ```

     The port must match your `raven ui` listener port (`3001` for the default service). If you
     run `raven ui --port <PORT>`, register `http://127.0.0.1:<PORT>/__raven/linear/callback`
     (and if you also use `raven linear connect` from the CLI, note whether your OAuth app
     allows the CLI's loopback callback port or use the UI connect flow on port `3001`).
   - **Public** (PKCE): enable if creating a public PKCE app (no client secret needed), or leave
     as a confidential app if you want to supply a client secret.
3. Click **Create** and copy the **Client ID** (and **Client Secret**, if using a confidential
   app). Do not commit the client secret or paste it into logs or chats.

### 2. Register the client in Raven

On the Mac that runs Raven, register the OAuth client:

```bash
# Public PKCE client (no secret)
raven linear client set --client-id <CLIENT_ID>

# Confidential client (secret stored in a temporary 0600 file, then deleted)
printf '%s' '<CLIENT_SECRET>' > /tmp/linear-secret.txt
chmod 600 /tmp/linear-secret.txt
raven linear client set --client-id <CLIENT_ID> --client-secret-file /tmp/linear-secret.txt
rm /tmp/linear-secret.txt
```

Raven stores only `client_id` (and optional `client_secret`) in
`$RAVEN_HOME/integrations/linear/oauth-client.json` (`0600`). Alternatively, point
`RAVEN_LINEAR_OAUTH_CLIENT_FILE` at an owner-only (`0600`) JSON file containing
`{"client_id":"...","client_secret":"..."}` and skip `client set`.

### 3. Connect, choose scope, preview, and start syncing

Connect from the Mac running Raven so Linear can redirect to `http://127.0.0.1`:

- **UI**: open Raven at `http://127.0.0.1:3001`, click **Linear** in the sidebar, and click
  **Connect**. Approve the read-only (`read`) prompt in Linear; the browser returns to Raven
  with the Linear dialog open.
- **CLI**: run `raven linear connect` (opens your browser and waits for the loopback callback).

On another device (for example through the Cloudflare Access origin), the dialog provides a
**Redirect URL** fallback: complete consent in Linear, copy the full address of the page that
fails to load (starting with `http://127.0.0.1:3001/__raven/linear/callback?...`), and paste it
into the dialog.

Next, in the Linear dialog (or via `raven linear` CLI):

1. **Select teams and scope**: pick at least one Linear team (`raven linear teams`,
   `raven linear set --teams <ID,...>`). Optionally narrow to specific projects
   (`raven linear projects`, `--projects <ID,...>`), switch assignee filter between `me`
   (default) and `all`, or include backlog/triage issues.
2. **Preview**: inspect the read-only first-sync preview counts (`raven linear sync --dry-run`)
   to verify how many Projects and Tasks will be created. Nothing is written yet.
3. **Start syncing**: click **Start syncing** (or run `raven linear sync`) to perform the first
   sync, then enable automatic polling (default every 5 minutes, `60-3600` seconds) while
   `raven ui` or `raven api` is running. **Sync now** triggers an immediate pass at any time.

### Troubleshooting

- **Callback URL mismatch**: Linear rejects the authorization request if the redirect URI does
  not exactly match an entry in **Callback URLs**. Verify the host (`127.0.0.1`, not
  `localhost`), port (matching `raven ui --port`, default `3001`), and path
  (`/__raven/linear/callback`).
- **`reauth_required` (Sync stopped / Reconnect Linear)**: Linear rejected the refresh token
  (for example because the grant was revoked in Linear, expired, or rotated by another copy of
  the token file). Click **Reconnect Linear** in the dialog or run `raven linear connect`.
  Reconnecting preserves your scope settings and existing links so syncing resumes where it
  left off.
- **`RAVEN_LINEAR=off`**: disables only the automatic background scheduler in `raven ui` and
  `raven api` (status reports `env_override: "disabled"` and `scheduler_active: false`).
  Manual syncs via **Sync now**, `POST /api/v1/integrations/linear/sync`, and
  `raven linear sync` still work.
- **`guard_tripped` (mass-archive guard)**: if a sync pass would archive more than
  `max(10, 20% of active links)` Raven items (for example after removing a team or changing
  filters), Raven holds back all archives and stops with `guard_tripped`. Check your team,
  project, and assignee filters first; if the bulk archive is intentional, confirm in the UI or
  run `raven linear sync --allow-mass-archive`.

| Variable | Purpose |
| --- | --- |
| `RAVEN_LINEAR=off` | Disables only the automatic sync scheduler in `raven ui`/`raven api`; manual sync still works |
| `RAVEN_LINEAR_OAUTH_CLIENT_FILE` | Path to an owner-only (`0600`) OAuth client JSON file used instead of `integrations/linear/oauth-client.json` |
| `RAVEN_LINEAR_API_URL` | Tests only. Replaces Linear's GraphQL, token, and revoke endpoints with a plain-`http` loopback fake (`<base>/graphql`, `<base>/oauth/token`, `<base>/oauth/revoke`); other values are ignored. Never set it in a live environment |

## ToDo import

```bash
raven import todo --source-home ~/.todo-engine
```

Import is a one-time no-clobber copy. It validates a temporary destination before
publishing it and never replaces an existing Raven `todo.sqlite`.

## Verification

Run the full gate in [verification-and-smoke.md](verification-and-smoke.md). Use a temporary
Raven home for all mutation or purge smoke checks.
