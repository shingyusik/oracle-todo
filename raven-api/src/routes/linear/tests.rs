use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use tempfile::TempDir;
use time::OffsetDateTime;
use time::macros::offset;
use todo_engine::infrastructure::sqlite::{connect, init_schema};
use tower::ServiceExt;

use crate::linear::{
    AccessToken, CALLBACK_PATH, IssueQuery, Linear, LinearApi, LinearFuture, LinearIssue,
    LinearOAuthApi, LinearProject, LinearTeam, LinearViewer, OAuthClientConfig, ProjectQuery,
    Secret, TokenResponse,
};
use crate::{
    AuthMode, GithubReleases, RavenApiConfig, Retention, SecretToken, UiArtifact, UiSessionToken,
    UiUpdates, UpdateSettings, router_with_integrations, ui_router_with_integrations,
};

#[derive(Clone, Default)]
struct MockLinear {
    fail_exchange: Arc<Mutex<bool>>,
}

impl LinearApi for MockLinear {
    fn fetch_viewer<'a>(&'a self, _token: &'a AccessToken) -> LinearFuture<'a, LinearViewer> {
        Box::pin(async {
            Ok(LinearViewer {
                id: "viewer-1".into(),
                name: "Alice".into(),
                display_name: Some("Alice".into()),
                email_redacted: Some("a***@acme.dev".into()),
                organization_name: Some("Acme".into()),
                organization_url_key: Some("acme".into()),
            })
        })
    }

    fn list_teams<'a>(&'a self, _token: &'a AccessToken) -> LinearFuture<'a, Vec<LinearTeam>> {
        Box::pin(async {
            Ok(vec![LinearTeam {
                id: "team-1".into(),
                key: "ENG".into(),
                name: "Engineering".into(),
            }])
        })
    }

    fn list_projects<'a>(
        &'a self,
        _token: &'a AccessToken,
        _filter: ProjectQuery,
    ) -> LinearFuture<'a, Vec<LinearProject>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn list_issues<'a>(
        &'a self,
        _token: &'a AccessToken,
        _filter: IssueQuery,
    ) -> LinearFuture<'a, Vec<LinearIssue>> {
        Box::pin(async { Ok(vec![]) })
    }
}

