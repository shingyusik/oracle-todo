//! Linear GraphQL API client.
//!
//! The GraphQL endpoint is hard-coded to `https://api.linear.app/graphql`; the only
//! override is a test-only plain-http loopback base via `RAVEN_LINEAR_API_URL`
//! (see [`loopback_base`]). Errors are mapped to [`LinearApiError`] kinds and never
//! carry tokens, URLs, response bodies, or issue/project titles.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::header::{self, HeaderMap};
use reqwest::{StatusCode, Url};
use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer, Serialize};

use super::oauth::AccessToken;

pub const GRAPHQL_URL: &str = "https://api.linear.app/graphql";
/// Test-only override: plain `http://` loopback base serving `/graphql`, `/oauth/token`
/// and `/oauth/revoke`. Any other value is ignored.
pub const LINEAR_API_URL_ENV: &str = "RAVEN_LINEAR_API_URL";

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;
const MAX_RETRY_AFTER_SECS: u64 = 60 * 60;
const PAGE_SIZE: u32 = 100;
const MAX_TEAM_PAGES: usize = 20;
const MAX_ENTITY_PAGES: usize = 100;

pub type LinearFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, LinearApiError>> + Send + 'a>>;

/// Linear API errors. Display/Debug never contain tokens, issue/project titles, or raw bodies.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinearApiError {
    #[error("linear access token rejected")]
    Unauthorized,
    #[error("linear authorization grant is invalid or revoked")]
    InvalidGrant,
    #[error("linear request forbidden")]
    Forbidden,
    #[error("linear rate limit exceeded")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("linear graphql error: {code}")]
    GraphQl { code: String },
    #[error("linear server error")]
    Server,
    #[error("linear unreachable")]
    Network,
    #[error("linear response invalid")]
    InvalidResponse,
}

impl LinearApiError {
    /// Stable snake_case kind for logs and status JSON.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::InvalidGrant => "invalid_grant",
            Self::Forbidden => "forbidden",
            Self::RateLimited { .. } => "rate_limited",
            Self::GraphQl { .. } => "graphql_error",
            Self::Server => "server",
            Self::Network => "network",
            Self::InvalidResponse => "invalid_response",
        }
    }
}

pub trait LinearApi: Send + Sync {
    fn fetch_viewer<'a>(&'a self, token: &'a AccessToken) -> LinearFuture<'a, LinearViewer>;

    fn list_teams<'a>(&'a self, token: &'a AccessToken) -> LinearFuture<'a, Vec<LinearTeam>>;

    fn list_projects<'a>(
        &'a self,
        token: &'a AccessToken,
        filter: ProjectQuery,
    ) -> LinearFuture<'a, Vec<LinearProject>>;

    fn list_issues<'a>(
        &'a self,
        token: &'a AccessToken,
        filter: IssueQuery,
    ) -> LinearFuture<'a, Vec<LinearIssue>>;
}

