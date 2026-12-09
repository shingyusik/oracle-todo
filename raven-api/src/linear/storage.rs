//! Files under `$RAVEN_HOME/integrations/linear/` (dir 0700, files 0600):
//! `settings.json`, `state.json`, `token.json`, `oauth-client.json`, `sync.sqlite`,
//! `sync.lock`, `token.lock`. Reading never creates anything.

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::oauth::{OAuthClientConfig, OAuthClientError};
use super::secret::Secret;
use crate::fsutil;

const VERSION: u32 = 1;
const SETTINGS_MAX_BYTES: u64 = 16 * 1024;
const STATE_MAX_BYTES: u64 = 64 * 1024;
const TOKEN_MAX_BYTES: u64 = 16 * 1024;
const OAUTH_CLIENT_MAX_BYTES: u64 = 64 * 1024;
const MAX_ID_CHARS: usize = 1024;

/// Schema version of `sync.sqlite`.
pub const SYNC_DB_VERSION: i64 = 1;
/// Poison items are retried at most this many times.
pub const PENDING_MAX_ATTEMPTS: i64 = 5;
pub const POLL_INTERVAL_RANGE: std::ops::RangeInclusive<u64> = 60..=3600;
/// Env override for the Linear OAuth client file location.
pub const OAUTH_CLIENT_FILE_ENV: &str = "RAVEN_LINEAR_OAUTH_CLIENT_FILE";

/// Storage failures; messages never include paths, SQL, tokens, or file contents.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("linear storage is unavailable")]
    Io,
    #[error("linear file is invalid")]
    Invalid,
    #[error("linear file is too large")]
    TooLarge,
    #[error("linear file has insecure permissions or is a symlink")]
    InsecurePermissions,
    #[error("linear file has an unsupported version")]
    UnsupportedVersion,
    #[error("linear sync database is unavailable")]
    Database,
    #[error("invalid linear setting: {field}")]
    Validation { field: &'static str },
}

impl StorageError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Io => "storage_io",
            Self::Invalid => "storage_invalid",
            Self::TooLarge => "storage_too_large",
            Self::InsecurePermissions => "storage_insecure_permissions",
            Self::UnsupportedVersion => "storage_unsupported_version",
            Self::Database => "storage_database",
            Self::Validation { .. } => "validation",
        }
    }
}

fn io_error(error: io::Error) -> StorageError {
    if error.to_string() == "file too large" {
        StorageError::TooLarge
    } else {
        StorageError::Io
    }
}

fn db_error(_: rusqlite::Error) -> StorageError {
    StorageError::Database
}

/// Locations under `$RAVEN_HOME/integrations/linear/`.
#[derive(Clone, PartialEq, Eq)]
pub struct LinearPaths {
    pub home: PathBuf,
}

impl fmt::Debug for LinearPaths {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("LinearPaths([REDACTED])")
    }
}

impl LinearPaths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn dir(&self) -> PathBuf {
        self.home.join("integrations").join("linear")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.dir().join("settings.json")
    }

    pub fn state_file(&self) -> PathBuf {
        self.dir().join("state.json")
    }

    pub fn token_file(&self) -> PathBuf {
        self.dir().join("token.json")
    }

    pub fn oauth_client_file(&self) -> PathBuf {
        self.dir().join("oauth-client.json")
    }

    pub fn sync_db(&self) -> PathBuf {
        self.dir().join("sync.sqlite")
    }

    pub fn sync_lock_file(&self) -> PathBuf {
        self.dir().join("sync.lock")
    }

    pub fn token_lock_file(&self) -> PathBuf {
        self.dir().join("token.lock")
    }

    /// `RAVEN_LINEAR_OAUTH_CLIENT_FILE` when set and non-empty, else `oauth-client.json`.
    pub fn oauth_client_source(&self, env_override: Option<&std::ffi::OsStr>) -> PathBuf {
        env_override
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.oauth_client_file())
    }
}

fn valid_id(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= MAX_ID_CHARS
}

fn write_private(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    fsutil::ensure_private_dir(dir).map_err(|_| StorageError::Io)?;
    fsutil::write_atomic(path, bytes).map_err(|_| StorageError::Io)
}

fn remove_if_exists(path: &Path) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(StorageError::Io),
    }
}

/// Strictly opens a private file with `O_NOFOLLOW`, rejecting symlinks, non-regular
/// files, group/other permissions (`mode & 0o077 != 0`), and wrong owner UID.
fn read_owner_only(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, StorageError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) => {
            return Err(StorageError::InsecurePermissions);
        }
        Err(_) => return Err(StorageError::Io),
    };
    let metadata = file.metadata().map_err(|_| StorageError::Io)?;
    if !metadata.is_file() {
        return Err(StorageError::Invalid);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(StorageError::InsecurePermissions);
        }
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| StorageError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(StorageError::TooLarge);
    }
    Ok(Some(bytes))
}

// ---------------------------------------------------------------------------
// settings.json

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssigneeFilter {
    #[default]
    Me,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleFormat {
    #[default]
    IdentifierPrefix,
    #[serde(rename = "title_only", alias = "plain")]
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearSettings {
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

impl Default for LinearSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_interval_secs: 300,
            team_ids: Vec::new(),
            assignee_filter: AssigneeFilter::Me,
            project_ids: Vec::new(),
            include_backlog: false,
            include_triage: false,
            include_completed_on_first_sync: false,
            sync_description: true,
            title_format: TitleFormat::IdentifierPrefix,
        }
    }
}

impl LinearSettings {
    pub fn validate(&self) -> Result<(), StorageError> {
        let invalid = |field| Err(StorageError::Validation { field });
        if !POLL_INTERVAL_RANGE.contains(&self.poll_interval_secs) {
            return invalid("poll_interval_secs");
        }
        if self.team_ids.iter().any(|id| !valid_id(id)) {
            return invalid("team_ids");
        }
        if self.project_ids.iter().any(|id| !valid_id(id)) {
            return invalid("project_ids");
        }
        Ok(())
    }
}