impl LinearOAuthApi for MockLinear {
    fn exchange_code<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _code: &'a Secret,
        _code_verifier: &'a Secret,
        _redirect_uri: &'a str,
    ) -> LinearFuture<'a, TokenResponse> {
        let fail = *self.fail_exchange.lock().unwrap();
        Box::pin(async move {
            if fail {
                return Err(crate::linear::LinearApiError::InvalidGrant);
            }
            Ok(TokenResponse {
                access_token: AccessToken::new(Secret::new("at_1")),
                refresh_token: Some(Secret::new("rt_1")),
                expires_in: Duration::from_secs(3600),
                scope: vec!["read".into()],
            })
        })
    }

    fn refresh_token<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _refresh_token: &'a Secret,
    ) -> LinearFuture<'a, TokenResponse> {
        Box::pin(async {
            Ok(TokenResponse {
                access_token: AccessToken::new(Secret::new("at_2")),
                refresh_token: Some(Secret::new("rt_2")),
                expires_in: Duration::from_secs(3600),
                scope: vec!["read".into()],
            })
        })
    }

    fn revoke_token<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _token: &'a Secret,
    ) -> LinearFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn test_ui_app() -> (TempDir, Router, String, Linear, SocketAddr) {
    let dir = TempDir::new().unwrap();
    let todo_db = dir.path().join("todo.sqlite");
    let conn = connect(todo_db.to_str().unwrap()).unwrap();
    init_schema(&conn).unwrap();
    drop(conn);
    let ui_dir = dir.path().join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<html>ok</html>").unwrap();

    let session = UiSessionToken::generate().unwrap();
    let cookie = format!("raven_session={}", session.cookie_value());
    let config = RavenApiConfig {
        todo_db: todo_db.clone(),
        ledger_db: dir.path().join("ledger.sqlite"),
        health_db: dir.path().join("health.sqlite"),
        health_media_dir: dir.path().join("media"),
        local_offset: offset!(+9),
        auth: AuthMode::ui_session(&session),
    };
    let retention = Retention::from_config(&config);
    let mock = MockLinear::default();
    let linear = Linear::builder(dir.path(), &todo_db)
        .api(Arc::new(mock.clone()))
        .oauth(Arc::new(mock))
        .clock(Arc::new(OffsetDateTime::now_utc))
        .monotonic(Arc::new(Instant::now))
        .sleeper(Arc::new(|_| Box::pin(async {})))
        .env_disabled(false)
        .build()
        .unwrap();
    linear.set_oauth_client("cid-ui", None).unwrap();

    let authority = SocketAddr::from((Ipv4Addr::LOCALHOST, 3001));
    let artifact = UiArtifact::load(std::fs::canonicalize(&ui_dir).unwrap()).unwrap();
    let updates = UiUpdates::new(
        UpdateSettings::compiled(),
        Arc::new(GithubReleases::new(None).unwrap()),
    );
    let google_calendar = crate::GoogleCalendar::from_config(&config).unwrap();
    let app = ui_router_with_integrations(
        config,
        artifact,
        session,
        authority,
        None,
        updates,
        retention,
        google_calendar,
        linear.clone(),
    )
    .unwrap();
    (dir, app, cookie, linear, authority)
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ui_routes_enforce_origin_integration_header_no_store_and_callback_redirect() {
    let (_dir, app, cookie, _linear, authority) = test_ui_app();
    let host = authority.to_string();
    let origin = format!("http://{host}");

    // GET /api/v1/integrations/linear returns status with Cache-Control: no-store.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/integrations/linear")
                .header(header::HOST, &host)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let status = body_json(res).await;
    assert_eq!(status["configured"], true);
    assert_eq!(status["connection"], "disconnected");
    assert_eq!(status["settings"]["title_format"], "identifier_prefix");

    // PUT without X-Raven-Integration: 1 -> 403 + Cache-Control: no-store.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/linear")
                .header(header::HOST, &host)
                .header(header::ORIGIN, &origin)
                .header(header::COOKIE, &cookie)
                .body(Body::from(r#"{"title_format":"title_only"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );

    // PUT with wrong Origin -> 421 Misdirected Request from UI authority layer.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/linear")
                .header(header::HOST, &host)
                .header(header::ORIGIN, "https://evil.example")
                .header("x-raven-integration", "1")
                .header(header::COOKIE, &cookie)
                .body(Body::from(r#"{"title_format":"title_only"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::MISDIRECTED_REQUEST);

    // PUT with exact Origin + X-Raven-Integration: 1 -> 200.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/integrations/linear")
                .header(header::HOST, &host)
                .header(header::ORIGIN, &origin)
                .header("x-raven-integration", "1")
                .header(header::COOKIE, &cookie)
                .body(Body::from(
                    r#"{"team_ids":["team-1"],"title_format":"title_only"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let updated = body_json(res).await;
    assert_eq!(updated["settings"]["title_format"], "title_only");
    assert_eq!(updated["settings"]["team_ids"][0], "team-1");

    // POST /connect -> returns authorization_url + expires_at.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/integrations/linear/connect")
                .header(header::HOST, &host)
                .header(header::ORIGIN, &origin)
                .header("x-raven-integration", "1")
                .header(header::COOKIE, &cookie)
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let start = body_json(res).await;
    let auth_url = start["authorization_url"].as_str().unwrap();
    let state = reqwest::Url::parse(auth_url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap();

    // Unauthenticated GET /__raven/linear/callback -> 303 redirect to /?linear=connected
    // with no-store, no-referrer, CSP default-src 'none'.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{CALLBACK_PATH}?state={state}&code=ok-code"))
                .header(header::HOST, &host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "/?linear=connected"
    );
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(
        res.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert_eq!(
        res.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
        "default-src 'none'"
    );

    // Replaying the same single-use state -> 303 redirect to /?linear=error.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{CALLBACK_PATH}?state={state}&code=ok-code"))
                .header(header::HOST, &host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        res.headers().get(header::LOCATION).unwrap(),
        "/?linear=error"
    );

    // GET /workspace & GET /preview & POST /sync after connect.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/integrations/linear/workspace")
                .header(header::HOST, &host)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ws = body_json(res).await;
    assert_eq!(ws["teams"][0]["key"], "ENG");

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/integrations/linear/preview")
                .header(header::HOST, &host)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let prev = body_json(res).await;
    assert_eq!(prev["first_sync"], true);
    assert_eq!(prev["guard_tripped"], false);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/integrations/linear/sync")
                .header(header::HOST, &host)
                .header(header::ORIGIN, &origin)
                .header("x-raven-integration", "1")
                .header(header::COOKIE, &cookie)
                .body(Body::from(r#"{"dry_run":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let report = body_json(res).await;
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["outcome"], "nothing_to_do");
}

#[tokio::test]
async fn standalone_api_hides_connect_routes_and_mcp_never_exposes_linear() {
    let dir = TempDir::new().unwrap();
    let todo_db = dir.path().join("todo.sqlite");
    let conn = connect(todo_db.to_str().unwrap()).unwrap();
    init_schema(&conn).unwrap();
    drop(conn);
    let raw_token = "a_valid_bearer_token_with_at_least_32_bytes_length";
    let token = SecretToken::new(raw_token).unwrap();
    let config = RavenApiConfig {
        todo_db: todo_db.clone(),
        ledger_db: dir.path().join("ledger.sqlite"),
        health_db: dir.path().join("health.sqlite"),
        health_media_dir: dir.path().join("media"),
        local_offset: offset!(+9),
        auth: AuthMode::bearer(token.clone()),
    };
    let retention = Retention::from_config(&config);
    let google_calendar = crate::GoogleCalendar::from_config(&config).unwrap();
    let linear = Linear::from_config(&config).unwrap();
    let app = router_with_integrations(config, retention, google_calendar, linear).unwrap();

    // Standalone API: GET status works, POST /connect returns 404.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/integrations/linear")
                .header(header::AUTHORIZATION, format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );

    let res = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/integrations/linear/connect")
                .header(header::HOST, "127.0.0.1:3002")
                .header(header::ORIGIN, "http://127.0.0.1:3002")
                .header("x-raven-integration", "1")
                .header(header::AUTHORIZATION, format!("Bearer {raw_token}"))
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // MCP internal router never mounts Linear routes.
    let mcp_config = RavenApiConfig {
        todo_db,
        ledger_db: dir.path().join("ledger.sqlite"),
        health_db: dir.path().join("health.sqlite"),
        health_media_dir: dir.path().join("media"),
        local_offset: offset!(+9),
        auth: AuthMode::bearer(token.clone()),
    };
    let mcp_api = crate::build_router(
        mcp_config,
        crate::version::RELEASE_VERSION,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let res = mcp_api
        .oneshot(
            Request::builder()
                .uri("/api/v1/integrations/linear")
                .header(header::AUTHORIZATION, format!("Bearer {raw_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
