//! `/api/v1/integrations/linear*` on the UI and standalone API routers (never MCP)
//! and the unauthenticated UI-only loopback OAuth callback (`/__raven/linear/callback`).
//! Every response includes `Cache-Control: no-store`; POST/PUT require exact Origin
//! and `X-Raven-Integration: 1`.

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::ApiError;
use crate::linear::{
    AssigneeFilter, Linear, LinearError, LinearSettingsUpdate, SyncOptions, TitleFormat, Trigger,
    parse_callback_query,
};
use crate::system::ResolvedUiOrigin;

const INTEGRATION_HEADER: HeaderName = HeaderName::from_static("x-raven-integration");
const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone)]
struct RouteState {
    linear: Linear,
    /// Loopback OAuth redirect URI; `Some` only on the UI listener.
    callback_uri: Option<String>,
}

/// `callback_uri` enables `POST /connect` and `POST /connect/complete` (UI listener only).
pub(crate) fn router<S>(runtime: Linear, callback_uri: Option<String>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let connect = callback_uri.is_some();
    let router = Router::new()
        .route("/", get(status).put(update))
        .route("/workspace", get(workspace))
        .route("/preview", get(preview))
        .route("/sync", post(sync))
        .route("/disconnect", post(disconnect));
    let router = if connect {
        router
            .route("/connect", post(connect_start))
            .route("/connect/complete", post(connect_complete))
    } else {
        router
    };
    router.with_state(RouteState {
        linear: runtime,
        callback_uri,
    })
}

impl From<LinearError> for ApiError {
    fn from(error: LinearError) -> Self {
        match error {
            LinearError::NotConfigured => {
                ApiError::linear("linear_not_configured", "Linear access is not set up.")
            }
            LinearError::NotConnected => {
                ApiError::linear("linear_not_connected", "Linear is not connected.")
            }
            LinearError::ReauthRequired => ApiError::linear(
                "linear_reauth_required",
                "Linear access must be reconnected.",
            ),
            LinearError::SyncInProgress => ApiError::linear(
                "linear_sync_in_progress",
                "A Linear sync is already in progress.",
            ),
            LinearError::NoTeamsSelected => {
                ApiError::linear("linear_no_teams_selected", "No Linear teams are selected.")
            }
            LinearError::Upstream(_) => ApiError::upstream_unavailable(),
            LinearError::Validation { field } => ApiError::validation(Some(field)),
            LinearError::Storage(_) | LinearError::TodoUnavailable => {
                ApiError::internal(anyhow::anyhow!("linear failure"))
            }
        }
    }
}

fn respond<T: serde::Serialize>(result: Result<T, LinearError>) -> Response {
    match result {
        Ok(value) => no_store(Json(value).into_response()),
        Err(error) => no_store(ApiError::from(error).into_response()),
    }
}

/// Exact Origin (UI authority, else `http://<Host>`) and `X-Raven-Integration: 1`.
fn guard(origin: Option<Extension<ResolvedUiOrigin>>, headers: &HeaderMap) -> Option<Response> {
    let expected = match origin {
        Some(Extension(ResolvedUiOrigin(expected))) => Some(expected.as_bytes().to_vec()),
        None => {
            single_header(headers, header::HOST).map(|host| [b"http://".as_slice(), host].concat())
        }
    };
    let exact_origin = expected
        .is_some_and(|expected| single_header(headers, header::ORIGIN) == Some(&expected[..]));
    if !exact_origin || single_header(headers, INTEGRATION_HEADER) != Some(b"1") {
        return Some(no_store(ApiError::forbidden().into_response()));
    }
    None
}

/// Empty body = `{}`; unknown fields are rejected.
fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    let body: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body
    };
    if body.len() > MAX_BODY_BYTES {
        return Err(ApiError::payload_too_large());
    }
    serde_json::from_slice(body).map_err(|_| ApiError::validation(None))
}

macro_rules! guarded {
    ($origin:expr, $headers:expr, $body:expr, $ty:ty) => {{
        if let Some(response) = guard($origin, &$headers) {
            return response;
        }
        match parse::<$ty>(&$body) {
            Ok(request) => request,
            Err(error) => return no_store(error.into_response()),
        }
    }};
}