/// Partial user settings update; `None` fields keep their current value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinearSettingsUpdate {
    pub enabled: Option<bool>,
    pub poll_interval_secs: Option<u64>,
    pub team_ids: Option<Vec<String>>,
    pub assignee_filter: Option<AssigneeFilter>,
    pub project_ids: Option<Vec<String>>,
    pub include_backlog: Option<bool>,
    pub include_triage: Option<bool>,
    pub include_completed_on_first_sync: Option<bool>,
    pub sync_description: Option<bool>,
    pub title_format: Option<TitleFormat>,
}

impl LinearSettingsUpdate {
    pub fn apply(self, current: &LinearSettings) -> LinearSettings {
        LinearSettings {
            enabled: self.enabled.unwrap_or(current.enabled),
            poll_interval_secs: self
                .poll_interval_secs
                .unwrap_or(current.poll_interval_secs),
            team_ids: self.team_ids.unwrap_or_else(|| current.team_ids.clone()),
            assignee_filter: self.assignee_filter.unwrap_or(current.assignee_filter),
            project_ids: self
                .project_ids
                .unwrap_or_else(|| current.project_ids.clone()),
            include_backlog: self.include_backlog.unwrap_or(current.include_backlog),
            include_triage: self.include_triage.unwrap_or(current.include_triage),
            include_completed_on_first_sync: self
                .include_completed_on_first_sync
                .unwrap_or(current.include_completed_on_first_sync),
            sync_description: self.sync_description.unwrap_or(current.sync_description),
            title_format: self.title_format.unwrap_or(current.title_format),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    enabled: bool,
    poll_interval_secs: u64,
    team_ids: Vec<String>,
    assignee_filter: AssigneeFilter,
    project_ids: Vec<String>,
    include_backlog: bool,
    include_triage: bool,
    include_completed_on_first_sync: bool,
    sync_description: bool,
    title_format: TitleFormat,
}

/// Missing file => defaults. Never creates anything.
pub fn load_settings(paths: &LinearPaths) -> Result<LinearSettings, StorageError> {
    let Some(bytes) = read_owner_only(&paths.settings_file(), SETTINGS_MAX_BYTES)? else {
        return Ok(LinearSettings::default());
    };
    let file: SettingsFile = serde_json::from_slice(&bytes).map_err(|_| StorageError::Invalid)?;
    if file.version != VERSION {
        return Err(StorageError::UnsupportedVersion);
    }
    let settings = LinearSettings {
        enabled: file.enabled,
        poll_interval_secs: file.poll_interval_secs,
        team_ids: file.team_ids,
        assignee_filter: file.assignee_filter,
        project_ids: file.project_ids,
        include_backlog: file.include_backlog,
        include_triage: file.include_triage,
        include_completed_on_first_sync: file.include_completed_on_first_sync,
        sync_description: file.sync_description,
        title_format: file.title_format,
    };
    settings.validate().map_err(|_| StorageError::Invalid)?;
    Ok(settings)
}

pub fn save_settings(paths: &LinearPaths, settings: &LinearSettings) -> Result<(), StorageError> {
    settings.validate()?;
    let file = SettingsFile {
        version: VERSION,
        enabled: settings.enabled,
        poll_interval_secs: settings.poll_interval_secs,
        team_ids: settings.team_ids.clone(),
        assignee_filter: settings.assignee_filter,
        project_ids: settings.project_ids.clone(),
        include_backlog: settings.include_backlog,
        include_triage: settings.include_triage,
        include_completed_on_first_sync: settings.include_completed_on_first_sync,
        sync_description: settings.sync_description,
        title_format: settings.title_format,
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| StorageError::Invalid)?;
    if bytes.len() as u64 > SETTINGS_MAX_BYTES {
        return Err(StorageError::TooLarge);
    }
    write_private(&paths.dir(), &paths.settings_file(), &bytes)
}

pub fn update_settings(
    paths: &LinearPaths,
    update: LinearSettingsUpdate,
) -> Result<LinearSettings, StorageError> {
    let next = update.apply(&load_settings(paths)?);
    next.validate()?;
    save_settings(paths, &next)?;
    Ok(next)
}

// ---------------------------------------------------------------------------
// state.json

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connected,
    ReauthRequired,
}

impl ConnectionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connected => "connected",
            Self::ReauthRequired => "reauth_required",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncCounts {
    #[serde(default)]
    pub projects_create: u64,
    #[serde(default)]
    pub projects_update: u64,
    #[serde(default)]
    pub projects_complete: u64,
    #[serde(default)]
    pub projects_archive: u64,
    #[serde(default)]
    pub tasks_create: u64,
    #[serde(default)]
    pub tasks_update: u64,
    #[serde(default)]
    pub tasks_complete: u64,
    #[serde(default)]
    pub tasks_archive: u64,
    #[serde(default)]
    pub failed: u64,
}

impl SyncCounts {
    pub fn total_applied(self) -> u64 {
        self.projects_create
            + self.projects_update
            + self.projects_complete
            + self.projects_archive
            + self.tasks_create
            + self.tasks_update
            + self.tasks_complete
            + self.tasks_archive
    }

