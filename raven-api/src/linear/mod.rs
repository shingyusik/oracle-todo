//! Linear -> Raven one-way sync: OAuth 2.0 (PKCE), GraphQL client, private storage,
//! mapping, reconciliation, sync runner, runtime, and background scheduler.

pub mod client;
pub mod mapping;
pub mod oauth;
pub mod reconcile;
pub mod runtime;
pub mod scheduler;
pub mod secret;
pub mod storage;
pub mod sync;

pub use client::{
    GRAPHQL_URL, IssueQuery, LINEAR_API_URL_ENV, LinearApi, LinearApiError, LinearFuture,
    LinearGraphqlHttp, LinearIssue, LinearLabel, LinearProject, LinearProjectStatus, LinearTeam,
    LinearViewer, LinearWorkflowState, ProjectQuery,
};
pub use oauth::{
    AUTHORIZE_URL, AccessToken, LinearOAuthApi, LinearOAuthHttp, OAuthClientConfig,
    OAuthClientError, Pkce, REVOKE_URL, SCOPE_READ, TOKEN_URL, TokenResponse, build_authorize_url,
    generate_state, pkce_challenge,
};
pub use runtime::{
    CALLBACK_PATH, Clock, ConnectStart, ENV_KILL_SWITCH, Linear, LinearAccountView, LinearBuilder,
    LinearError, LinearPreview, LinearProjectSummaryView, LinearSettingsView, LinearStatus,
    LinearSyncReport, LinearTeamView, LinearWorkspace, LinksView, Monotonic, ScheduleView,
    SleepFuture, Sleeper, SyncOptions, Trigger, env_kill_switch, parse_callback_query,
};
pub use scheduler::SchedulerTiming;
pub use secret::Secret;
pub use storage::{
    AssigneeFilter, ConnectionState, CursorRow, EntityType, LastSync, LinearPaths, LinearSettings,
    LinearSettingsUpdate, LinearState, LinkCounts, LinkRow, LinkState, OAUTH_CLIENT_FILE_ENV,
    PENDING_MAX_ATTEMPTS, POLL_INTERVAL_RANGE, PendingInbound, Repo, SYNC_DB_VERSION, StorageError,
    StoredToken, SyncCounts, SyncDb, SyncLock, TitleFormat, TokenLock, delete_sync_db,
    delete_token, import_oauth_client, load_oauth_client, load_settings, load_state, load_token,
    lock_token, parse_oauth_client, save_oauth_client, save_settings, save_state, save_token,
    try_lock_sync, try_lock_token, update_settings,
};
pub use sync::MAX_WRITES_PER_PASS;

#[cfg(test)]
mod tests;
