//! Shared Linear runtime: one per process, cloned into HTTP routes, the scheduler,
//! and the CLI. Holds injectable Linear API/OAuth clients, in-memory access token
//! cache, pending OAuth `state` entries, and scheduler status.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::client::{
    LINEAR_API_URL_ENV, LinearApi, LinearApiError, LinearGraphqlHttp, ProjectQuery,
};
use super::oauth::{
    AccessToken, LinearOAuthApi, LinearOAuthHttp, OAuthClientConfig, Pkce, SCOPE_READ,
    generate_state,
};
use super::secret::Secret;
use super::storage::{
    self, AssigneeFilter, ConnectionState, LastSync, LinearPaths, LinearSettings,
    LinearSettingsUpdate, LinearState, OAUTH_CLIENT_FILE_ENV, StorageError, StoredToken, SyncDb,
    TitleFormat,
};

/// Value of `RAVEN_LINEAR` that disables the background scheduler (manual syncs still run).
pub const ENV_KILL_SWITCH: &str = "RAVEN_LINEAR";
/// Loopback OAuth callback path on the UI listener.
pub const CALLBACK_PATH: &str = "/__raven/linear/callback";
/// Refresh access tokens this long before expiry.
pub const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// Lifetime of a pending OAuth `state` value.
pub const CONNECT_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING_CONNECTS: usize = 16;
/// Maximum retry attempts per Linear call while rate limited.
pub const MAX_RATE_LIMIT_ATTEMPTS: u32 = 3;
const MAX_BACKOFF: Duration = Duration::from_secs(60);

pub(crate) const LOG_TARGET: &str = "raven_api";

pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;
pub type Monotonic = Arc<dyn Fn() -> Instant + Send + Sync>;
pub type SleepFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type Sleeper = Arc<dyn Fn(Duration) -> SleepFuture + Send + Sync>;

/// Failures surfaced to HTTP/CLI adapters. Messages never contain tokens, IDs, titles, or paths.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinearError {
    #[error("Linear OAuth client is not configured")]
    NotConfigured,
    #[error("Linear is not connected")]
    NotConnected,
    #[error("Linear access must be reconnected")]
    ReauthRequired,
    #[error("a Linear sync is already in progress")]
    SyncInProgress,
    #[error("no Linear teams are selected")]
    NoTeamsSelected,
    #[error("Linear is unavailable")]
    Upstream(LinearApiError),
    #[error("Linear storage failed")]
    Storage(StorageError),
    #[error("invalid Linear input")]
    Validation { field: &'static str },
    #[error("the ToDo store is unavailable")]
    TodoUnavailable,
}

impl LinearError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::NotConnected => "not_connected",
            Self::ReauthRequired => "reauth_required",
            Self::SyncInProgress => "sync_in_progress",
            Self::NoTeamsSelected => "no_teams_selected",
            Self::Upstream(_) => "upstream_unavailable",
            Self::Storage(error) => error.kind(),
            Self::Validation { .. } => "validation",
            Self::TodoUnavailable => "todo_unavailable",
        }
    }
}