    pub fn total_archives(self) -> u64 {
        self.projects_archive + self.tasks_archive
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastSync {
    pub run_id: String,
    pub trigger: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub outcome: String,
    pub counts: SyncCounts,
    pub error_kind: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinearState {
    pub connection_state: ConnectionState,
    pub viewer_id: Option<String>,
    pub viewer_name: Option<String>,
    pub viewer_email: Option<String>,
    pub organization_name: Option<String>,
    pub workspace_url_key: Option<String>,
    pub first_sync_completed_at: Option<String>,
    pub last_sync: Option<LastSync>,
    pub reconcile_counter: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    version: u32,
    connection_state: ConnectionState,
    viewer_id: Option<String>,
    viewer_name: Option<String>,
    #[serde(default)]
    viewer_email: Option<String>,
    organization_name: Option<String>,
    #[serde(default)]
    workspace_url_key: Option<String>,
    first_sync_completed_at: Option<String>,
    last_sync: Option<LastSync>,
    reconcile_counter: u64,
}

/// Missing file => disconnected, never synced. Never creates anything.
pub fn load_state(paths: &LinearPaths) -> Result<LinearState, StorageError> {
    let Some(bytes) = read_owner_only(&paths.state_file(), STATE_MAX_BYTES)? else {
        return Ok(LinearState::default());
    };
    let file: StateFile = serde_json::from_slice(&bytes).map_err(|_| StorageError::Invalid)?;
    if file.version != VERSION {
        return Err(StorageError::UnsupportedVersion);
    }
    Ok(LinearState {
        connection_state: file.connection_state,
        viewer_id: file.viewer_id,
        viewer_name: file.viewer_name,
        viewer_email: file.viewer_email,
        organization_name: file.organization_name,
        workspace_url_key: file.workspace_url_key,
        first_sync_completed_at: file.first_sync_completed_at,
        last_sync: file.last_sync,
        reconcile_counter: file.reconcile_counter,
    })
}

pub fn save_state(paths: &LinearPaths, state: &LinearState) -> Result<(), StorageError> {
    let file = StateFile {
        version: VERSION,
        connection_state: state.connection_state,
        viewer_id: state.viewer_id.clone(),
        viewer_name: state.viewer_name.clone(),
        viewer_email: state.viewer_email.clone(),
        organization_name: state.organization_name.clone(),
        workspace_url_key: state.workspace_url_key.clone(),
        first_sync_completed_at: state.first_sync_completed_at.clone(),
        last_sync: state.last_sync.clone(),
        reconcile_counter: state.reconcile_counter,
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| StorageError::Invalid)?;
    if bytes.len() as u64 > STATE_MAX_BYTES {
        return Err(StorageError::TooLarge);
    }
    write_private(&paths.dir(), &paths.state_file(), &bytes)
}

// ---------------------------------------------------------------------------
// token.json (refresh token ONLY; access token is NEVER written to disk)

#[derive(Clone, PartialEq, Eq)]
pub struct StoredToken {
    pub refresh_token: Secret,
    pub scopes: Vec<String>,
    pub obtained_at: String,
}

impl StoredToken {
    pub fn new(refresh_token: Secret, scopes: Vec<String>, obtained_at: String) -> Self {
        Self {
            refresh_token,
            scopes,
            obtained_at,
        }
    }
}

impl fmt::Debug for StoredToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StoredToken")
            .field("refresh_token", &"[REDACTED]")
            .field("scopes", &self.scopes)
            .field("obtained_at", &self.obtained_at)
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenFile {
    version: u32,
    refresh_token: String,
    scopes: Vec<String>,
    obtained_at: String,
}

/// `Ok(None)` when absent. Refuses symlinks, group/other-readable files, or wrong owner.
pub fn load_token(paths: &LinearPaths) -> Result<Option<StoredToken>, StorageError> {
    let Some(bytes) = read_owner_only(&paths.token_file(), TOKEN_MAX_BYTES)? else {
        return Ok(None);
    };
    let file: TokenFile = serde_json::from_slice(&bytes).map_err(|_| StorageError::Invalid)?;
    if file.version != VERSION {
        return Err(StorageError::UnsupportedVersion);
    }
    if file.refresh_token.is_empty() {
        return Err(StorageError::Invalid);
    }
    Ok(Some(StoredToken {
        refresh_token: Secret::new(file.refresh_token),
        scopes: file.scopes,
        obtained_at: file.obtained_at,
    }))
}

pub fn save_token(paths: &LinearPaths, token: &StoredToken) -> Result<(), StorageError> {
    if token.refresh_token.is_empty() {
        return Err(StorageError::Validation {
            field: "refresh_token",
        });
    }
    let file = TokenFile {
        version: VERSION,
        refresh_token: token.refresh_token.expose().to_owned(),
        scopes: token.scopes.clone(),
        obtained_at: token.obtained_at.clone(),
    };
    let bytes = serde_json::to_vec(&file).map_err(|_| StorageError::Invalid)?;
    write_private(&paths.dir(), &paths.token_file(), &bytes)
}

pub fn delete_token(paths: &LinearPaths) -> Result<(), StorageError> {
    remove_if_exists(&paths.token_file())
}

// ---------------------------------------------------------------------------
// oauth-client.json

fn oauth_client_file_json(config: &OAuthClientConfig) -> Vec<u8> {
    let mut obj = serde_json::Map::new();
    obj.insert("client_id".into(), serde_json::json!(config.client_id));
    if let Some(secret) = &config.client_secret {
        obj.insert("client_secret".into(), serde_json::json!(secret.expose()));
    }
    serde_json::to_vec_pretty(&serde_json::Value::Object(obj)).unwrap_or_default()
}

pub fn parse_oauth_client(bytes: &[u8]) -> Result<OAuthClientConfig, StorageError> {
    OAuthClientConfig::from_json(bytes).map_err(|error| match error {
        OAuthClientError::TooLarge => StorageError::TooLarge,
        OAuthClientError::Invalid => StorageError::Invalid,
    })
}

/// Reads an OAuth client file (`oauth-client.json` or env override) with strict
/// owner-only permissions. `Ok(None)` when absent.
pub fn load_oauth_client(path: &Path) -> Result<Option<OAuthClientConfig>, StorageError> {
    let Some(bytes) = read_owner_only(path, OAUTH_CLIENT_MAX_BYTES)? else {
        return Ok(None);
    };
    parse_oauth_client(&bytes).map(Some)
}

pub fn save_oauth_client(
    paths: &LinearPaths,
    config: &OAuthClientConfig,
) -> Result<(), StorageError> {
    write_private(
        &paths.dir(),
        &paths.oauth_client_file(),
        &oauth_client_file_json(config),
    )
}

/// Validates `source` and stores only `client_id` (+ optional `client_secret`) as
/// `oauth-client.json` (`0600`).
pub fn import_oauth_client(
    paths: &LinearPaths,
    source: &Path,
) -> Result<OAuthClientConfig, StorageError> {
    let bytes = fsutil::read_optional(source, OAUTH_CLIENT_MAX_BYTES)
        .map_err(io_error)?
        .ok_or(StorageError::Io)?;
    let config = parse_oauth_client(&bytes)?;
    save_oauth_client(paths, &config)?;
    Ok(config)
}

// ---------------------------------------------------------------------------
// OS advisory file locks: sync.lock & token.lock

fn open_lock_file(dir: &Path, path: &Path) -> Result<File, StorageError> {
    fsutil::ensure_private_dir(dir).map_err(|_| StorageError::Io)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(_) if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) => {
            return Err(StorageError::InsecurePermissions);
        }
        Err(_) => return Err(StorageError::Io),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().map_err(|_| StorageError::Io)?;
        if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(StorageError::InsecurePermissions);
        }
    }
    Ok(file)
}

/// Held for a whole sync run; released on drop.
#[derive(Debug)]
pub struct SyncLock {
    _file: File,
}

/// Non-blocking lock on `sync.lock`. `Ok(None)` when another run holds the lock.
pub fn try_lock_sync(paths: &LinearPaths) -> Result<Option<SyncLock>, StorageError> {
    let file = open_lock_file(&paths.dir(), &paths.sync_lock_file())?;
    match file.try_lock() {
        Ok(()) => Ok(Some(SyncLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(_)) => Err(StorageError::Io),
    }
}

/// Held while reading/rotating `token.json`; released on drop.
#[derive(Debug)]
pub struct TokenLock {
    _file: File,
}

/// Blocking OS advisory lock on `token.lock` to serialize refresh-token rotation.
pub fn lock_token(paths: &LinearPaths) -> Result<TokenLock, StorageError> {
    let file = open_lock_file(&paths.dir(), &paths.token_lock_file())?;
    file.lock().map_err(|_| StorageError::Io)?;
    Ok(TokenLock { _file: file })
}

/// Non-blocking lock on `token.lock`. `Ok(None)` when another holder owns it.
pub fn try_lock_token(paths: &LinearPaths) -> Result<Option<TokenLock>, StorageError> {
    let file = open_lock_file(&paths.dir(), &paths.token_lock_file())?;
    match file.try_lock() {
        Ok(()) => Ok(Some(TokenLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(_)) => Err(StorageError::Io),
    }
}

// ---------------------------------------------------------------------------
// sync.sqlite

const SCHEMA_V1: &str = "
CREATE TABLE cursors(
    scope_key TEXT PRIMARY KEY,
    cursor_at TEXT,
    full_synced_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE links(
    entity_type TEXT NOT NULL CHECK(entity_type IN ('project', 'issue')),
    linear_id TEXT NOT NULL,
    raven_item_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('active', 'out_of_scope', 'orphaned', 'error')),
    linear_updated_at TEXT,
    raven_updated_at TEXT NOT NULL,
    base_hashes TEXT NOT NULL,
    synced_labels TEXT NOT NULL DEFAULT '[]',
    last_synced_at TEXT NOT NULL,
    error_kind TEXT,
    error_count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(entity_type, linear_id),
    UNIQUE(entity_type, raven_item_id)
);
CREATE TABLE pending_inbound(
    entity_type TEXT NOT NULL CHECK(entity_type IN ('project', 'issue')),
    linear_id TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error_kind TEXT,
    next_attempt_at TEXT,
    PRIMARY KEY(entity_type, linear_id)
);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityType {
    Project,
    Issue,
}

impl EntityType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Issue => "issue",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "project" => Some(Self::Project),
            "issue" => Some(Self::Issue),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Active,
    OutOfScope,
    Orphaned,
    Error,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::OutOfScope => "out_of_scope",
            Self::Orphaned => "orphaned",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "out_of_scope" => Some(Self::OutOfScope),
            "orphaned" => Some(Self::Orphaned),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorRow {
    pub scope_key: String,
    pub cursor_at: Option<String>,
    pub full_synced_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRow {
    pub entity_type: EntityType,
    pub linear_id: String,
    pub raven_item_id: String,
    pub state: LinkState,
    pub linear_updated_at: Option<String>,
    pub raven_updated_at: String,
    pub base_hashes: String,
    pub synced_labels: Vec<String>,
    pub last_synced_at: String,
    pub error_kind: Option<String>,
    pub error_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInbound {
    pub entity_type: EntityType,
    pub linear_id: String,
    pub attempts: i64,
    pub last_error_kind: Option<String>,
    pub next_attempt_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCounts {
    pub total: u64,
    pub active: u64,
    pub out_of_scope: u64,
    pub orphaned: u64,
    pub error: u64,
    pub projects: u64,
    pub issues: u64,
}

/// The `sync.sqlite` connection.
pub struct SyncDb {
    conn: Connection,
}

impl fmt::Debug for SyncDb {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SyncDb")
    }
}

impl SyncDb {
    /// Opens (creating the directory and a 0600 file if needed) and migrates.
    pub fn open(paths: &LinearPaths) -> Result<Self, StorageError> {
        fsutil::ensure_private_dir(&paths.dir()).map_err(|_| StorageError::Io)?;
        let path = paths.sync_db();
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(StorageError::InsecurePermissions);
        }
        match fsutil::create_private_file(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(StorageError::Io),
        }
        fsutil::restrict_file(&path).map_err(|_| StorageError::Io)?;
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(db_error)?;
        Self::init(conn)
    }

    /// Read paths: `Ok(None)` when the file is absent (nothing is created); an
    /// existing older database is auto-migrated.
    pub fn open_existing(paths: &LinearPaths) -> Result<Option<Self>, StorageError> {
        let path = paths.sync_db();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(StorageError::InsecurePermissions);
            }
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(StorageError::Invalid),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StorageError::Io),
        }
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(db_error)?;
        Self::init(conn).map(Some)
    }

    /// In-memory database (tests and dry runs).
    pub fn in_memory() -> Result<Self, StorageError> {
        Self::init(Connection::open_in_memory().map_err(db_error)?)
    }

    fn init(conn: Connection) -> Result<Self, StorageError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(db_error)?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> Result<(), StorageError> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        match version {
            SYNC_DB_VERSION => Ok(()),
            0 => {
                let tx = self.conn.transaction().map_err(db_error)?;
                tx.execute_batch(SCHEMA_V1).map_err(db_error)?;
                tx.pragma_update(None, "user_version", SYNC_DB_VERSION)
                    .map_err(db_error)?;
                tx.commit().map_err(db_error)
            }
            _ => Err(StorageError::UnsupportedVersion),
        }
    }