// ---------------------------------------------------------------------------
// Public domain types

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearViewer {
    pub id: String,
    pub name: String,
    pub display_name: Option<String>,
    pub email_redacted: Option<String>,
    pub organization_name: Option<String>,
    pub organization_url_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LinearTeam {
    pub id: String,
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LinearProjectStatus {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearProject {
    pub id: String,
    pub name: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub url: String,
    pub target_date: Option<String>,
    pub status: Option<LinearProjectStatus>,
    pub state: Option<String>,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub trashed: bool,
    pub team_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LinearWorkflowState {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LinearLabel {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub description: Option<String>,
    pub url: String,
    pub priority: i32,
    pub due_date: Option<String>,
    pub state: Option<LinearWorkflowState>,
    pub project_id: Option<String>,
    pub team_id: Option<String>,
    pub assignee_id: Option<String>,
    pub labels: Vec<LinearLabel>,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub trashed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectQuery {
    pub team_ids: Vec<String>,
    pub updated_after: Option<String>,
    pub include_archived: bool,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueQuery {
    pub team_ids: Vec<String>,
    pub assignee_id: Option<String>,
    pub project_ids: Vec<String>,
    pub updated_after: Option<String>,
    pub include_archived: bool,
    pub ids: Vec<String>,
}

// ---------------------------------------------------------------------------
// Shared HTTP plumbing (also used by `oauth`)

/// Validates a test-only override: `http://` loopback (`127.0.0.1`, `localhost`, `[::1]`),
/// no credentials, query, or fragment. Returns the base without a trailing slash.
pub(crate) fn loopback_base(base: &str) -> Option<String> {
    let url = Url::parse(base).ok()?;
    let host = url.host_str()?;
    let loopback = host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if url.scheme() != "http"
        || !loopback
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn http_client(timeout: Duration) -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT.min(timeout))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("raven")
        .build()?)
}

/// Sends a request and returns `(status, headers, body)` on 2xx or a mapped error.
pub(crate) async fn execute(
    request: reqwest::RequestBuilder,
    cap: usize,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), LinearApiError> {
    let response = request.send().await.map_err(|_| LinearApiError::Network)?;
    let status = response.status();
    let headers = response.headers().clone();
    if status.is_success() {
        let body = read_capped(response, cap)
            .await?
            .ok_or(LinearApiError::InvalidResponse)?;
        return Ok((status, headers, body));
    }
    let body = read_capped(response, MAX_ERROR_BYTES)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    Err(map_http_error(status, &headers, &body))
}

/// `Ok(None)` when the body exceeds `cap`.
async fn read_capped(
    mut response: reqwest::Response,
    cap: usize,
) -> Result<Option<Vec<u8>>, LinearApiError> {
    if response
        .content_length()
        .is_some_and(|length| length > cap as u64)
    {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| LinearApiError::Network)?
    {
        if body.len() + chunk.len() > cap {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

#[derive(Deserialize)]
struct OAuthErrorBody {
    #[serde(default)]
    error: Option<String>,
}

pub(crate) fn map_http_error(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> LinearApiError {
    match status.as_u16() {
        400 => {
            if serde_json::from_slice::<OAuthErrorBody>(body)
                .ok()
                .and_then(|err| err.error)
                .is_some_and(|code| code == "invalid_grant")
            {
                return LinearApiError::InvalidGrant;
            }
            if let Ok(envelope) = serde_json::from_slice::<GraphQlErrorOnly>(body)
                && !envelope.errors.is_empty()
            {
                return map_graphql_errors(&envelope.errors, headers);
            }
            LinearApiError::InvalidResponse
        }
        401 => LinearApiError::Unauthorized,
        403 => LinearApiError::Forbidden,
        429 => LinearApiError::RateLimited {
            retry_after_secs: retry_after_secs(headers),
        },
        500..=599 => LinearApiError::Server,
        _ => LinearApiError::InvalidResponse,
    }
}

/// Delay-seconds form only; HTTP-date values are ignored. Capped at one hour.
fn retry_after_secs(headers: &HeaderMap) -> Option<u64> {
    let seconds = headers
        .get(header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(seconds.min(MAX_RETRY_AFTER_SECS))
}

pub(crate) fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, LinearApiError> {
    serde_json::from_slice(body).map_err(|_| LinearApiError::InvalidResponse)
}

fn sanitize_error_code(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "GRAPHQL_ERROR".to_owned();
    };
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        trimmed.to_owned()
    } else {
        "GRAPHQL_ERROR".to_owned()
    }
}

fn redact_email(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return "[REDACTED]".to_owned();
    };
    if local.is_empty() || domain.is_empty() {
        return "[REDACTED]".to_owned();
    }
    let first = local.chars().next().unwrap_or('*');
    format!("{first}***@{domain}")
}

// ---------------------------------------------------------------------------
// GraphQL wire types & queries

const VIEWER_QUERY: &str =
    "query Viewer { viewer { id name displayName email organization { name urlKey } } }";

const TEAMS_QUERY: &str = "query Teams($first: Int!, $after: String) { \
  teams(first: $first, after: $after) { \
    nodes { id key name } \
    pageInfo { hasNextPage endCursor } \
  } \
}";

const PROJECTS_QUERY: &str = "query Projects($first: Int!, $after: String, $includeArchived: Boolean, $filter: ProjectFilter) { \
  projects(first: $first, after: $after, includeArchived: $includeArchived, filter: $filter) { \
    nodes { \
      id name summary description url targetDate \
      status { id name type } \
      state updatedAt archivedAt trashed \
      teams { nodes { id } } \
    } \
    pageInfo { hasNextPage endCursor } \
  } \
}";

const ISSUES_QUERY: &str = "query Issues($first: Int!, $after: String, $includeArchived: Boolean, $filter: IssueFilter) { \
  issues(first: $first, after: $after, includeArchived: $includeArchived, filter: $filter) { \
    nodes { \
      id identifier title description url priority dueDate \
      state { id name type } \
      project { id } \
      team { id } \
      assignee { id } \
      labels { nodes { id name } } \
      updatedAt archivedAt trashed \
    } \
    pageInfo { hasNextPage endCursor } \
  } \
}";

#[derive(Serialize)]
struct GraphQlRequest<'a> {
    query: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    variables: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct GraphQlResponse<T> {
    data: Option<T>,
    #[serde(default)]
    errors: Vec<GraphQlErrorEntry>,
}

#[derive(Deserialize)]
struct GraphQlErrorOnly {
    #[serde(default)]
    errors: Vec<GraphQlErrorEntry>,
}

#[derive(Deserialize)]
struct GraphQlErrorEntry {
    #[serde(default)]
    extensions: Option<GraphQlErrorExtensions>,
}

#[derive(Deserialize)]
struct GraphQlErrorExtensions {
    #[serde(default)]
    code: Option<String>,
}

fn map_graphql_errors(errors: &[GraphQlErrorEntry], headers: &HeaderMap) -> LinearApiError {
    for err in errors {
        let code = err.extensions.as_ref().and_then(|ext| ext.code.as_deref());
        match code {
            Some("AUTHENTICATION_ERROR") => return LinearApiError::Unauthorized,
            Some("RATELIMITED") => {
                return LinearApiError::RateLimited {
                    retry_after_secs: retry_after_secs(headers),
                };
            }
            Some("FORBIDDEN") => return LinearApiError::Forbidden,
            _ => {}
        }
    }
    let first_code = errors
        .first()
        .and_then(|err| err.extensions.as_ref())
        .and_then(|ext| ext.code.as_deref());
    LinearApiError::GraphQl {
        code: sanitize_error_code(first_code),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_next_page: bool,
    #[serde(default)]
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct IdNode {
    id: String,
}

#[derive(Deserialize)]
struct IdConnection {
    #[serde(default)]
    nodes: Vec<IdNode>,
}

#[derive(Deserialize)]
struct LabelConnection {
    #[serde(default)]
    nodes: Vec<LinearLabel>,
}

#[derive(Deserialize)]
struct ViewerData {
    viewer: RawViewer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawViewer {
    id: String,
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    organization: Option<RawOrganization>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOrganization {
    name: String,
    #[serde(default)]
    url_key: Option<String>,
}

#[derive(Deserialize)]
struct TeamsData {
    teams: TeamsConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TeamsConnection {
    #[serde(default)]
    nodes: Vec<LinearTeam>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
struct ProjectsData {
    projects: ProjectsConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectsConnection {
    #[serde(default)]
    nodes: Vec<RawProject>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProject {
    id: String,
    name: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    description: Option<String>,
    url: String,
    #[serde(default)]
    target_date: Option<String>,
    #[serde(default)]
    status: Option<LinearProjectStatus>,
    #[serde(default)]
    state: Option<String>,
    updated_at: String,
    #[serde(default)]
    archived_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_bool")]
    trashed: bool,
    #[serde(default)]
    teams: Option<IdConnection>,
}

impl From<RawProject> for LinearProject {
    fn from(raw: RawProject) -> Self {
        Self {
            id: raw.id,
            name: raw.name,
            summary: raw.summary,
            description: raw.description,
            url: raw.url,
            target_date: raw.target_date,
            status: raw.status,
            state: raw.state,
            updated_at: raw.updated_at,
            archived_at: raw.archived_at,
            trashed: raw.trashed,
            team_ids: raw
                .teams
                .map(|c| c.nodes.into_iter().map(|n| n.id).collect())
                .unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
struct IssuesData {
    issues: IssuesConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssuesConnection {
    #[serde(default)]
    nodes: Vec<RawIssue>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssue {
    id: String,
    identifier: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    url: String,
    #[serde(default, deserialize_with = "deserialize_priority")]
    priority: i32,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    state: Option<LinearWorkflowState>,
    #[serde(default)]
    project: Option<IdNode>,
    #[serde(default)]
    team: Option<IdNode>,
    #[serde(default)]
    assignee: Option<IdNode>,
    #[serde(default)]
    labels: Option<LabelConnection>,
    updated_at: String,
    #[serde(default)]
    archived_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_bool")]
    trashed: bool,
}

impl From<RawIssue> for LinearIssue {
    fn from(raw: RawIssue) -> Self {
        Self {
            id: raw.id,
            identifier: raw.identifier,
            title: raw.title,
            description: raw.description,
            url: raw.url,
            priority: raw.priority,
            due_date: raw.due_date,
            state: raw.state,
            project_id: raw.project.map(|n| n.id),
            team_id: raw.team.map(|n| n.id),
            assignee_id: raw.assignee.map(|n| n.id),
            labels: raw.labels.map(|c| c.nodes).unwrap_or_default(),
            updated_at: raw.updated_at,
            archived_at: raw.archived_at,
            trashed: raw.trashed,
        }
    }
}

fn deserialize_null_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

fn deserialize_priority<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(0),
        Some(serde_json::Value::Number(num)) => {
            if let Some(i) = num.as_i64() {
                i32::try_from(i).map_err(|_| de::Error::custom("priority out of range"))
            } else if let Some(f) = num.as_f64() {
                Ok(f.round() as i32)
            } else {
                Err(de::Error::custom("invalid priority number"))
            }
        }
        _ => Err(de::Error::custom("expected numeric priority")),
    }
}

// ---------------------------------------------------------------------------
// HTTP GraphQL implementation

pub struct LinearGraphqlHttp {
    client: reqwest::Client,
    graphql_url: String,
}

impl LinearGraphqlHttp {
    pub fn new() -> anyhow::Result<Self> {
        Self::with_url(GRAPHQL_URL, REQUEST_TIMEOUT)
    }

    /// Honors a valid loopback override value of [`LINEAR_API_URL_ENV`] (`<base>/graphql`).
    pub fn from_env(api_url: Option<String>) -> anyhow::Result<Self> {
        match api_url.as_deref().and_then(loopback_base) {
            Some(base) => Self::with_url(&format!("{base}/graphql"), REQUEST_TIMEOUT),
            None => Self::new(),
        }
    }

    pub(crate) fn with_url(graphql_url: &str, timeout: Duration) -> anyhow::Result<Self> {
        Ok(Self {
            client: http_client(timeout)?,
            graphql_url: graphql_url.to_owned(),
        })
    }

    async fn query<T: DeserializeOwned>(
        &self,
        token: &AccessToken,
        query: &str,
        variables: Option<serde_json::Value>,
    ) -> Result<T, LinearApiError> {
        let payload = serde_json::to_vec(&GraphQlRequest { query, variables })
            .map_err(|_| LinearApiError::InvalidResponse)?;
        let request = self
            .client
            .post(&self.graphql_url)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", token.secret().expose()),
            )
            .body(payload);
        let (_, headers, body) = execute(request, MAX_RESPONSE_BYTES).await?;
        let envelope: GraphQlResponse<T> = parse_json(&body)?;
        if !envelope.errors.is_empty() {
            return Err(map_graphql_errors(&envelope.errors, &headers));
        }
        envelope.data.ok_or(LinearApiError::InvalidResponse)
    }

    async fn fetch_viewer_impl(&self, token: &AccessToken) -> Result<LinearViewer, LinearApiError> {
        let data: ViewerData = self.query(token, VIEWER_QUERY, None).await?;
        let (organization_name, organization_url_key) = match data.viewer.organization {
            Some(org) => (Some(org.name), org.url_key),
            None => (None, None),
        };
        Ok(LinearViewer {
            id: data.viewer.id,
            name: data.viewer.name,
            display_name: data.viewer.display_name,
            email_redacted: data.viewer.email.as_deref().map(redact_email),
            organization_name,
            organization_url_key,
        })
    }

    async fn list_teams_impl(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<LinearTeam>, LinearApiError> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TEAM_PAGES {
            let vars = serde_json::json!({
                "first": PAGE_SIZE,
                "after": cursor,
            });
            let data: TeamsData = self.query(token, TEAMS_QUERY, Some(vars)).await?;
            all.extend(data.teams.nodes);
            if !data.teams.page_info.has_next_page {
                return Ok(all);
            }
            let next = data
                .teams
                .page_info
                .end_cursor
                .filter(|c| !c.is_empty())
                .ok_or(LinearApiError::InvalidResponse)?;
            if cursor.as_deref() == Some(next.as_str()) {
                return Err(LinearApiError::InvalidResponse);
            }
            cursor = Some(next);
        }
        Ok(all)
    }

    async fn list_projects_impl(
        &self,
        token: &AccessToken,
        filter: ProjectQuery,
    ) -> Result<Vec<LinearProject>, LinearApiError> {
        let filter_obj = build_project_filter(&filter);
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_ENTITY_PAGES {
            let mut vars = serde_json::Map::new();
            vars.insert("first".into(), serde_json::json!(PAGE_SIZE));
            if let Some(after) = &cursor {
                vars.insert("after".into(), serde_json::json!(after));
            }
            vars.insert(
                "includeArchived".into(),
                serde_json::json!(filter.include_archived),
            );
            if let Some(f) = &filter_obj {
                vars.insert("filter".into(), f.clone());
            }
            let data: ProjectsData = self
                .query(token, PROJECTS_QUERY, Some(serde_json::Value::Object(vars)))
                .await?;
            all.extend(data.projects.nodes.into_iter().map(LinearProject::from));
            if !data.projects.page_info.has_next_page {
                return Ok(all);
            }
            let next = data
                .projects
                .page_info
                .end_cursor
                .filter(|c| !c.is_empty())
                .ok_or(LinearApiError::InvalidResponse)?;
            if cursor.as_deref() == Some(next.as_str()) {
                return Err(LinearApiError::InvalidResponse);
            }
            cursor = Some(next);
        }
        Ok(all)
    }

    async fn list_issues_impl(
        &self,
        token: &AccessToken,
        filter: IssueQuery,
    ) -> Result<Vec<LinearIssue>, LinearApiError> {
        let filter_obj = build_issue_filter(&filter);
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_ENTITY_PAGES {
            let mut vars = serde_json::Map::new();
            vars.insert("first".into(), serde_json::json!(PAGE_SIZE));
            if let Some(after) = &cursor {
                vars.insert("after".into(), serde_json::json!(after));
            }
            vars.insert(
                "includeArchived".into(),
                serde_json::json!(filter.include_archived),
            );
            if let Some(f) = &filter_obj {
                vars.insert("filter".into(), f.clone());
            }
            let data: IssuesData = self
                .query(token, ISSUES_QUERY, Some(serde_json::Value::Object(vars)))
                .await?;
            all.extend(data.issues.nodes.into_iter().map(LinearIssue::from));
            if !data.issues.page_info.has_next_page {
                return Ok(all);
            }
            let next = data
                .issues
                .page_info
                .end_cursor
                .filter(|c| !c.is_empty())
                .ok_or(LinearApiError::InvalidResponse)?;
            if cursor.as_deref() == Some(next.as_str()) {
                return Err(LinearApiError::InvalidResponse);
            }
            cursor = Some(next);
        }
        Ok(all)
    }
}

fn build_project_filter(query: &ProjectQuery) -> Option<serde_json::Value> {
    let mut map = serde_json::Map::new();
    if !query.team_ids.is_empty() {
        map.insert(
            "accessibleTeams".into(),
            serde_json::json!({ "id": { "in": query.team_ids } }),
        );
    }
    if let Some(updated_after) = &query.updated_after {
        map.insert(
            "updatedAt".into(),
            serde_json::json!({ "gte": updated_after }),
        );
    }
    if !query.ids.is_empty() {
        map.insert("id".into(), serde_json::json!({ "in": query.ids }));
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map))
    }
}

fn build_issue_filter(query: &IssueQuery) -> Option<serde_json::Value> {
    let mut map = serde_json::Map::new();
    if !query.team_ids.is_empty() {
        map.insert(
            "team".into(),
            serde_json::json!({ "id": { "in": query.team_ids } }),
        );
    }
    if let Some(assignee_id) = &query.assignee_id {
        map.insert(
            "assignee".into(),
            serde_json::json!({ "id": { "eq": assignee_id } }),
        );
    }
    if !query.project_ids.is_empty() {
        map.insert(
            "project".into(),
            serde_json::json!({ "id": { "in": query.project_ids } }),
        );
    }
    if let Some(updated_after) = &query.updated_after {
        map.insert(
            "updatedAt".into(),
            serde_json::json!({ "gte": updated_after }),
        );
    }
    if !query.ids.is_empty() {
        map.insert("id".into(), serde_json::json!({ "in": query.ids }));
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map))
    }
}

impl LinearApi for LinearGraphqlHttp {
    fn fetch_viewer<'a>(&'a self, token: &'a AccessToken) -> LinearFuture<'a, LinearViewer> {
        Box::pin(self.fetch_viewer_impl(token))
    }

    fn list_teams<'a>(&'a self, token: &'a AccessToken) -> LinearFuture<'a, Vec<LinearTeam>> {
        Box::pin(self.list_teams_impl(token))
    }

    fn list_projects<'a>(
        &'a self,
        token: &'a AccessToken,
        filter: ProjectQuery,
    ) -> LinearFuture<'a, Vec<LinearProject>> {
        Box::pin(self.list_projects_impl(token, filter))
    }

    fn list_issues<'a>(
        &'a self,
        token: &'a AccessToken,
        filter: IssueQuery,
    ) -> LinearFuture<'a, Vec<LinearIssue>> {
        Box::pin(self.list_issues_impl(token, filter))
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug)]
    pub(crate) struct Recorded {
        pub head: String,
        pub body: String,
    }

    impl Recorded {
        pub(crate) fn request_line(&self) -> &str {
            self.head.lines().next().unwrap_or_default()
        }

        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name).then(|| value.trim())
            })
        }
    }

    pub(crate) type Served = tokio::task::JoinHandle<Vec<Recorded>>;

    pub(crate) fn response(status: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut out = format!("HTTP/1.1 {status}\r\n");
        for (name, value) in headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        out
    }

    pub(crate) fn ok(body: &str) -> String {
        response("200 OK", &[], body)
    }

    pub(crate) async fn serve(responses: Vec<String>) -> (String, Served) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut recorded = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 8192];
                let head_end = loop {
                    if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    let read = stream.read(&mut buffer).await.unwrap();
                    assert!(read > 0, "client closed before headers");
                    request.extend_from_slice(&buffer[..read]);
                };
                let head = String::from_utf8_lossy(&request[..head_end]).into_owned();
                let length = head
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while request.len() < head_end + length {
                    let read = stream.read(&mut buffer).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let body = String::from_utf8_lossy(&request[head_end..]).into_owned();
                stream.write_all(response.as_bytes()).await.ok();
                stream.shutdown().await.ok();
                recorded.push(Recorded { head, body });
            }
            recorded
        });
        (base, handle)
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{ok, response, serve};
    use super::*;
    use crate::linear::secret::Secret;

    fn token() -> AccessToken {
        AccessToken::new(Secret::new("lin_oauth_secret_token"))
    }

    async fn client(responses: Vec<String>) -> (LinearGraphqlHttp, fake::Served) {
        let (base, handle) = serve(responses).await;
        let client =
            LinearGraphqlHttp::with_url(&format!("{base}/graphql"), Duration::from_secs(5))
                .unwrap();
        (client, handle)
    }

    #[test]
    fn loopback_base_accepts_only_plain_http_loopback() {
        assert_eq!(
            loopback_base("http://127.0.0.1:9000/"),
            Some("http://127.0.0.1:9000".into())
        );
        assert_eq!(
            loopback_base("http://localhost:8080"),
            Some("http://localhost:8080".into())
        );
        assert_eq!(
            loopback_base("http://[::1]:4321"),
            Some("http://[::1]:4321".into())
        );
        for rejected in [
            "https://127.0.0.1:9000",
            "https://api.linear.app",
            "http://evil.example:8080",
            "http://192.168.1.10:8080",
            "http://user:pass@127.0.0.1:8080",
            "http://127.0.0.1:8080?x=1",
            "http://127.0.0.1:8080#frag",
            "not-a-url",
        ] {
            assert_eq!(loopback_base(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn from_env_ignores_non_loopback_overrides() {
        let real = LinearGraphqlHttp::from_env(Some("https://evil.example".into())).unwrap();
        assert_eq!(real.graphql_url, GRAPHQL_URL);
        let fake = LinearGraphqlHttp::from_env(Some("http://127.0.0.1:9".into())).unwrap();
        assert_eq!(fake.graphql_url, "http://127.0.0.1:9/graphql");
    }

    #[tokio::test]
    async fn fetch_viewer_parses_fields_and_redacts_email() {
        let body = r#"{"data":{"viewer":{"id":"u1","name":"Alice Kim","displayName":"alice","email":"alice@example.com","organization":{"name":"Acme"}}}}"#;
        let (client, handle) = client(vec![ok(body)]).await;

        let viewer = client.fetch_viewer(&token()).await.unwrap();
        assert_eq!(viewer.id, "u1");
        assert_eq!(viewer.name, "Alice Kim");
        assert_eq!(viewer.display_name.as_deref(), Some("alice"));
        assert_eq!(viewer.email_redacted.as_deref(), Some("a***@example.com"));
        assert_eq!(viewer.organization_name.as_deref(), Some("Acme"));

        let recorded = handle.await.unwrap().remove(0);
        assert!(recorded.request_line().starts_with("POST /graphql "));
        assert_eq!(
            recorded.header("authorization"),
            Some("Bearer lin_oauth_secret_token")
        );
    }

    #[tokio::test]
    async fn list_projects_paginates_across_multiple_pages() {
        let page1 = r#"{"data":{"projects":{"nodes":[{"id":"p1","name":"Alpha","summary":"S1","description":"D1","url":"https://linear.app/acme/project/alpha","targetDate":"2026-12-31","status":{"id":"st1","name":"In Progress","type":"started"},"state":"started","updatedAt":"2026-12-01T00:00:00Z","archivedAt":null,"trashed":false,"teams":{"nodes":[{"id":"t1"}]}}],"pageInfo":{"hasNextPage":true,"endCursor":"cur-1"}}}}"#;
        let page2 = r#"{"data":{"projects":{"nodes":[{"id":"p2","name":"Beta","summary":null,"description":null,"url":"https://linear.app/acme/project/beta","targetDate":null,"status":null,"state":"planned","updatedAt":"2026-12-02T00:00:00Z","archivedAt":null,"trashed":null,"teams":{"nodes":[{"id":"t1"},{"id":"t2"}]}}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}"#;
        let (client, handle) = client(vec![ok(page1), ok(page2)]).await;

        let projects = client
            .list_projects(
                &token(),
                ProjectQuery {
                    team_ids: vec!["t1".into()],
                    updated_after: Some("2026-11-01T00:00:00Z".into()),
                    include_archived: true,
                    ids: vec![],
                },
            )
            .await
            .unwrap();

        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].id, "p1");
        assert_eq!(projects[0].team_ids, vec!["t1"]);
        assert_eq!(
            projects[0].status.as_ref().map(|s| s.kind.as_str()),
            Some("started")
        );
        assert_eq!(projects[1].id, "p2");
        assert!(!projects[1].trashed);
        assert_eq!(projects[1].team_ids, vec!["t1", "t2"]);

        let recorded = handle.await.unwrap();
        assert_eq!(recorded.len(), 2);
        let req1: serde_json::Value = serde_json::from_str(&recorded[0].body).unwrap();
        let req2: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
        assert!(req1["variables"].get("after").is_none());
        assert_eq!(req1["variables"]["includeArchived"], true);
        assert_eq!(
            req1["variables"]["filter"]["accessibleTeams"]["id"]["in"],
            serde_json::json!(["t1"])
        );
        assert_eq!(req2["variables"]["after"], "cur-1");
    }

    #[tokio::test]
    async fn list_issues_paginates_and_sends_filters() {
        let page1 = r#"{"data":{"issues":{"nodes":[{"id":"i1","identifier":"ENG-1","title":"Fix bug","description":"Details","url":"https://linear.app/acme/issue/ENG-1","priority":2,"dueDate":"2026-12-15","state":{"id":"s1","name":"In Progress","type":"started"},"project":{"id":"p1"},"team":{"id":"t1"},"assignee":{"id":"u1"},"labels":{"nodes":[{"id":"l1","name":"bug"}]},"updatedAt":"2026-12-01T00:00:00Z","archivedAt":null,"trashed":false}],"pageInfo":{"hasNextPage":true,"endCursor":"ic-1"}}}}"#;
        let page2 = r#"{"data":{"issues":{"nodes":[{"id":"i2","identifier":"ENG-2","title":"Add docs","description":null,"url":"https://linear.app/acme/issue/ENG-2","priority":0,"dueDate":null,"state":{"id":"s2","name":"Todo","type":"unstarted"},"project":null,"team":{"id":"t1"},"assignee":{"id":"u1"},"labels":{"nodes":[]},"updatedAt":"2026-12-02T00:00:00Z","archivedAt":null,"trashed":false}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}"#;
        let (client, handle) = client(vec![ok(page1), ok(page2)]).await;

        let issues = client
            .list_issues(
                &token(),
                IssueQuery {
                    team_ids: vec!["t1".into()],
                    assignee_id: Some("u1".into()),
                    project_ids: vec!["p1".into()],
                    updated_after: Some("2026-11-01T00:00:00Z".into()),
                    include_archived: false,
                    ids: vec!["i1".into(), "i2".into()],
                },
            )
            .await
            .unwrap();

        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].identifier, "ENG-1");
        assert_eq!(issues[0].priority, 2);
        assert_eq!(issues[0].labels.len(), 1);
        assert_eq!(issues[0].labels[0].name, "bug");
        assert_eq!(issues[1].identifier, "ENG-2");
        assert_eq!(issues[1].project_id, None);

        let recorded = handle.await.unwrap();
        assert_eq!(recorded.len(), 2);
        let req1: serde_json::Value = serde_json::from_str(&recorded[0].body).unwrap();
        assert_eq!(req1["variables"]["filter"]["assignee"]["id"]["eq"], "u1");
        assert_eq!(
            req1["variables"]["filter"]["project"]["id"]["in"],
            serde_json::json!(["p1"])
        );
        assert_eq!(
            req1["variables"]["filter"]["id"]["in"],
            serde_json::json!(["i1", "i2"])
        );
        let req2: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
        assert_eq!(req2["variables"]["after"], "ic-1");
    }

    #[tokio::test]
    async fn maps_401_429_and_graphql_errors_without_leaking_titles_or_tokens() {
        let (client, _handle) = client(vec![
            response(
                "401 Unauthorized",
                &[],
                r#"{"error":"lin_oauth_secret_token invalid for Secret Issue Title"}"#,
            ),
            response("429 Too Many Requests", &[("Retry-After", "45")], r#"{}"#),
            ok(
                r#"{"errors":[{"message":"Failed on Confidential Project Title with token lin_oauth_secret_token","extensions":{"code":"INTERNAL_ERROR"}}]}"#,
            ),
            ok(
                r#"{"errors":[{"message":"Auth failed","extensions":{"code":"AUTHENTICATION_ERROR"}}]}"#,
            ),
            ok(
                r#"{"errors":[{"message":"Slow down","extensions":{"code":"RATELIMITED"}}]}"#,
            ),
        ])
        .await;

        let e401 = client.list_teams(&token()).await.unwrap_err();
        assert_eq!(e401, LinearApiError::Unauthorized);

        let e429 = client.list_teams(&token()).await.unwrap_err();
        assert_eq!(
            e429,
            LinearApiError::RateLimited {
                retry_after_secs: Some(45)
            }
        );

        let egql = client.list_teams(&token()).await.unwrap_err();
        assert_eq!(
            egql,
            LinearApiError::GraphQl {
                code: "INTERNAL_ERROR".into()
            }
        );
        let formatted = format!("{e401} {e401:?} {egql} {egql:?}");
        for leaked in [
            "lin_oauth_secret_token",
            "Secret Issue Title",
            "Confidential Project Title",
        ] {
            assert!(!formatted.contains(leaked), "leaked {leaked}: {formatted}");
        }

        let eauth = client.list_teams(&token()).await.unwrap_err();
        assert_eq!(eauth, LinearApiError::Unauthorized);

        let erate = client.list_teams(&token()).await.unwrap_err();
        assert_eq!(
            erate,
            LinearApiError::RateLimited {
                retry_after_secs: None
            }
        );
    }
}