impl From<StorageError> for LinearError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::Validation { field } => Self::Validation { field },
            other => Self::Storage(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Scheduled,
    Api,
    Manual,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Api => "api",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncOptions {
    pub dry_run: bool,
    pub allow_mass_archive: bool,
}

/// `GET /api/v1/integrations/linear`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearStatus {
    pub configured: bool,
    pub connection: &'static str,
    pub account: Option<LinearAccountView>,
    pub settings: LinearSettingsView,
    pub env_override: Option<&'static str>,
    pub schedule: ScheduleView,
    pub first_sync_pending: bool,
    pub last_sync: Option<LastSync>,
    pub links: LinksView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearAccountView {
    pub workspace_name: String,
    pub workspace_url_key: Option<String>,
    pub viewer_name: String,
    pub viewer_email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearSettingsView {
    pub enabled: bool,
    pub poll_interval_secs: u64,
    pub team_ids: Vec<String>,
    pub assignee_filter: AssigneeFilter,
    pub project_ids: Vec<String>,
    pub include_backlog: bool,
    pub include_triage: bool,
    pub include_completed_on_first_sync: bool,
    pub sync_description: bool,
    pub title_format: TitleFormat,
}

impl From<&LinearSettings> for LinearSettingsView {
    fn from(s: &LinearSettings) -> Self {
        Self {
            enabled: s.enabled,
            poll_interval_secs: s.poll_interval_secs,
            team_ids: s.team_ids.clone(),
            assignee_filter: s.assignee_filter,
            project_ids: s.project_ids.clone(),
            include_backlog: s.include_backlog,
            include_triage: s.include_triage,
            include_completed_on_first_sync: s.include_completed_on_first_sync,
            sync_description: s.sync_description,
            title_format: s.title_format,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduleView {
    pub scheduler_active: bool,
    pub next_run_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LinksView {
    pub projects: u64,
    pub tasks: u64,
    pub error: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearTeamView {
    pub id: String,
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearProjectSummaryView {
    pub id: String,
    pub name: String,
    pub state: String,
    pub team_ids: Vec<String>,
}

/// `GET /api/v1/integrations/linear/workspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearWorkspace {
    pub teams: Vec<LinearTeamView>,
    pub projects: Vec<LinearProjectSummaryView>,
}

/// `POST /api/v1/integrations/linear/connect`.
#[derive(Clone, Serialize)]
pub struct ConnectStart {
    pub authorization_url: String,
    pub expires_at: String,
}

impl fmt::Debug for ConnectStart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectStart")
            .field("authorization_url", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// `GET /api/v1/integrations/linear/preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearPreview {
    pub first_sync: bool,
    pub guard_tripped: bool,
    pub projects_create: u64,
    pub projects_update: u64,
    pub projects_complete: u64,
    pub projects_archive: u64,
    pub tasks_create: u64,
    pub tasks_update: u64,
    pub tasks_complete: u64,
    pub tasks_archive: u64,
}

/// `POST /api/v1/integrations/linear/sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinearSyncReport {
    pub dry_run: bool,
    pub guard_tripped: bool,
    pub outcome: String,
    pub projects_create: u64,
    pub projects_update: u64,
    pub projects_complete: u64,
    pub projects_archive: u64,
    pub tasks_create: u64,
    pub tasks_update: u64,
    pub tasks_complete: u64,
    pub tasks_archive: u64,
    pub failed: u64,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub last_sync: Option<LastSync>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SchedulerStatus {
    pub active: bool,
    pub next_check_at: Option<OffsetDateTime>,
}

struct CachedAccess {
    token: AccessToken,
    expires_at: Instant,
}

struct PendingConnect {
    state: Secret,
    verifier: Secret,
    redirect_uri: String,
    expires_at: Instant,
}

/// Shared runtime handle (cheap to clone).
#[derive(Clone)]
pub struct Linear {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub paths: LinearPaths,
    pub todo_db: PathBuf,
    pub env_disabled: bool,
    pub oauth_client_env: Option<OsString>,
    pub clock: Clock,
    pub monotonic: Monotonic,
    pub sleeper: Sleeper,
    pub api: Arc<dyn LinearApi>,
    pub oauth: Arc<dyn LinearOAuthApi>,
    access: tokio::sync::Mutex<Option<CachedAccess>>,
    pending: Mutex<Vec<PendingConnect>>,
    scheduler: Mutex<SchedulerStatus>,
}

impl fmt::Debug for Linear {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Linear(<redacted>)")
    }
}

pub struct LinearBuilder {
    paths: LinearPaths,
    todo_db: PathBuf,
    env_disabled: bool,
    oauth_client_env: Option<OsString>,
    clock: Clock,
    monotonic: Monotonic,
    sleeper: Sleeper,
    api: Option<Arc<dyn LinearApi>>,
    oauth: Option<Arc<dyn LinearOAuthApi>>,
}

impl LinearBuilder {
    pub fn api(mut self, api: Arc<dyn LinearApi>) -> Self {
        self.api = Some(api);
        self
    }

    pub fn oauth(mut self, oauth: Arc<dyn LinearOAuthApi>) -> Self {
        self.oauth = Some(oauth);
        self
    }

    pub fn clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    pub fn monotonic(mut self, monotonic: Monotonic) -> Self {
        self.monotonic = monotonic;
        self
    }

    pub fn sleeper(mut self, sleeper: Sleeper) -> Self {
        self.sleeper = sleeper;
        self
    }

    pub fn env_disabled(mut self, disabled: bool) -> Self {
        self.env_disabled = disabled;
        self
    }

    pub fn oauth_client_env(mut self, value: Option<OsString>) -> Self {
        self.oauth_client_env = value;
        self
    }

    pub fn build(self) -> anyhow::Result<Linear> {
        let api_url = std::env::var(LINEAR_API_URL_ENV).ok();
        let api: Arc<dyn LinearApi> = match self.api {
            Some(api) => api,
            None => Arc::new(LinearGraphqlHttp::from_env(api_url.clone())?),
        };
        let oauth: Arc<dyn LinearOAuthApi> = match self.oauth {
            Some(oauth) => oauth,
            None => Arc::new(LinearOAuthHttp::from_env(api_url)?),
        };
        Ok(Linear {
            inner: Arc::new(Inner {
                paths: self.paths,
                todo_db: self.todo_db,
                env_disabled: self.env_disabled,
                oauth_client_env: self.oauth_client_env,
                clock: self.clock,
                monotonic: self.monotonic,
                sleeper: self.sleeper,
                api,
                oauth,
                access: tokio::sync::Mutex::new(None),
                pending: Mutex::new(Vec::new()),
                scheduler: Mutex::new(SchedulerStatus::default()),
            }),
        })
    }
}

/// True when `RAVEN_LINEAR` is exactly `off`.
pub fn env_kill_switch() -> bool {
    std::env::var_os(ENV_KILL_SWITCH).is_some_and(|value| value == "off")
}

pub(crate) fn format_instant(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

pub(crate) fn parse_instant(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

/// Calls a Linear GraphQL method with one 401 refresh-retry and bounded 429 backoff.
macro_rules! linear_call {
    ($runtime:expr, $operation:expr, |$api:ident, $token:ident| $call:expr) => {{
        let mut refreshed_after_401 = false;
        let mut rate_limit_attempt: u32 = 0;
        loop {
            let $token = $runtime.access_token().await?;
            let $api = &$runtime.inner.api;
            match ($call).await {
                Ok(value) => break Ok(value),
                Err(LinearApiError::Unauthorized) if !refreshed_after_401 => {
                    refreshed_after_401 = true;
                    $runtime.invalidate_access().await;
                    continue;
                }
                Err(LinearApiError::RateLimited { retry_after_secs }) => {
                    rate_limit_attempt += 1;
                    let delay = retry_after_secs.map(std::time::Duration::from_secs);
                    if $runtime
                        .rate_limit_backoff($operation, rate_limit_attempt, delay)
                        .await
                    {
                        continue;
                    }
                    break Err(LinearError::Upstream(LinearApiError::RateLimited {
                        retry_after_secs,
                    }));
                }
                Err(LinearApiError::InvalidGrant) => {
                    let _ = $runtime.mark_reauth_required();
                    break Err(LinearError::ReauthRequired);
                }
                Err(error) => break Err(LinearError::Upstream(error)),
            }
        }
    }};
}

pub(crate) use linear_call;

impl Linear {
    pub fn builder(home: impl Into<PathBuf>, todo_db: impl Into<PathBuf>) -> LinearBuilder {
        LinearBuilder {
            paths: LinearPaths::new(home),
            todo_db: todo_db.into(),
            env_disabled: env_kill_switch(),
            oauth_client_env: std::env::var_os(OAUTH_CLIENT_FILE_ENV),
            clock: Arc::new(OffsetDateTime::now_utc),
            monotonic: Arc::new(Instant::now),
            sleeper: Arc::new(|duration| Box::pin(tokio::time::sleep(duration))),
            api: None,
            oauth: None,
        }
    }

    pub fn from_config(config: &crate::RavenApiConfig) -> anyhow::Result<Self> {
        let home = config
            .todo_db
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::builder(home, config.todo_db.clone()).build()
    }

    pub fn paths(&self) -> &LinearPaths {
        &self.inner.paths
    }

    pub(crate) fn now(&self) -> OffsetDateTime {
        (self.inner.clock)()
    }

    pub fn env_disabled(&self) -> bool {
        self.inner.env_disabled
    }

    // -----------------------------------------------------------------------
    // Configuration & status

    pub fn oauth_client(&self) -> Result<Option<OAuthClientConfig>, LinearError> {
        let path = self
            .paths()
            .oauth_client_source(self.inner.oauth_client_env.as_deref());
        Ok(storage::load_oauth_client(&path)?)
    }

    pub(crate) fn require_client(&self) -> Result<OAuthClientConfig, LinearError> {
        self.oauth_client()?.ok_or(LinearError::NotConfigured)
    }

    /// Saves `client_id` (+ optional `client_secret`) to `oauth-client.json` (`0600`).
    pub fn set_oauth_client(
        &self,
        client_id: &str,
        client_secret: Option<Secret>,
    ) -> Result<String, LinearError> {
        let client_id = client_id.trim();
        if client_id.is_empty() || !client_id.is_ascii() {
            return Err(LinearError::Validation { field: "client_id" });
        }
        let client_secret = match client_secret {
            None => None,
            Some(secret) => {
                let trimmed = secret.expose().trim();
                if trimmed.is_empty() || !trimmed.is_ascii() {
                    return Err(LinearError::Validation {
                        field: "client_secret",
                    });
                }
                Some(Secret::new(trimmed))
            }
        };
        let config = OAuthClientConfig::new(client_id, client_secret);
        storage::save_oauth_client(self.paths(), &config)?;
        Ok(config.client_id)
    }

    pub fn settings(&self) -> Result<LinearSettings, LinearError> {
        Ok(storage::load_settings(self.paths())?)
    }

    pub fn update_settings(
        &self,
        update: LinearSettingsUpdate,
    ) -> Result<LinearStatus, LinearError> {
        storage::update_settings(self.paths(), update)?;
        self.status()
    }

    pub(crate) fn connection_state(&self) -> Result<ConnectionState, LinearError> {
        let (conn, _) = self.connection()?;
        Ok(conn)
    }

    fn connection(&self) -> Result<(ConnectionState, Option<StoredToken>), LinearError> {
        let state = storage::load_state(self.paths())?;
        let token = storage::load_token(self.paths())?;
        let connection = match (state.connection_state, &token) {
            (ConnectionState::Disconnected, _) | (_, None) => ConnectionState::Disconnected,
            (conn, Some(_)) => conn,
        };
        Ok((connection, token))
    }

    pub(crate) fn scheduler_gate(
        &self,
        settings: &LinearSettings,
        state: &LinearState,
        connection: ConnectionState,
    ) -> Result<(), &'static str> {
        if self.env_disabled() {
            return Err("env_disabled");
        }
        if !settings.enabled {
            return Err("disabled");
        }
        match connection {
            ConnectionState::Disconnected => return Err("not_connected"),
            ConnectionState::ReauthRequired => return Err("reauth_required"),
            ConnectionState::Connected => {}
        }
        if settings.team_ids.is_empty() {
            return Err("no_teams_selected");
        }
        if state.first_sync_completed_at.is_none() {
            return Err("first_sync_pending");
        }
        Ok(())
    }

    /// Status document for `GET /api/v1/integrations/linear`. Never contacts Linear or creates files.
    pub fn status(&self) -> Result<LinearStatus, LinearError> {
        let settings = self.settings()?;
        let state = storage::load_state(self.paths())?;
        let (connection, _token) = self.connection()?;
        let configured = self.oauth_client().is_ok_and(|c| c.is_some());
        let links = match SyncDb::open_existing(self.paths())? {
            Some(db) => {
                let counts = db.repo().link_counts()?;
                LinksView {
                    projects: counts.projects,
                    tasks: counts.issues,
                    error: counts.error,
                }
            }
            None => LinksView::default(),
        };
        let scheduler = *self
            .inner
            .scheduler
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let runnable = self.scheduler_gate(&settings, &state, connection).is_ok();
        let next_run_at = (scheduler.active && runnable)
            .then_some(scheduler.next_check_at)
            .flatten()
            .map(format_instant);
        let account = if connection != ConnectionState::Disconnected
            && (state.viewer_name.is_some() || state.organization_name.is_some())
        {
            Some(LinearAccountView {
                workspace_name: state.organization_name.clone().unwrap_or_default(),
                workspace_url_key: state.workspace_url_key.clone(),
                viewer_name: state.viewer_name.clone().unwrap_or_default(),
                viewer_email: state.viewer_email.clone(),
            })
        } else {
            None
        };
        let first_sync_pending =
            connection == ConnectionState::Connected && state.first_sync_completed_at.is_none();

        Ok(LinearStatus {
            configured,
            connection: connection.as_str(),
            account,
            settings: LinearSettingsView::from(&settings),
            env_override: self.env_disabled().then_some("disabled"),
            schedule: ScheduleView {
                scheduler_active: scheduler.active,
                next_run_at,
            },
            first_sync_pending,
            last_sync: state.last_sync,
            links,
        })
    }

    pub(crate) fn set_scheduler(&self, status: SchedulerStatus) {
        *self
            .inner
            .scheduler
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = status;
    }

    // -----------------------------------------------------------------------
    // Access tokens & serialized refresh-token rotation

    /// Returns a valid in-memory access token, refreshing under `token.lock` when
    /// absent or within `TOKEN_REFRESH_MARGIN` of expiry.
    pub(crate) async fn access_token(&self) -> Result<AccessToken, LinearError> {
        let mut cached = self.inner.access.lock().await;
        let now = (self.inner.monotonic)();
        if let Some(access) = cached.as_ref()
            && now + TOKEN_REFRESH_MARGIN < access.expires_at
        {
            return Ok(access.token.clone());
        }
        *cached = None;

        // Serialize refresh-token rotation across processes with `token.lock`.
        let lock_paths = self.paths().clone();
        let _token_lock = tokio::task::spawn_blocking(move || storage::lock_token(&lock_paths))
            .await
            .map_err(|_| LinearError::Storage(StorageError::Io))??;

        // Re-read state and token.json after acquiring `token.lock`.
        let (connection, token) = self.connection()?;
        let stored = match (connection, token) {
            (ConnectionState::ReauthRequired, _) => return Err(LinearError::ReauthRequired),
            (ConnectionState::Connected, Some(token)) => token,
            _ => return Err(LinearError::NotConnected),
        };
        let client = self.require_client()?;
        match self
            .inner
            .oauth
            .refresh_token(&client, &stored.refresh_token)
            .await
        {
            Ok(grant) => {
                // Persist rotated refresh token atomically while still holding `token.lock`.
                if let Some(rotated) = grant.refresh_token {
                    let scopes = if grant.scope.is_empty() {
                        stored.scopes.clone()
                    } else {
                        grant.scope.clone()
                    };
                    storage::save_token(
                        self.paths(),
                        &StoredToken::new(rotated, scopes, format_instant(self.now())),
                    )?;
                }
                let access = grant.access_token.clone();
                *cached = Some(CachedAccess {
                    token: grant.access_token,
                    expires_at: (self.inner.monotonic)() + grant.expires_in,
                });
                Ok(access)
            }
            Err(LinearApiError::InvalidGrant) => {
                log_auth_failed("invalid_grant");
                self.mark_reauth_required()?;
                Err(LinearError::ReauthRequired)
            }
            Err(error) => {
                log_auth_failed(error.kind());
                Err(LinearError::Upstream(error))
            }
        }
    }

    pub(crate) async fn invalidate_access(&self) {
        *self.inner.access.lock().await = None;
    }

    pub(crate) fn mark_reauth_required(&self) -> Result<(), LinearError> {
        let mut state = storage::load_state(self.paths())?;
        state.connection_state = ConnectionState::ReauthRequired;
        storage::save_state(self.paths(), &state)?;
        Ok(())
    }

    pub(crate) async fn rate_limit_backoff(
        &self,
        operation: &'static str,
        attempt: u32,
        retry_after: Option<Duration>,
    ) -> bool {
        if attempt >= MAX_RATE_LIMIT_ATTEMPTS {
            return false;
        }
        let backoff = retry_after
            .unwrap_or_else(|| Duration::from_secs(1 << (attempt - 1).min(5)))
            .min(MAX_BACKOFF);
        tracing::info!(
            target: LOG_TARGET,
            event = "linear_api_retry",
            operation,
            status = "rate_limited",
            attempt,
            backoff_ms = backoff.as_millis() as u64,
            "linear request rate limited"
        );
        (self.inner.sleeper)(backoff).await;
        true
    }

    // -----------------------------------------------------------------------
    // Workspace discovery

    pub async fn list_teams(&self) -> Result<Vec<LinearTeamView>, LinearError> {
        self.require_client()?;
        let teams = linear_call!(self, "list_teams", |api, at| api.list_teams(&at))?;
        Ok(teams
            .into_iter()
            .map(|t| LinearTeamView {
                id: t.id,
                key: t.key,
                name: t.name,
            })
            .collect())
    }

    pub async fn list_projects(
        &self,
        team_ids: Vec<String>,
    ) -> Result<Vec<LinearProjectSummaryView>, LinearError> {
        self.require_client()?;
        let query = ProjectQuery {
            team_ids,
            include_archived: false,
            ..Default::default()
        };
        let projects = linear_call!(self, "list_projects", |api, at| {
            api.list_projects(&at, query.clone())
        })?;
        Ok(projects
            .into_iter()
            .map(|p| LinearProjectSummaryView {
                id: p.id,
                name: p.name,
                state: p
                    .status
                    .map(|s| s.kind)
                    .or(p.state)
                    .unwrap_or_else(|| "started".to_owned()),
                team_ids: p.team_ids,
            })
            .collect())
    }

    pub async fn workspace(&self) -> Result<LinearWorkspace, LinearError> {
        let teams = self.list_teams().await?;
        let projects = self.list_projects(Vec::new()).await?;
        Ok(LinearWorkspace { teams, projects })
    }

    // -----------------------------------------------------------------------
    // Connect / disconnect

    pub fn begin_connect(&self, redirect_uri: &str) -> Result<ConnectStart, LinearError> {
        let client = self.require_client()?;
        let pkce = Pkce::generate().map_err(|_| LinearError::Storage(StorageError::Io))?;
        let state = generate_state().map_err(|_| LinearError::Storage(StorageError::Io))?;
        let url =
            self.inner
                .oauth
                .build_authorize_url(&client, redirect_uri, &state, &pkce.challenge);
        let now = (self.inner.monotonic)();
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        pending.retain(|entry| entry.expires_at > now);
        if pending.len() >= MAX_PENDING_CONNECTS {
            pending.remove(0);
        }
        pending.push(PendingConnect {
            state,
            verifier: pkce.verifier,
            redirect_uri: redirect_uri.to_owned(),
            expires_at: now + CONNECT_TTL,
        });
        let ttl = time::Duration::try_from(CONNECT_TTL).unwrap_or(time::Duration::minutes(10));
        Ok(ConnectStart {
            authorization_url: url,
            expires_at: format_instant(self.now() + ttl),
        })
    }

    pub async fn complete_connect(
        &self,
        state: &Secret,
        code: &Secret,
    ) -> Result<LinearStatus, LinearError> {
        let pending = self.take_pending(state)?;
        if code.is_empty() || code.expose().len() > 4096 {
            return Err(LinearError::Validation { field: "code" });
        }
        let client = self.require_client()?;
        let grant = self
            .inner
            .oauth
            .exchange_code(&client, code, &pending.verifier, &pending.redirect_uri)
            .await
            .map_err(|error| {
                log_auth_failed(error.kind());
                LinearError::Upstream(error)
            })?;
        let refresh_token = grant
            .refresh_token
            .ok_or(LinearError::Upstream(LinearApiError::InvalidResponse))?;
        let viewer = self
            .inner
            .api
            .fetch_viewer(&grant.access_token)
            .await
            .map_err(|error| {
                log_auth_failed(error.kind());
                LinearError::Upstream(error)
            })?;
        let now = self.now();
        let scopes = if grant.scope.is_empty() {
            vec![SCOPE_READ.to_owned()]
        } else {
            grant.scope.clone()
        };
        let lock_paths = self.paths().clone();
        let _token_lock = tokio::task::spawn_blocking(move || storage::lock_token(&lock_paths))
            .await
            .map_err(|_| LinearError::Storage(StorageError::Io))??;
        storage::save_token(
            self.paths(),
            &StoredToken::new(refresh_token, scopes.clone(), format_instant(now)),
        )?;
        let mut sync_state = storage::load_state(self.paths())?;
        sync_state.connection_state = ConnectionState::Connected;
        sync_state.viewer_id = Some(viewer.id);
        sync_state.viewer_name = viewer.display_name.or(Some(viewer.name));
        sync_state.viewer_email = viewer.email_redacted;
        sync_state.organization_name = viewer.organization_name;
        sync_state.workspace_url_key = viewer.organization_url_key;
        storage::save_state(self.paths(), &sync_state)?;
        *self.inner.access.lock().await = Some(CachedAccess {
            token: grant.access_token,
            expires_at: (self.inner.monotonic)() + grant.expires_in,
        });
        tracing::info!(
            target: LOG_TARGET,
            event = "linear_connected",
            scopes = %scopes.join(" "),
            "linear connected"
        );
        self.status()
    }

    pub async fn complete_connect_url(
        &self,
        redirect_url: &str,
    ) -> Result<LinearStatus, LinearError> {
        let query = redirect_url
            .split_once('?')
            .map(|(_, q)| q.split('#').next().unwrap_or_default())
            .ok_or(LinearError::Validation {
                field: "redirect_url",
            })?;
        let (state, code) = parse_callback_query(query)?;
        self.complete_connect(&state, &code).await
    }

    fn take_pending(&self, state: &Secret) -> Result<PendingConnect, LinearError> {
        let now = (self.inner.monotonic)();
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        pending.retain(|entry| entry.expires_at > now);
        let index = pending
            .iter()
            .position(|entry| entry.state.ct_eq(state))
            .ok_or(LinearError::Validation { field: "state" })?;
        Ok(pending.remove(index))
    }

    pub async fn disconnect(&self, forget_links: bool) -> Result<LinearStatus, LinearError> {
        let _sync_lock =
            storage::try_lock_sync(self.paths())?.ok_or(LinearError::SyncInProgress)?;
        let token = storage::load_token(self.paths()).ok().flatten();
        let client = self.oauth_client().ok().flatten();
        if let (Some(client), Some(token)) = (client, token) {
            let _ = self
                .inner
                .oauth
                .revoke_token(&client, &token.refresh_token)
                .await;
        }
        *self.inner.access.lock().await = None;
        storage::delete_token(self.paths())?;
        let mut state = storage::load_state(self.paths())?;
        state.connection_state = ConnectionState::Disconnected;
        state.viewer_id = None;
        state.viewer_name = None;
        state.viewer_email = None;
        state.organization_name = None;
        state.workspace_url_key = None;
        if forget_links {
            state.first_sync_completed_at = None;
            state.reconcile_counter = 0;
            storage::delete_sync_db(self.paths())?;
        }
        storage::save_state(self.paths(), &state)?;
        tracing::info!(
            target: LOG_TARGET,
            event = "linear_disconnected",
            forget_links,
            "linear disconnected"
        );
        self.status()
    }
}

/// Parses `state=...&code=...` from an OAuth callback query string.
pub fn parse_callback_query(query: &str) -> Result<(Secret, Secret), LinearError> {
    let url = reqwest::Url::parse(&format!("http://localhost/?{query}")).map_err(|_| {
        LinearError::Validation {
            field: "redirect_url",
        }
    })?;
    let mut state: Option<String> = None;
    let mut code: Option<String> = None;
    let mut oauth_error: Option<String> = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "state" => state = Some(v.into_owned()),
            "code" => code = Some(v.into_owned()),
            "error" => oauth_error = Some(v.into_owned()),
            _ => {}
        }
    }
    if oauth_error.is_some() {
        return Err(LinearError::Validation { field: "error" });
    }
    let state = state
        .filter(|s| !s.is_empty())
        .ok_or(LinearError::Validation { field: "state" })?;
    let code = code
        .filter(|c| !c.is_empty())
        .ok_or(LinearError::Validation { field: "code" })?;
    Ok((Secret::new(state), Secret::new(code)))
}

fn log_auth_failed(kind: &'static str) {
    tracing::warn!(
        target: LOG_TARGET,
        event = "linear_auth_failed",
        error_kind = kind,
        "linear authentication failed"
    );
}