    pub fn user_version(&self) -> Result<i64, StorageError> {
        self.conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)
    }

    /// Repository over the connection (each statement autocommits).
    pub fn repo(&self) -> Repo<'_> {
        Repo { conn: &self.conn }
    }

    /// Runs `f` in one transaction; committed only when `f` returns `Ok`.
    pub fn transaction<T>(
        &mut self,
        f: impl FnOnce(&Repo<'_>) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let tx = self.conn.transaction().map_err(db_error)?;
        let value = f(&Repo { conn: &tx })?;
        tx.commit().map_err(db_error)?;
        Ok(value)
    }
}

/// Removes `sync.sqlite` and its journal files.
pub fn delete_sync_db(paths: &LinearPaths) -> Result<(), StorageError> {
    let db = paths.sync_db();
    remove_if_exists(&db)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut name = db.clone().into_os_string();
        name.push(suffix);
        remove_if_exists(Path::new(&name))?;
    }
    Ok(())
}

fn format_time(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

const LINK_COLUMNS: &str = "entity_type, linear_id, raven_item_id, state, linear_updated_at, \
    raven_updated_at, base_hashes, synced_labels, last_synced_at, error_kind, error_count";

struct RawLink {
    entity_type: String,
    linear_id: String,
    raven_item_id: String,
    state: String,
    linear_updated_at: Option<String>,
    raven_updated_at: String,
    base_hashes: String,
    synced_labels: String,
    last_synced_at: String,
    error_kind: Option<String>,
    error_count: i64,
}

impl RawLink {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            entity_type: row.get(0)?,
            linear_id: row.get(1)?,
            raven_item_id: row.get(2)?,
            state: row.get(3)?,
            linear_updated_at: row.get(4)?,
            raven_updated_at: row.get(5)?,
            base_hashes: row.get(6)?,
            synced_labels: row.get(7)?,
            last_synced_at: row.get(8)?,
            error_kind: row.get(9)?,
            error_count: row.get(10)?,
        })
    }

    fn into_link(self) -> Result<LinkRow, StorageError> {
        let entity_type = EntityType::parse(&self.entity_type).ok_or(StorageError::Invalid)?;
        let state = LinkState::parse(&self.state).ok_or(StorageError::Invalid)?;
        let synced_labels: Vec<String> =
            serde_json::from_str(&self.synced_labels).map_err(|_| StorageError::Invalid)?;
        Ok(LinkRow {
            entity_type,
            linear_id: self.linear_id,
            raven_item_id: self.raven_item_id,
            state,
            linear_updated_at: self.linear_updated_at,
            raven_updated_at: self.raven_updated_at,
            base_hashes: self.base_hashes,
            synced_labels,
            last_synced_at: self.last_synced_at,
            error_kind: self.error_kind,
            error_count: self.error_count,
        })
    }
}

