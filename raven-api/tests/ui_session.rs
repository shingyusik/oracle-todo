use std::fs;

use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use raven_api::{AuthMode, RavenApiConfig, UiArtifact, UiSessionToken, ui_router};
use tower::ServiceExt;

const AUTHORITY: &str = "127.0.0.1:3002";
const PUBLIC_AUTHORITY: &str = "raven.b-sir.xyz";
const PUBLIC_ORIGIN: &str = "https://raven.b-sir.xyz";
const ACCESS_ASSERTION: &str = "validated-by-cloudflared";

fn config(token: &UiSessionToken, home: &std::path::Path) -> RavenApiConfig {
    RavenApiConfig {
        todo_db: home.join("todo.sqlite"),
        ledger_db: home.join("ledger.sqlite"),
        health_db: home.join("health.sqlite"),
        health_media_dir: home.join("media/health"),
        local_offset: time::UtcOffset::from_hms(9, 0, 0).unwrap(),
        auth: AuthMode::ui_session(token),
    }
}

fn fixture_with_public_origin(public_origin: Option<&str>) -> (tempfile::TempDir, axum::Router) {
    let temp = tempfile::tempdir().unwrap();
    let ui = temp.path().canonicalize().unwrap().join("ui");
    fs::create_dir(&ui).unwrap();
    fs::write(ui.join("index.html"), "<main>Raven</main>").unwrap();
    fs::write(ui.join("privacy.html"), "<main>Privacy</main>").unwrap();
    fs::write(ui.join("app.js"), "export const raven = true;").unwrap();
    fs::write(ui.join("mark.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let artifact = UiArtifact::load(&ui).unwrap();
    let token = UiSessionToken::generate().unwrap();
    let app = ui_router(
        config(&token, temp.path()),
        artifact,
        token,
        AUTHORITY.parse().unwrap(),
        public_origin,
    )
    .unwrap();
    (temp, app)
}

fn fixture() -> (tempfile::TempDir, axum::Router) {
    fixture_with_public_origin(None)
}

fn get(path: &str) -> Request<Body> {
    Request::get(path)
        .header(header::HOST, AUTHORITY)
        .body(Body::empty())
        .unwrap()
}

fn public_get(path: &str) -> Request<Body> {
    Request::get(path)
        .header(header::HOST, PUBLIC_AUTHORITY)
        .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn public_html_issues_a_secure_session_and_static_assets_do_not() {
    let (_temp, app) = fixture_with_public_origin(Some(PUBLIC_ORIGIN));

    for path in ["/", "/index.html", "/todo"] {
        let response = app.clone().oneshot(public_get(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with("raven_session="));
        assert!(cookie.contains("; HttpOnly"));
        assert!(cookie.contains("; SameSite=Strict"));
        assert!(cookie.contains("; Secure"));
        assert!(cookie.contains("; Path=/"));
        assert!(!cookie.contains("Domain="));
    }

    for path in ["/app.js", "/privacy.html"] {
        let asset = app.clone().oneshot(public_get(path)).await.unwrap();
        assert_eq!(asset.status(), StatusCode::OK, "{path}");
        assert!(!asset.headers().contains_key(header::SET_COOKIE), "{path}");
    }
}

#[tokio::test]
async fn public_state_changing_api_requests_require_the_exact_origin() {
    let (_temp, app) = fixture_with_public_origin(Some(PUBLIC_ORIGIN));

    for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
        let rejected = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri("/api/v1/preferences/planner.v1")
                    .header(header::HOST, PUBLIC_AUTHORITY)
                    .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            rejected.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{method} without Origin"
        );
        assert!(!rejected.headers().contains_key(header::SET_COOKIE));

        let accepted_by_origin_policy = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri("/api/v1/preferences/planner.v1")
                    .header(header::HOST, PUBLIC_AUTHORITY)
                    .header(header::ORIGIN, PUBLIC_ORIGIN)
                    .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            accepted_by_origin_policy.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{method} with exact Origin"
        );
    }
}

#[tokio::test]
async fn public_requests_require_one_access_assertion_and_matching_origin() {
    let (_temp, app) = fixture_with_public_origin(Some(PUBLIC_ORIGIN));
    let cases = [
        Request::get("/")
            .header(header::HOST, PUBLIC_AUTHORITY)
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, PUBLIC_AUTHORITY)
            .header("cf-access-jwt-assertion", "")
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, PUBLIC_AUTHORITY)
            .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
            .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, PUBLIC_AUTHORITY)
            .header(header::ORIGIN, format!("http://{AUTHORITY}"))
            .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, AUTHORITY)
            .header(header::ORIGIN, PUBLIC_ORIGIN)
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, PUBLIC_AUTHORITY)
            .header(header::ORIGIN, "https://attacker.example")
            .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
            .body(Body::empty())
            .unwrap(),
    ];

    for request in cases {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }

    let valid = app
        .oneshot(
            Request::get("/")
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header(header::ORIGIN, PUBLIC_ORIGIN)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid.status(), StatusCode::OK);
}