async fn status(State(state): State<RouteState>) -> Response {
    respond(state.linear.status())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    poll_interval_secs: Option<u64>,
    #[serde(default)]
    team_ids: Option<Vec<String>>,
    #[serde(default)]
    assignee_filter: Option<AssigneeFilter>,
    #[serde(default)]
    project_ids: Option<Vec<String>>,
    #[serde(default)]
    include_backlog: Option<bool>,
    #[serde(default)]
    include_triage: Option<bool>,
    #[serde(default)]
    include_completed_on_first_sync: Option<bool>,
    #[serde(default)]
    sync_description: Option<bool>,
    #[serde(default)]
    title_format: Option<TitleFormat>,
}

async fn update(
    State(state): State<RouteState>,
    origin: Option<Extension<ResolvedUiOrigin>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = guarded!(origin, headers, body, UpdateRequest);
    respond(state.linear.update_settings(LinearSettingsUpdate {
        enabled: request.enabled,
        poll_interval_secs: request.poll_interval_secs,
        team_ids: request.team_ids,
        assignee_filter: request.assignee_filter,
        project_ids: request.project_ids,
        include_backlog: request.include_backlog,
        include_triage: request.include_triage,
        include_completed_on_first_sync: request.include_completed_on_first_sync,
        sync_description: request.sync_description,
        title_format: request.title_format,
    }))
}

async fn workspace(State(state): State<RouteState>) -> Response {
    respond(state.linear.workspace().await)
}

async fn preview(State(state): State<RouteState>) -> Response {
    respond(state.linear.preview().await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncRequest {
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    allow_mass_archive: bool,
}

async fn sync(
    State(state): State<RouteState>,
    origin: Option<Extension<ResolvedUiOrigin>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = guarded!(origin, headers, body, SyncRequest);
    respond(
        state
            .linear
            .sync(
                Trigger::Api,
                SyncOptions {
                    dry_run: request.dry_run,
                    allow_mass_archive: request.allow_mass_archive,
                },
            )
            .await,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DisconnectRequest {
    #[serde(default)]
    forget_links: bool,
}

async fn disconnect(
    State(state): State<RouteState>,
    origin: Option<Extension<ResolvedUiOrigin>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = guarded!(origin, headers, body, DisconnectRequest);
    respond(state.linear.disconnect(request.forget_links).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectRequest {}

async fn connect_start(
    State(state): State<RouteState>,
    origin: Option<Extension<ResolvedUiOrigin>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ConnectRequest {} = guarded!(origin, headers, body, ConnectRequest);
    let Some(callback) = state.callback_uri.as_deref() else {
        return no_store(ApiError::not_found().into_response());
    };
    respond(state.linear.begin_connect(callback))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteRequest {
    redirect_url: String,
}

async fn connect_complete(
    State(state): State<RouteState>,
    origin: Option<Extension<ResolvedUiOrigin>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = guarded!(origin, headers, body, CompleteRequest);
    respond(
        state
            .linear
            .complete_connect_url(&request.redirect_url)
            .await,
    )
}

/// `GET /__raven/linear/callback`: unauthenticated loopback OAuth callback.
/// Verifies single-use `state`, exchanges code with PKCE verifier, fetches viewer/org,
/// saves token & state, and redirects to `/?linear=connected` or `/?linear=error`.
pub(crate) async fn callback(linear: Linear, uri: Uri) -> Response {
    let result = match parse_callback_query(uri.query().unwrap_or_default()) {
        Ok((state, code)) => linear.complete_connect(&state, &code).await.map(|_| ()),
        Err(error) => Err(error),
    };
    let location = match result {
        Ok(()) => HeaderValue::from_static("/?linear=connected"),
        Err(_) => HeaderValue::from_static("/?linear=error"),
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, location);
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'"),
    );
    no_store(response)
}

fn single_header(headers: &HeaderMap, name: HeaderName) -> Option<&[u8]> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then_some(value.as_bytes())
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests;