/// Typed access to the `sync.sqlite` tables.
pub struct Repo<'c> {
    conn: &'c Connection,
}

impl Repo<'_> {
    // -- cursors ------------------------------------------------------------

    pub fn cursor(&self, scope_key: &str) -> Result<Option<CursorRow>, StorageError> {
        self.conn
            .query_row(
                "SELECT scope_key, cursor_at, full_synced_at, updated_at FROM cursors WHERE scope_key = ?1",
                [scope_key],
                |row| {
                    Ok(CursorRow {
                        scope_key: row.get(0)?,
                        cursor_at: row.get(1)?,
                        full_synced_at: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
    }

    pub fn list_cursors(&self) -> Result<Vec<CursorRow>, StorageError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT scope_key, cursor_at, full_synced_at, updated_at FROM cursors ORDER BY scope_key",
            )
            .map_err(db_error)?;
        stmt.query_map([], |row| {
            Ok(CursorRow {
                scope_key: row.get(0)?,
                cursor_at: row.get(1)?,
                full_synced_at: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })
        .map_err(db_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error)
    }

    pub fn upsert_cursor(&self, row: &CursorRow) -> Result<(), StorageError> {
        if !valid_id(&row.scope_key) {
            return Err(StorageError::Validation { field: "scope_key" });
        }
        self.conn
            .execute(
                "INSERT INTO cursors(scope_key, cursor_at, full_synced_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(scope_key) DO UPDATE SET
                   cursor_at = excluded.cursor_at,
                   full_synced_at = excluded.full_synced_at,
                   updated_at = excluded.updated_at",
                params![
                    row.scope_key,
                    row.cursor_at,
                    row.full_synced_at,
                    row.updated_at
                ],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn set_cursor(
        &self,
        scope_key: &str,
        cursor_at: Option<&str>,
        full_synced: bool,
        now: OffsetDateTime,
    ) -> Result<(), StorageError> {
        if !valid_id(scope_key) {
            return Err(StorageError::Validation { field: "scope_key" });
        }
        let now = format_time(now);
        self.conn
            .execute(
                "INSERT INTO cursors(scope_key, cursor_at, full_synced_at, updated_at)
                 VALUES (?1, ?2, CASE WHEN ?3 THEN ?4 END, ?4)
                 ON CONFLICT(scope_key) DO UPDATE SET
                   cursor_at = excluded.cursor_at,
                   full_synced_at = CASE WHEN ?3 THEN ?4 ELSE cursors.full_synced_at END,
                   updated_at = ?4",
                params![scope_key, cursor_at, full_synced, now],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn clear_cursor(&self, scope_key: &str, now: OffsetDateTime) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE cursors SET cursor_at = NULL, updated_at = ?2 WHERE scope_key = ?1",
                params![scope_key, format_time(now)],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn clear_all_cursors(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM cursors", [])
            .map(|_| ())
            .map_err(db_error)
    }

    // -- links --------------------------------------------------------------

    pub fn links(&self, entity_type: Option<EntityType>) -> Result<Vec<LinkRow>, StorageError> {
        match entity_type {
            Some(kind) => self.query_links(
                &format!(
                    "SELECT {LINK_COLUMNS} FROM links WHERE entity_type = ?1 ORDER BY linear_id"
                ),
                [kind.as_str()],
            ),
            None => self.query_links(
                &format!("SELECT {LINK_COLUMNS} FROM links ORDER BY entity_type, linear_id"),
                [],
            ),
        }
    }

    pub fn link_by_linear(
        &self,
        entity_type: EntityType,
        linear_id: &str,
    ) -> Result<Option<LinkRow>, StorageError> {
        Ok(self
            .query_links(
                &format!(
                    "SELECT {LINK_COLUMNS} FROM links WHERE entity_type = ?1 AND linear_id = ?2"
                ),
                [entity_type.as_str(), linear_id],
            )?
            .pop())
    }

    pub fn link_by_raven(
        &self,
        entity_type: EntityType,
        raven_item_id: &str,
    ) -> Result<Option<LinkRow>, StorageError> {
        Ok(self
            .query_links(
                &format!(
                    "SELECT {LINK_COLUMNS} FROM links WHERE entity_type = ?1 AND raven_item_id = ?2"
                ),
                [entity_type.as_str(), raven_item_id],
            )?
            .pop())
    }

    fn query_links<P: rusqlite::Params>(
        &self,
        sql: &str,
        params: P,
    ) -> Result<Vec<LinkRow>, StorageError> {
        let mut statement = self.conn.prepare(sql).map_err(db_error)?;
        let rows = statement
            .query_map(params, RawLink::from_row)
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        rows.into_iter().map(RawLink::into_link).collect()
    }

    pub fn upsert_link(&self, link: &LinkRow) -> Result<(), StorageError> {
        if !valid_id(&link.linear_id) || !valid_id(&link.raven_item_id) {
            return Err(StorageError::Validation { field: "link" });
        }
        let synced_labels =
            serde_json::to_string(&link.synced_labels).map_err(|_| StorageError::Invalid)?;
        self.conn
            .execute(
                &format!(
                    "INSERT OR REPLACE INTO links({LINK_COLUMNS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
                ),
                params![
                    link.entity_type.as_str(),
                    link.linear_id,
                    link.raven_item_id,
                    link.state.as_str(),
                    link.linear_updated_at,
                    link.raven_updated_at,
                    link.base_hashes,
                    synced_labels,
                    link.last_synced_at,
                    link.error_kind,
                    link.error_count,
                ],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn delete_link(
        &self,
        entity_type: EntityType,
        linear_id: &str,
    ) -> Result<(), StorageError> {
        self.conn
            .execute(
                "DELETE FROM links WHERE entity_type = ?1 AND linear_id = ?2",
                [entity_type.as_str(), linear_id],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn record_link_error(
        &self,
        entity_type: EntityType,
        linear_id: &str,
        error_kind: &str,
        error_state_after: i64,
    ) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE links SET error_kind = ?3, error_count = error_count + 1,
                   state = CASE WHEN error_count + 1 >= ?4 AND state = 'active' THEN 'error' ELSE state END
                 WHERE entity_type = ?1 AND linear_id = ?2",
                params![entity_type.as_str(), linear_id, error_kind, error_state_after],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn clear_all_links(&self) -> Result<u64, StorageError> {
        let removed = self
            .conn
            .execute("DELETE FROM links", [])
            .map_err(db_error)?;
        Ok(removed as u64)
    }

    pub fn link_counts(&self) -> Result<LinkCounts, StorageError> {
        self.conn
            .query_row(
                "SELECT
                    COUNT(*),
                    COALESCE(SUM(state = 'active'), 0),
                    COALESCE(SUM(state = 'out_of_scope'), 0),
                    COALESCE(SUM(state = 'orphaned'), 0),
                    COALESCE(SUM(state = 'error' OR error_count > 0), 0),
                    COALESCE(SUM(entity_type = 'project'), 0),
                    COALESCE(SUM(entity_type = 'issue'), 0)
                 FROM links",
                [],
                |row| {
                    Ok(LinkCounts {
                        total: row.get::<_, i64>(0)?.max(0) as u64,
                        active: row.get::<_, i64>(1)?.max(0) as u64,
                        out_of_scope: row.get::<_, i64>(2)?.max(0) as u64,
                        orphaned: row.get::<_, i64>(3)?.max(0) as u64,
                        error: row.get::<_, i64>(4)?.max(0) as u64,
                        projects: row.get::<_, i64>(5)?.max(0) as u64,
                        issues: row.get::<_, i64>(6)?.max(0) as u64,
                    })
                },
            )
            .map_err(db_error)
    }

    // -- pending_inbound ----------------------------------------------------

    pub fn record_pending_failure(
        &self,
        entity_type: EntityType,
        linear_id: &str,
        error_kind: &str,
        next_attempt_at: OffsetDateTime,
    ) -> Result<i64, StorageError> {
        self.conn
            .query_row(
                "INSERT INTO pending_inbound(entity_type, linear_id, attempts, last_error_kind, next_attempt_at)
                 VALUES (?1, ?2, 1, ?3, ?4)
                 ON CONFLICT(entity_type, linear_id) DO UPDATE SET
                   attempts = pending_inbound.attempts + 1,
                   last_error_kind = excluded.last_error_kind,
                   next_attempt_at = excluded.next_attempt_at
                 RETURNING attempts",
                params![
                    entity_type.as_str(),
                    linear_id,
                    error_kind,
                    format_time(next_attempt_at)
                ],
                |row| row.get(0),
            )
            .map_err(db_error)
    }

    pub fn pending(
        &self,
        entity_type: Option<EntityType>,
    ) -> Result<Vec<PendingInbound>, StorageError> {
        type RawPendingRow = (String, String, i64, Option<String>, Option<String>);
        let rows: Vec<RawPendingRow> = match entity_type {
            Some(kind) => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT entity_type, linear_id, attempts, last_error_kind, next_attempt_at
                         FROM pending_inbound WHERE entity_type = ?1 ORDER BY linear_id",
                    )
                    .map_err(db_error)?;
                stmt.query_map([kind.as_str()], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .map_err(db_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_error)?
            }
            None => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT entity_type, linear_id, attempts, last_error_kind, next_attempt_at
                         FROM pending_inbound ORDER BY entity_type, linear_id",
                    )
                    .map_err(db_error)?;
                stmt.query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .map_err(db_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_error)?
            }
        };
        rows.into_iter()
            .map(
                |(et, linear_id, attempts, last_error_kind, next_attempt_at)| {
                    Ok(PendingInbound {
                        entity_type: EntityType::parse(&et).ok_or(StorageError::Invalid)?,
                        linear_id,
                        attempts,
                        last_error_kind,
                        next_attempt_at,
                    })
                },
            )
            .collect()
    }

    pub fn due_pending(&self, now: OffsetDateTime) -> Result<Vec<PendingInbound>, StorageError> {
        Ok(self
            .pending(None)?
            .into_iter()
            .filter(|row| row.attempts < PENDING_MAX_ATTEMPTS)
            .filter(|row| {
                row.next_attempt_at
                    .as_deref()
                    .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
                    .is_none_or(|at| at <= now)
            })
            .collect())
    }

    pub fn clear_pending(
        &self,
        entity_type: EntityType,
        linear_id: &str,
    ) -> Result<(), StorageError> {
        self.conn
            .execute(
                "DELETE FROM pending_inbound WHERE entity_type = ?1 AND linear_id = ?2",
                [entity_type.as_str(), linear_id],
            )
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn clear_all_pending(&self) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM pending_inbound", [])
            .map(|_| ())
            .map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use tempfile::TempDir;

    use super::*;

    fn paths() -> (TempDir, LinearPaths) {
        let dir = TempDir::new().unwrap();
        let paths = LinearPaths::new(dir.path());
        (dir, paths)
    }

    #[test]
    fn settings_defaults_roundtrip_and_validation() {
        let (_dir, paths) = paths();
        let defaults = load_settings(&paths).unwrap();
        assert!(!defaults.enabled);
        assert_eq!(defaults.poll_interval_secs, 300);
        assert_eq!(defaults.assignee_filter, AssigneeFilter::Me);
        assert!(!defaults.include_backlog);
        assert!(!defaults.include_triage);
        assert!(!defaults.include_completed_on_first_sync);
        assert!(defaults.sync_description);
        assert_eq!(defaults.title_format, TitleFormat::IdentifierPrefix);
        assert!(!paths.dir().exists(), "read must not create dir");

        let updated = update_settings(
            &paths,
            LinearSettingsUpdate {
                enabled: Some(true),
                poll_interval_secs: Some(120),
                team_ids: Some(vec!["team-1".into()]),
                assignee_filter: Some(AssigneeFilter::All),
                title_format: Some(TitleFormat::Plain),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(updated.enabled);
        assert_eq!(updated.poll_interval_secs, 120);
        assert_eq!(updated.team_ids, vec!["team-1"]);
        assert_eq!(updated.assignee_filter, AssigneeFilter::All);
        assert_eq!(updated.title_format, TitleFormat::Plain);
        assert_eq!(load_settings(&paths).unwrap(), updated);

        let err = update_settings(
            &paths,
            LinearSettingsUpdate {
                poll_interval_secs: Some(10),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            err,
            StorageError::Validation {
                field: "poll_interval_secs"
            }
        );

        // Unknown fields in settings.json are rejected.
        write_private(
            &paths.dir(),
            &paths.settings_file(),
            br#"{"version":1,"enabled":false,"poll_interval_secs":300,"team_ids":[],"assignee_filter":"me","project_ids":[],"include_backlog":false,"include_triage":false,"include_completed_on_first_sync":false,"sync_description":true,"title_format":"identifier_prefix","extra":1}"#,
        )
        .unwrap();
        assert_eq!(load_settings(&paths), Err(StorageError::Invalid));
    }

    #[test]
    fn state_and_token_roundtrip_and_redaction() {
        let (_dir, paths) = paths();
        assert_eq!(
            load_state(&paths).unwrap().connection_state,
            ConnectionState::Disconnected
        );
        let state = LinearState {
            connection_state: ConnectionState::Connected,
            viewer_id: Some("u1".into()),
            viewer_name: Some("Alice".into()),
            viewer_email: Some("a***@acme.com".into()),
            organization_name: Some("Acme".into()),
            workspace_url_key: Some("acme".into()),
            first_sync_completed_at: Some("2026-12-09T00:00:00Z".into()),
            last_sync: Some(LastSync {
                run_id: "r1".into(),
                trigger: "api".into(),
                started_at: "2026-12-09T00:00:00Z".into(),
                finished_at: Some("2026-12-09T00:00:02Z".into()),
                outcome: "ok".into(),
                counts: SyncCounts {
                    tasks_create: 3,
                    ..Default::default()
                },
                error_kind: None,
                error_message: None,
            }),
            reconcile_counter: 4,
        };
        save_state(&paths, &state).unwrap();
        assert_eq!(load_state(&paths).unwrap(), state);

        assert_eq!(load_token(&paths).unwrap(), None);
        let token = StoredToken::new(
            Secret::new("lin_rt_very_secret"),
            vec!["read".into()],
            "2026-12-09T00:00:00Z".into(),
        );
        assert!(!format!("{token:?}").contains("lin_rt_very_secret"));
        save_token(&paths, &token).unwrap();
        let loaded = load_token(&paths).unwrap().unwrap();
        assert_eq!(loaded.refresh_token.expose(), "lin_rt_very_secret");
        assert_eq!(loaded.scopes, vec!["read"]);

        delete_token(&paths).unwrap();
        assert_eq!(load_token(&paths).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_insecure_permissions_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let (_dir, paths) = paths();
        let token = StoredToken::new(
            Secret::new("lin_rt_secret"),
            vec!["read".into()],
            "2026-12-09T00:00:00Z".into(),
        );
        save_token(&paths, &token).unwrap();

        let dir_mode = fs::metadata(paths.dir()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let file_mode = fs::metadata(paths.token_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);

        // Chmod 0644 -> rejected.
        fs::set_permissions(paths.token_file(), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(load_token(&paths), Err(StorageError::InsecurePermissions));

        // Symlink -> rejected via O_NOFOLLOW.
        let target = paths.dir().join("real-token.json");
        fs::rename(paths.token_file(), &target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, paths.token_file()).unwrap();
        assert_eq!(load_token(&paths), Err(StorageError::InsecurePermissions));
    }

    #[test]
    fn token_lock_serializes_concurrent_holders() {
        let (_dir, paths) = paths();
        let guard = lock_token(&paths).unwrap();
        assert!(try_lock_token(&paths).unwrap().is_none());

        let paths_bg = paths.clone();
        let barrier = Arc::new(Barrier::new(2));
        let barrier_bg = Arc::clone(&barrier);
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        let active_bg = Arc::clone(&active);

        let handle = std::thread::spawn(move || {
            barrier_bg.wait();
            let _bg_guard = lock_token(&paths_bg).unwrap();
            // Main thread must have released before we enter.
            assert_eq!(active_bg.load(std::sync::atomic::Ordering::SeqCst), 0);
        });

        barrier.wait();
        std::thread::sleep(std::time::Duration::from_millis(20));
        active.store(0, std::sync::atomic::Ordering::SeqCst);
        drop(guard);
        handle.join().unwrap();

        // Sync lock also prevents double acquisition.
        let sync_guard = try_lock_sync(&paths).unwrap().unwrap();
        assert!(try_lock_sync(&paths).unwrap().is_none());
        drop(sync_guard);
        assert!(try_lock_sync(&paths).unwrap().is_some());
    }

    #[test]
    fn sync_db_crud_missing_read_tolerance_and_migration() {
        let (_dir, paths) = paths();
        // Missing DB -> Ok(None), does not create anything.
        assert!(SyncDb::open_existing(&paths).unwrap().is_none());
        assert!(!paths.dir().exists());

        // Pre-existing empty sqlite DB (user_version = 0) -> auto-migrated by open_existing.
        fsutil::ensure_private_dir(&paths.dir()).unwrap();
        {
            let raw = Connection::open(paths.sync_db()).unwrap();
            let v: i64 = raw
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, 0);
        }
        let db = SyncDb::open_existing(&paths).unwrap().unwrap();
        assert_eq!(db.user_version().unwrap(), SYNC_DB_VERSION);

        let repo = db.repo();
        let now = OffsetDateTime::parse("2026-12-09T10:00:00Z", &Rfc3339).unwrap();

        // Cursors CRUD.
        assert_eq!(repo.cursor("issues").unwrap(), None);
        repo.set_cursor("issues", Some("2026-12-09T09:59:00Z"), true, now)
            .unwrap();
        let cursor = repo.cursor("issues").unwrap().unwrap();
        assert_eq!(cursor.cursor_at.as_deref(), Some("2026-12-09T09:59:00Z"));
        assert!(cursor.full_synced_at.is_some());
        repo.clear_cursor("issues", now).unwrap();
        assert_eq!(repo.cursor("issues").unwrap().unwrap().cursor_at, None);

        // Links CRUD.
        let proj_link = LinkRow {
            entity_type: EntityType::Project,
            linear_id: "proj-1".into(),
            raven_item_id: "raven-p1".into(),
            state: LinkState::Active,
            linear_updated_at: Some("2026-12-09T09:00:00Z".into()),
            raven_updated_at: "2026-12-09T09:01:00Z".into(),
            base_hashes: r#"{"title":"h1"}"#.into(),
            synced_labels: vec![],
            last_synced_at: "2026-12-09T09:01:00Z".into(),
            error_kind: None,
            error_count: 0,
        };
        let issue_link = LinkRow {
            entity_type: EntityType::Issue,
            linear_id: "iss-1".into(),
            raven_item_id: "raven-i1".into(),
            state: LinkState::Active,
            linear_updated_at: Some("2026-12-09T09:00:00Z".into()),
            raven_updated_at: "2026-12-09T09:01:00Z".into(),
            base_hashes: r#"{"title":"h2"}"#.into(),
            synced_labels: vec!["bug".into(), "backend".into()],
            last_synced_at: "2026-12-09T09:01:00Z".into(),
            error_kind: None,
            error_count: 0,
        };
        repo.upsert_link(&proj_link).unwrap();
        repo.upsert_link(&issue_link).unwrap();

        assert_eq!(
            repo.link_by_linear(EntityType::Issue, "iss-1")
                .unwrap()
                .unwrap(),
            issue_link
        );
        assert_eq!(
            repo.link_by_raven(EntityType::Project, "raven-p1")
                .unwrap()
                .unwrap(),
            proj_link
        );

        repo.record_link_error(EntityType::Issue, "iss-1", "write_failed", 2)
            .unwrap();
        assert_eq!(
            repo.link_by_linear(EntityType::Issue, "iss-1")
                .unwrap()
                .unwrap()
                .state,
            LinkState::Active
        );
        repo.record_link_error(EntityType::Issue, "iss-1", "write_failed", 2)
            .unwrap();
        assert_eq!(
            repo.link_by_linear(EntityType::Issue, "iss-1")
                .unwrap()
                .unwrap()
                .state,
            LinkState::Error
        );

        let counts = repo.link_counts().unwrap();
        assert_eq!(counts.total, 2);
        assert_eq!(counts.active, 1);
        assert_eq!(counts.error, 1);
        assert_eq!(counts.projects, 1);
        assert_eq!(counts.issues, 1);

        // Pending inbound CRUD.
        let attempts = repo
            .record_pending_failure(EntityType::Issue, "iss-2", "network", now)
            .unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(repo.due_pending(now).unwrap().len(), 1);
        repo.clear_pending(EntityType::Issue, "iss-2").unwrap();
        assert!(repo.due_pending(now).unwrap().is_empty());

        drop(db);
        delete_sync_db(&paths).unwrap();
        assert!(SyncDb::open_existing(&paths).unwrap().is_none());
    }
}