#[tokio::test]
async fn public_html_replaces_a_stale_session_used_by_the_api() {
    let (_temp, app) = fixture_with_public_origin(Some(PUBLIC_ORIGIN));
    let html = app
        .clone()
        .oneshot(
            Request::get("/")
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .header(header::COOKIE, "raven_session=stale")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(html.status(), StatusCode::OK);
    let cookie = html.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_ne!(cookie, "raven_session=stale");

    let authorized = app
        .clone()
        .oneshot(
            Request::get("/api/v1/preferences/planner.v1")
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authorized.status(), StatusCode::OK);

    let stale = app
        .oneshot(
            Request::get("/api/v1/preferences/planner.v1")
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .header(header::COOKIE, "raven_session=stale")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn ui_router_rejects_invalid_public_origins() {
    for public_origin in [
        "",
        "http://raven.b-sir.xyz",
        "https://user@raven.b-sir.xyz",
        "https://raven.b-sir.xyz/path",
        "https://raven.b-sir.xyz?query=1",
        "https://raven.b-sir.xyz#fragment",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().canonicalize().unwrap().join("ui");
        fs::create_dir(&ui).unwrap();
        fs::write(ui.join("index.html"), "Raven").unwrap();
        let artifact = UiArtifact::load(ui).unwrap();
        let token = UiSessionToken::generate().unwrap();

        let error = match ui_router(
            config(&token, temp.path()),
            artifact,
            token,
            AUTHORITY.parse().unwrap(),
            Some(public_origin),
        ) {
            Ok(_) => panic!("accepted {public_origin}"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "invalid RAVEN_UI_PUBLIC_ORIGIN");
    }
}

#[test]
fn ui_router_rejects_malformed_or_noncanonical_public_authorities() {
    for public_origin in [
        "https://:8443",
        "https://raven.b-sir.xyz:",
        "https://raven.b-sir.xyz:not-a-port",
        "https://raven.b-sir.xyz:0",
        "https://raven.b-sir.xyz:65536",
        "https://RAVEN.B-SIR.XYZ",
        "https://raven.b-sir.xyz:443",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().canonicalize().unwrap().join("ui");
        fs::create_dir(&ui).unwrap();
        fs::write(ui.join("index.html"), "Raven").unwrap();
        let artifact = UiArtifact::load(ui).unwrap();
        let token = UiSessionToken::generate().unwrap();

        let error = match ui_router(
            config(&token, temp.path()),
            artifact,
            token,
            AUTHORITY.parse().unwrap(),
            Some(public_origin),
        ) {
            Ok(_) => panic!("accepted {public_origin}"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "invalid RAVEN_UI_PUBLIC_ORIGIN");
    }
}

#[test]
fn ui_router_rejects_public_authorities_colliding_with_loopback() {
    for (authority, public_origin) in [
        ("127.0.0.1:3002", "https://127.0.0.1:3002"),
        ("127.0.0.1:443", "https://127.0.0.1"),
        ("[::1]:3002", "https://[::1]:3002"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let ui = temp.path().canonicalize().unwrap().join("ui");
        fs::create_dir(&ui).unwrap();
        fs::write(ui.join("index.html"), "Raven").unwrap();
        let artifact = UiArtifact::load(ui).unwrap();
        let token = UiSessionToken::generate().unwrap();

        let error = match ui_router(
            config(&token, temp.path()),
            artifact,
            token,
            authority.parse().unwrap(),
            Some(public_origin),
        ) {
            Ok(_) => panic!("accepted public {public_origin} for local {authority}"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "invalid RAVEN_UI_PUBLIC_ORIGIN");
    }
}

#[tokio::test]
async fn request_target_authority_must_match_the_host_header() {
    let (_temp, app) = fixture_with_public_origin(Some(PUBLIC_ORIGIN));
    let mismatched = app
        .clone()
        .oneshot(
            Request::get("https://attacker.example/")
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mismatched.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(!mismatched.headers().contains_key(header::SET_COOKIE));

    let matching = app
        .oneshot(
            Request::get(format!("{PUBLIC_ORIGIN}/"))
                .header(header::HOST, PUBLIC_AUTHORITY)
                .header("cf-access-jwt-assertion", ACCESS_ASSERTION)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(matching.status(), StatusCode::OK);
}

#[tokio::test]
async fn ui_session_round_trips_todo_and_preferences_on_the_production_paths() {
    let (temp, app) = fixture();
    let connection = todo_engine::infrastructure::sqlite::connect(
        temp.path().join("todo.sqlite").to_str().unwrap(),
    )
    .unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&connection).unwrap();
    drop(connection);
    let bootstrap = app.clone().oneshot(get("/__raven/session")).await.unwrap();
    let cookie = bootstrap.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();

    let created = app
        .clone()
        .oneshot(
            Request::post("/api/v1/todo/areas")
                .header(header::HOST, AUTHORITY)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"title":"Work","review_cycle":"weekly","standard":"Keep current"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);

    let items = app
        .clone()
        .oneshot(
            Request::get("/api/v1/todo/items?type=area")
                .header(header::HOST, AUTHORITY)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(items.status(), StatusCode::OK);
    let items = items.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&items).unwrap()[0]["title"],
        "Work"
    );

    let stored = app
        .clone()
        .oneshot(
            Request::put("/api/v1/preferences/planner.v1")
                .header(header::HOST, AUTHORITY)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"value":{"selected":"daily"}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stored.status(), StatusCode::OK);

    let preference = app
        .oneshot(
            Request::get("/api/v1/preferences/planner.v1")
                .header(header::HOST, AUTHORITY)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preference.status(), StatusCode::OK);
    let preference = preference.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&preference).unwrap()["selected"],
        "daily"
    );
}

#[tokio::test]
async fn bootstrap_sets_strict_http_only_session_cookie_used_by_api() {
    let (_temp, app) = fixture();
    let response = app.clone().oneshot(get("/__raven/session")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("raven_session="));
    assert!(cookie.contains("; HttpOnly"));
    assert!(cookie.contains("; SameSite=Strict"));
    assert!(cookie.contains("; Path=/"));
    assert!(!cookie.contains("Domain="));
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

    let cookie = cookie.split(';').next().unwrap();
    assert_eq!(cookie.len(), "raven_session=".len() + 64);
    let authorized = app
        .clone()
        .oneshot(
            Request::get("/api/v1/preferences/planner.v1")
                .header(header::HOST, AUTHORITY)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authorized.status(), StatusCode::OK);

    for request in [
        Request::get("/api/v1/preferences/planner.v1")
            .header(header::HOST, AUTHORITY)
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/v1/preferences/planner.v1")
            .header(header::HOST, AUTHORITY)
            .header("x-raven-session", cookie)
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/v1/preferences/planner.v1")
            .header(header::HOST, AUTHORITY)
            .header(header::COOKIE, "raven_session=wrong")
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/v1/preferences/planner.v1")
            .header(header::HOST, AUTHORITY)
            .header(header::COOKIE, format!("{cookie}; raven_session=duplicate"))
            .body(Body::empty())
            .unwrap(),
    ] {
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    assert_eq!(
        app.oneshot(get("/healthz")).await.unwrap().status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn serves_assets_with_mime_and_spa_fallback_without_shadowing_api() {
    let (_temp, app) = fixture();
    for (path, status, content_type, body) in [
        (
            "/",
            StatusCode::OK,
            "text/html; charset=utf-8",
            "<main>Raven</main>",
        ),
        (
            "/app.js",
            StatusCode::OK,
            "text/javascript; charset=utf-8",
            "export const raven = true;",
        ),
        (
            "/ledger/transactions",
            StatusCode::OK,
            "text/html; charset=utf-8",
            "<main>Raven</main>",
        ),
    ] {
        let response = app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(response.status(), status, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], content_type);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            body
        );
    }

    let response = app.oneshot(get("/api/v1/not-a-route")).await.unwrap();
    assert_ne!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn rejects_encoded_dot_and_symlink_traversal() {
    let (temp, app) = fixture();
    fs::write(temp.path().join("secret.txt"), "secret").unwrap();

    for path in ["/../secret.txt", "/%2e%2e/secret.txt", "/..%2fsecret.txt"] {
        let response = app.clone().oneshot(get(path)).await.unwrap();
        assert!(!response.status().is_success(), "{path}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(!body.windows(6).any(|window| window == b"secret"));
    }
}

#[test]
fn missing_or_incomplete_ui_artifact_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    assert!(UiArtifact::load(temp.path().join("missing")).is_err());
    let empty = temp.path().join("empty");
    fs::create_dir(&empty).unwrap();
    assert!(UiArtifact::load(empty).is_err());
}

#[tokio::test]
async fn rejects_missing_duplicate_host_and_rebinding_authorities_on_every_surface() {
    let (_temp, app) = fixture();
    let cases = [
        Request::get("/__raven/session")
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, AUTHORITY)
            .header(header::HOST, AUTHORITY)
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, "attacker.example:3002")
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, "127.0.0.1:3002, attacker.example")
            .body(Body::empty())
            .unwrap(),
        Request::get("/")
            .header(header::HOST, "localhost:3002")
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/v1/preferences/planner.v1")
            .header(header::HOST, "127.0.0.1:3003")
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, AUTHORITY)
            .header(header::ORIGIN, "http://attacker.example:3002")
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, AUTHORITY)
            .header(header::ORIGIN, "null")
            .body(Body::empty())
            .unwrap(),
        Request::get("/__raven/session")
            .header(header::HOST, AUTHORITY)
            .header(header::ORIGIN, format!("http://{AUTHORITY}"))
            .header(header::ORIGIN, format!("http://{AUTHORITY}"))
            .body(Body::empty())
            .unwrap(),
    ];

    for request in cases {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }

    let valid = app
        .oneshot(
            Request::get("/__raven/session")
                .header(header::HOST, AUTHORITY)
                .header(header::ORIGIN, format!("http://{AUTHORITY}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn unknown_api_and_health_descendants_require_session_without_spa_fallback() {
    let (_temp, app) = fixture();
    for path in [
        "/api",
        "/api/",
        "/api/v1",
        "/api/v1/",
        "/api/v1/not-a-route",
        "/healthz/",
        "/healthz/anything",
    ] {
        assert_eq!(
            app.clone().oneshot(get(path)).await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    for path in ["/__raven", "/__raven/", "/__raven/not-a-route"] {
        assert_eq!(
            app.clone().oneshot(get(path)).await.unwrap().status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(
        app.clone().oneshot(get("/healthz")).await.unwrap().status(),
        StatusCode::OK
    );

    let bootstrap = app.clone().oneshot(get("/__raven/session")).await.unwrap();
    let cookie = bootstrap.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    for path in ["/api", "/api/v1/not-a-route", "/healthz/"] {
        let response = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::HOST, AUTHORITY)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn snapshot_survives_post_start_replacement_and_head_matches_get_metadata() {
    let (temp, app) = fixture();
    let asset = temp.path().join("ui/app.js");
    fs::write(&asset, "replaced").unwrap();
    #[cfg(unix)]
    {
        fs::write(temp.path().join("secret.txt"), "secret").unwrap();
        fs::remove_file(&asset).unwrap();
        std::os::unix::fs::symlink(temp.path().join("secret.txt"), &asset).unwrap();
    }

    let get_response = app.clone().oneshot(get("/app.js")).await.unwrap();
    assert_eq!(get_response.status(), StatusCode::OK);
    assert_eq!(get_response.headers()[header::CACHE_CONTROL], "no-store");
    let length = get_response.headers()[header::CONTENT_LENGTH].clone();
    let body = get_response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, "export const raven = true;");
    assert_eq!(
        length,
        HeaderValue::from_str(&body.len().to_string()).unwrap()
    );

    let head = app
        .oneshot(
            Request::head("/app.js")
                .header(header::HOST, AUTHORITY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], length);
    assert_eq!(head.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        head.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty()
    );
}

#[test]
fn artifact_snapshot_rejects_symlinks_and_oversized_files() {
    let temp = tempfile::tempdir().unwrap();
    let ui = temp.path().join("ui");
    fs::create_dir(&ui).unwrap();
    fs::write(ui.join("index.html"), "Raven").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path(), ui.join("linked")).unwrap();
        assert!(UiArtifact::load(&ui).is_err());
        fs::remove_file(ui.join("linked")).unwrap();
    }

    let large = fs::File::create(ui.join("large.js")).unwrap();
    large.set_len(17 * 1024 * 1024).unwrap();
    assert!(UiArtifact::load(ui).is_err());
}

#[test]
fn ui_router_rejects_a_non_loopback_authority() {
    let temp = tempfile::tempdir().unwrap();
    let ui = temp.path().canonicalize().unwrap().join("ui");
    fs::create_dir(&ui).unwrap();
    fs::write(ui.join("index.html"), "Raven").unwrap();
    let artifact = UiArtifact::load(ui).unwrap();
    let token = UiSessionToken::generate().unwrap();
    let config = config(&token, temp.path());

    assert!(
        ui_router(
            config,
            artifact,
            token,
            "0.0.0.0:3002".parse().unwrap(),
            None,
        )
        .is_err()
    );
}
