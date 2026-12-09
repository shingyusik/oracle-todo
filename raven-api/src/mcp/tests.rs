use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::json;
use tower::ServiceExt;

fn config(temp: &tempfile::TempDir) -> RavenApiConfig {
    RavenApiConfig {
        todo_db: temp.path().join("todo.sqlite"),
        ledger_db: temp.path().join("ledger.sqlite"),
        health_db: temp.path().join("health.sqlite"),
        health_media_dir: temp.path().join("media"),
        local_offset: time::UtcOffset::from_hms(9, 0, 0).unwrap(),
        auth: crate::AuthMode::Bearer {
            token: "discarded-test-token".into(),
        },
    }
}

#[tokio::test]
async fn archive_search_has_no_table_scope_and_post_queries_are_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let conn = todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&conn).unwrap();
    drop(conn);
    let adapter = McpAdapter::new(cfg).unwrap();
    let archived = adapter.call("todo_archive_search", json!({})).await;
    assert_eq!(archived.is_error, Some(false), "{archived:?}");
    for name in ["todo_search", "ledger_search", "health_search"] {
        let tool = adapter
            .catalog
            .iter()
            .find(|s| s.tool.name == name)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&tool.tool.annotations).unwrap()["readOnlyHint"],
            true,
            "{name}"
        );
    }
    for removed in [
        "ledger_report_summary",
        "ledger_report_categories",
        "ledger_report_trend",
        "ledger_report_compare",
        "ledger_analysis",
        "health_reports",
    ] {
        assert!(
            !adapter.catalog.iter().any(|s| s.tool.name == removed),
            "{removed} should not be in MCP catalog"
        );
    }
}

#[tokio::test]
async fn ledger_search_omitted_sort_uses_ui_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    ledger_engine::infrastructure::sqlite::SqliteLedgerRepository::open(&cfg.ledger_db).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    for scope in schema::LEDGER_SCOPES {
        let result = adapter.call("ledger_search", json!({"scope":scope})).await;
        assert_eq!(result.is_error, Some(false), "{scope}: {result:?}");
    }
}

#[test]
fn todo_relation_fields_can_be_cleared_without_clearing_required_goal_anchor() {
    for kind in ["task", "goal"] {
        let schema = schema::object(
            &schema::todo_fields(kind, true),
            &["id", "expected_updated_at"],
        );
        assert!(
            jsonschema::is_valid(
                &schema,
                &json!({"id":"existing-id","expected_updated_at":"2026-10-02T00:00:00Z","parent_id":""})
            ),
            "{kind}"
        );
        if kind == "goal" {
            assert!(!jsonschema::is_valid(
                &schema,
                &json!({"id":"existing-id","expected_updated_at":"2026-10-02T00:00:00Z","scheduled":""})
            ));
        }
    }
}

#[test]
fn discovery_restricts_scope_context() {
    let planner = schema::table_for_scope("planner.weekly-week-goals");
    assert!(!jsonschema::is_valid(
        &planner,
        &json!({"scope":"planner.weekly-week-goals"})
    ));
    assert!(jsonschema::is_valid(
        &planner,
        &json!({"scope":"planner.weekly-week-goals","context":{"from":"2026-09-28","to":"2026-10-04"}})
    ));
    let linked = schema::table_for_scope("linked.goal.task");
    assert!(!jsonschema::is_valid(
        &linked,
        &json!({"scope":"linked.goal.task","context":{"parent_type":"area","parent_id":"known-id"}})
    ));
}

#[tokio::test]
async fn bounded_read_response_does_not_report_a_committed_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let mut adapter = McpAdapter::new(config(&temp)).unwrap();
    adapter.api = Router::new().route(
        "/api/v1/health/table/query",
        axum::routing::post(|| async { "x".repeat(MAX_RESPONSE_BYTES + 1) }),
    );
    let result = adapter
        .call("health_search", json!({"scope":"health.diet"}))
        .await;
    let error = result.structured_content.unwrap();
    assert_eq!(error["code"], "response_unavailable");
    assert_eq!(error["committed"], false);
}

#[tokio::test]
async fn every_tool_route_exists_and_probe_never_initializes_stores() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let adapter = McpAdapter::new(cfg.clone()).unwrap();
    // Inspect ToDo routing before its composed adapter normalizes method errors.
    let todo_api = todo_engine::interfaces::api::raven_router(&cfg.todo_db);
    for spec in adapter.catalog.iter() {
        let actions = if spec.path.contains("{action}") {
            vec![
                "pause", "miss", "postpone", "resume", "complete", "reopen", "archive",
            ]
        } else {
            vec!["complete"]
        };
        for action in actions {
            let path = spec
                .path
                .replace("{id}", "probe-id")
                .replace("{record_type}", "probe-type")
                .replace("{action}", action);
            let (target, route_path) = if let Some(route_path) = path.strip_prefix("/api/v1/todo") {
                (todo_api.clone(), route_path)
            } else {
                (adapter.api.clone(), path.as_str())
            };
            let request = Request::builder()
                .method("OPTIONS")
                .uri(route_path)
                .header(header::AUTHORIZATION, adapter.authorization.clone())
                .body(Body::empty())
                .unwrap();
            let response = target.oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{}: {path}",
                spec.tool.name
            );
        }
    }
    assert!(!cfg.todo_db.exists());
    assert!(!cfg.ledger_db.exists());
    assert!(!cfg.health_db.exists());
    assert!(!cfg.health_media_dir.exists());
}

#[tokio::test]
async fn todo_mutation_uses_the_existing_service_and_audit() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let connection =
        todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&connection).unwrap();
    drop(connection);
    let adapter = McpAdapter::new(cfg).unwrap();
    let created = adapter
        .call("todo_task_create", json!({"title":"MCP task"}))
        .await;
    assert_eq!(created.is_error, Some(false), "{created:?}");
    let item = created.structured_content.unwrap();
    assert_eq!(item["status"], "active");
    let history = adapter.call("todo_history", json!({"id":item["id"]})).await;
    assert_eq!(history.is_error, Some(false));
    assert_eq!(
        history.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn mcp_mutation_notifies_an_independent_ui_router() {
    use http_body_util::BodyExt;
    let temp = tempfile::tempdir().unwrap();
    let mut cfg = config(&temp);
    let connection =
        todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&connection).unwrap();
    drop(connection);
    cfg.auth = crate::AuthMode::UiSession {
        token: "test".into(),
    };
    let ui = crate::router(cfg.clone()).unwrap();
    let mut body = ui
        .oneshot(
            Request::get("/api/v1/changes")
                .header("cookie", "raven_session=test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .into_body();
    tokio::time::timeout(std::time::Duration::from_secs(4), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let created = adapter
        .call("todo_task_create", json!({"title":"External MCP task"}))
        .await;
    assert_eq!(created.is_error, Some(false), "{created:?}");
    let frame = tokio::time::timeout(std::time::Duration::from_secs(4), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let bytes = frame.into_data().unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("event: changes"), "{text}");
    assert!(text.contains(r#"{"domains":["todo"]}"#), "{text}");
}

#[tokio::test]
async fn missing_store_reads_do_not_create_stores_or_expose_paths() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let adapter = McpAdapter::new(cfg.clone()).unwrap();
    let result = adapter
        .call("health_choices", json!({"scope":"health.diet"}))
        .await;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(result.structured_content.unwrap()["code"], "internal_error");
    assert!(!cfg.health_db.exists());
    assert!(!cfg.todo_db.exists());
    assert!(!cfg.ledger_db.exists());
    assert!(!cfg.health_media_dir.exists());
}

async fn rpc(
    app: &axum::Router,
    token: Option<&str>,
    method: &str,
    params: Value,
) -> axum::response::Response {
    let headers: Vec<(&str, &str)> = token
        .map(|token| ("cf-access-jwt-assertion", token))
        .into_iter()
        .collect();
    rpc_as(app, &headers, method, params).await
}

async fn rpc_as(
    app: &axum::Router,
    headers: &[(&str, &str)],
    method: &str,
    params: Value,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "mcp.example.com")
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("mcp-protocol-version", "2025-11-25");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app.clone()
        .oneshot(
            request
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn authenticated_http_negotiates_and_lists_typed_tools_without_ui_cookie() {
    let temp = tempfile::tempdir().unwrap();
    let (auth, token) = access::tests::auth_and_token();
    let app = router_with_auth(config(&temp), auth).unwrap();
    let initialize = json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}});
    assert_eq!(
        rpc(&app, None, "initialize", initialize.clone())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        rpc(
            &app,
            Some("fake-assertion"),
            "initialize",
            initialize.clone()
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = rpc(&app, Some(&token), "initialize", initialize).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(result["result"]["serverInfo"]["name"], "raven");
    assert_eq!(
        result["result"]["serverInfo"]["version"],
        crate::version::RELEASE_VERSION
    );
    let response = rpc(&app, Some(&token), "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = result["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "health_daily_upsert")
    );
    assert!(!tools.iter().any(|tool| tool["name"] == "health_metric_add"));
    assert!(
        tools
            .iter()
            .all(|tool| tool["inputSchema"]["additionalProperties"] == false)
    );
    let response = rpc(
        &app,
        Some(&token),
        "tools/call",
        json!({"name":"health_choices","arguments":{"scope":"health.diet"}}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(result["result"]["isError"], true);
    assert_eq!(
        result["result"]["structuredContent"]["code"],
        "internal_error"
    );
}

#[tokio::test]
async fn health_event_edits_preserve_kind_and_use_update_guards() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    health_engine::infrastructure::media::LocalMediaStore::new(&cfg.health_media_dir).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let created = adapter.call("health_bowel_create",json!({"occurred_at":"2026-10-02T09:00:00+09:00","details":{"kind":"bowel","bristol_scale":4}})).await.structured_content.unwrap();
    let edit =
        json!({"id":created["id"],"expected_updated_at":created["updated_at"],"note":"edited"});
    let rejected = adapter.call("health_medication_update", edit.clone()).await;
    assert_eq!(rejected.is_error, Some(true));
    let updated = adapter.call("health_bowel_update", edit).await;
    assert_eq!(updated.is_error, Some(false), "{updated:?}");
}

#[tokio::test]
async fn choices_expose_scope_specific_query_fields() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let result = adapter
        .call("health_choices", json!({"scope":"health.bowel"}))
        .await;
    assert_eq!(result.is_error, Some(false));
    let value = result.structured_content.unwrap();
    assert!(
        value["query_schema"]["properties"]["group_by"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("day"))
    );
    assert_eq!(
        value["query_schema"]["properties"]["filters"]["items"]["properties"]["field"]["enum"],
        json!(["date", "bristol_scale", "blood_visible"])
    );
}

#[test]
fn schemas_cover_ui_condition_and_currency_ranges_and_event_timestamp() {
    let tools = catalog::build();
    let find = |name: &str| tools.iter().find(|spec| spec.tool.name == name).unwrap();
    assert!(
        find("todo_event_create")
            .validator
            .is_valid(&json!({"title":"appointment","scheduled":"2026-10-02T09:00:00+09:00"}))
    );
    assert!(
        find("ledger_currency_create")
            .validator
            .is_valid(&json!({"code":"TST","name":"Test","symbol":"T","decimal_places":18}))
    );
    assert!(find("health_daily_upsert").validator.is_valid(&json!({"metrics":[{"occurred_at":"2026-10-02T09:00:00+09:00","details":{"kind":"overall_condition","score":10}}]})));
}

#[tokio::test]
async fn todo_choices_and_guarded_edits_match_cli() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let connection =
        todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&connection).unwrap();
    drop(connection);
    let adapter = McpAdapter::new(cfg).unwrap();
    for (kind, body) in [
        ("area", json!({"title":"Area"})),
        ("task", json!({"title":"Task","priority":4})),
        (
            "event",
            json!({"title":"Event","scheduled":"2026-10-02T09:00:00+09:00"}),
        ),
    ] {
        let created = adapter.call(&format!("todo_{kind}_create"), body).await;
        assert_eq!(created.is_error, Some(false), "{created:?}");
        let item = created.structured_content.unwrap();
        let options = adapter
            .call("todo_options", json!({"id":item["id"]}))
            .await
            .structured_content
            .unwrap();
        let decoded: todo_engine::domain::TodoItem = serde_json::from_value(item.clone()).unwrap();
        assert_eq!(
            options,
            todo_engine::interfaces::cli::choice_options(None, Some(&decoded))
        );
        if kind == "task" {
            let cleared = adapter.call("todo_task_update",json!({"id":item["id"],"priority":null,"expected_updated_at":item["updated_at"]})).await;
            assert_eq!(cleared.is_error, Some(false), "{cleared:?}");
            assert!(cleared.structured_content.unwrap()["priority"].is_null());
            let stale = adapter.call("todo_task_update",json!({"id":item["id"],"title":"stale","expected_updated_at":"2020-01-01T00:00:00Z"})).await;
            assert_eq!(stale.structured_content.unwrap()["code"], "conflict");
        }
    }
}

#[tokio::test]
async fn ledger_search_choices_and_audit_use_ui_routes() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    ledger_engine::infrastructure::sqlite::SqliteLedgerRepository::open(&cfg.ledger_db).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    for (name, args) in [
        (
            "ledger_currency_create",
            json!({"code":"KRW","name":"Won","symbol":"₩","decimal_places":0}),
        ),
        ("ledger_account_category_create", json!({"name":"Cash"})),
        (
            "ledger_account_create",
            json!({"name":"Wallet","category":"Cash","currency":"KRW","opening_balance":"0"}),
        ),
        (
            "ledger_category_create",
            json!({"name":"Food","kind":"expense"}),
        ),
    ] {
        let result = adapter.call(name, args).await;
        assert_eq!(result.is_error, Some(false), "{result:?}");
    }
    let entry = adapter.call("ledger_entry_create",json!({"date":"2026-10-02","content":"Quoted ' lunch","account":"Wallet","category":"Food","entry_type":"expense","amount":"12000","currency":"KRW"})).await;
    assert_eq!(entry.is_error, Some(false), "{entry:?}");
    let id = entry.structured_content.unwrap()["id"].clone();
    let result = adapter.call("ledger_search",json!({"scope":"ledger.transactions","filters":[{"field":"content","operator":"contains","value":{"text":"' lunch"}}],"sorts":[{"field":"amount","direction":"desc"}],"group_by":"account"})).await;
    assert_eq!(result.is_error, Some(false), "{result:?}");
    assert_eq!(
        result.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let choices = adapter
        .call("ledger_choices", json!({"scope":"ledger.transactions"}))
        .await;
    assert_eq!(choices.is_error, Some(false));
    assert_eq!(
        choices.structured_content.unwrap()["choices"]["accounts"][0]["label"],
        "Wallet"
    );
    let updated = adapter
        .call(
            "ledger_entry_update",
            json!({"id":id,"content":"Updated lunch","amount":"13000"}),
        )
        .await;
    assert_eq!(updated.is_error, Some(false), "{updated:?}");
    let archived = adapter.call("ledger_entry_archive", json!({"id":id})).await;
    assert_eq!(archived.is_error, Some(false), "{archived:?}");
    let history = adapter
        .call(
            "ledger_audit",
            json!({"record_type":"entry","id":id,"limit":2}),
        )
        .await;
    assert_eq!(history.is_error, Some(false), "{history:?}");
    let page = history.structured_content.unwrap();
    let events = page["items"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{page:?}");
    assert_eq!(events[0]["action"], "create");
    assert!(events[0]["before"].is_null());
    assert_eq!(events[0]["after"]["amount"], 12000);
    assert_eq!(events[1]["action"], "update");
    assert_eq!(events[1]["before"]["content"], "Quoted ' lunch");
    assert_eq!(events[1]["after"]["content"], "Updated lunch");
    assert_eq!(events[1]["after"]["amount"], 13000);
    for event in events {
        assert_eq!(event["record_type"], "ledger_entry");
        assert_eq!(event["record_id"], id);
    }
    assert_eq!(page["next_offset"], 2);

    let history = adapter
        .call(
            "ledger_audit",
            json!({"record_type":"entry","id":id,"limit":2,"offset":2}),
        )
        .await;
    assert_eq!(history.is_error, Some(false), "{history:?}");
    let page = history.structured_content.unwrap();
    let events = page["items"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{page:?}");
    assert_eq!(events[0]["action"], "archive");
    assert_eq!(events[0]["record_type"], "ledger_entry");
    assert_eq!(events[0]["record_id"], id);
    assert!(events[0]["before"]["deleted_at"].is_null());
    assert!(events[0]["after"]["deleted_at"].is_string());
    assert!(page["next_offset"].is_null());
}

#[tokio::test]
async fn daily_metric_upsert_preserves_one_row_and_rejects_generic_metric_creation() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    health_engine::infrastructure::media::LocalMediaStore::new(&cfg.health_media_dir).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let input = json!({"metrics":[{"occurred_at":"2026-10-02T09:00:00+09:00","details":{"kind":"weight","value":70,"unit":"kg"}}]});
    let first = adapter.call("health_daily_upsert", input.clone()).await;
    assert_eq!(first.is_error, Some(false), "{first:?}");
    let item = first.structured_content.unwrap()["items"][0].clone();
    let mut update = input;
    update["metrics"][0]["expected_updated_at"] = item["updated_at"].clone();
    update["metrics"][0]["details"]["value"] = json!(71);
    let second = adapter.call("health_daily_upsert", update).await;
    assert_eq!(second.is_error, Some(false), "{second:?}");
    assert_eq!(
        second.structured_content.unwrap()["items"][0]["id"],
        item["id"]
    );
    let page = adapter
        .call("health_search", json!({"scope":"health.metrics"}))
        .await;
    assert_eq!(
        page.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        adapter.call("health_metric_add", json!({})).await.is_error,
        Some(true)
    );
    assert_eq!(adapter.call("health_bowel_create",json!({"occurred_at":"2026-10-02T09:00:00+09:00","details":{"kind":"weight","value":10,"unit":"kg"}})).await.is_error,Some(true));
}

#[tokio::test]
async fn diet_photo_round_trips_through_existing_media_handlers() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    health_engine::infrastructure::media::LocalMediaStore::new(&cfg.health_media_dir).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let png = [
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0,
        0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 10, b'I', b'D', b'A',
        b'T', 0x78, 0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0, 0, 0, b'I',
        b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];
    let image = STANDARD.encode(png);
    let result = adapter.call("health_diet_image_create",json!({"metadata":{"occurred_at":"2026-10-02T09:00:00+09:00","meal_type":"breakfast","food_name":"아침 식사"},"content_type":"image/png","image_base64":image,"request_key":"photo"})).await;
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let item = result.structured_content.unwrap();
    let media = serde_json::to_value(&item["media_id"]).unwrap();
    let media_id = media
        .as_str()
        .or_else(|| media["id"].as_str())
        .expect("media reference");
    let audit = adapter
        .call(
            "health_audit",
            json!({"record_type":"media_file","id":media_id}),
        )
        .await;
    assert_eq!(audit.is_error, Some(false), "{audit:?}");
    assert!(
        !audit.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let photo = adapter
        .call("health_diet_image_get", json!({"id":item["id"]}))
        .await;
    assert_eq!(photo.is_error, Some(false));
    let data = serde_json::to_value(photo.content).unwrap();
    assert_eq!(data[0]["type"], "image");
    assert_eq!(data[0]["data"], image);
    let replaced = adapter.call("health_diet_image_update",json!({"id":item["id"],"metadata":{"food_name":"교체 사진 😀","expected_updated_at":item["updated_at"]},"content_type":"image/png","image_base64":image})).await;
    assert_eq!(replaced.is_error, Some(false), "{replaced:?}");
    assert_eq!(
        replaced.structured_content.unwrap()["food_name"],
        "교체 사진 😀"
    );
    let invalid = adapter.call("health_diet_image_create",json!({"metadata":{"occurred_at":"2026-10-02T09:00:00+09:00","meal_type":"breakfast","food_name":"bad"},"content_type":"image/png","image_base64":"not base64"})).await;
    assert_eq!(
        invalid.structured_content.unwrap()["code"],
        "validation_error"
    );
}

#[tokio::test]
async fn keyed_create_replays_after_restart_and_rejects_changed_payload() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let conn = todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&conn).unwrap();
    drop(conn);
    let adapter = McpAdapter::new(cfg.clone()).unwrap();
    let args = json!({"title":"Retry me","actor":"user","request_key":"SHI-138.retry"});
    let first = adapter.call("todo_task_create", args.clone()).await;
    assert_eq!(first.is_error, Some(false), "{first:?}");
    let again = McpAdapter::new(cfg.clone())
        .unwrap()
        .call("todo_task_create", args.clone())
        .await;
    assert_eq!(first.structured_content, again.structured_content);
    let conflict = adapter
        .call(
            "todo_task_create",
            json!({"title":"Different","request_key":"SHI-138.retry"}),
        )
        .await;
    assert_eq!(
        conflict.structured_content.unwrap()["code"],
        "request_key_conflict"
    );
    let list = adapter
        .call("todo_list", json!({"limit":1}))
        .await
        .structured_content
        .unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let pending_args = json!({"title":"Pending"});
    let fingerprint = receipts::fingerprint("todo_task_create", &pending_args);
    assert!(matches!(
        receipts::claim(&adapter.receipt_path, "pending", &fingerprint).unwrap(),
        receipts::Claim::New
    ));
    let pending = adapter
        .call(
            "todo_task_create",
            json!({"title":"Pending","request_key":"pending"}),
        )
        .await;
    assert!(pending.structured_content.unwrap()["committed"].is_null());
    let count = adapter
        .call("todo_list", json!({}))
        .await
        .structured_content
        .unwrap()["items"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(count, 1);
    assert!(!cfg.ledger_db.exists());
}

#[tokio::test]
async fn concurrent_create_receipts_allow_one_domain_write() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let conn = todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&conn).unwrap();
    drop(conn);
    let adapter = McpAdapter::new(cfg).unwrap();
    let args = json!({"title":"Concurrent","request_key":"same"});
    let (a, b) = tokio::join!(
        adapter.call("todo_task_create", args.clone()),
        adapter.call("todo_task_create", args)
    );
    assert!(a.is_error == Some(false) || b.is_error == Some(false));
    let list = adapter
        .call("todo_list", json!({}))
        .await
        .structured_content
        .unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn postponed_routine_task_stays_missed_and_follow_up_is_independent() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let conn = todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&conn).unwrap();
    drop(conn);
    let adapter = McpAdapter::new(cfg).unwrap();
    let routine = adapter
        .call(
            "todo_routine_create",
            json!({"title":"Daily","recurrence_rule":"RRULE:FREQ=DAILY","future_occurrences":2}),
        )
        .await;
    assert_eq!(routine.is_error, Some(false), "{routine:?}");
    let routine = routine.structured_content.unwrap();
    assert_eq!(
        adapter
            .call("todo_routines_materialize", json!({}))
            .await
            .is_error,
        Some(false)
    );
    let generated = adapter
        .call(
            "todo_list",
            json!({"routine_id":routine["id"],"status":"active"}),
        )
        .await
        .structured_content
        .unwrap();
    let task = &generated["items"][0];
    let today = task["scheduled"].as_str().unwrap();
    let next = time::Date::parse(today, &time::format_description::well_known::Iso8601::DATE)
        .unwrap()
        .next_day()
        .unwrap()
        .to_string();
    let postponed = adapter
        .call(
            "todo_transition",
            json!({"id":task["id"],"action":"postpone","today":today,"scheduled":next}),
        )
        .await;
    assert_eq!(postponed.is_error, Some(false), "{postponed:?}");
    let result = postponed.structured_content.unwrap();
    assert_eq!(result["source"]["status"], "missed");
    assert_eq!(result["follow_up"]["status"], "active");
    assert!(result["follow_up"]["routine_id"].is_null());
    assert!(result["follow_up"]["occurrence_key"].is_null());
    assert_ne!(result["source"]["id"], result["follow_up"]["id"]);
    let all = adapter.call("todo_routines_materialize", json!({})).await;
    assert_eq!(all.is_error, Some(false), "{all:?}");
    let original = adapter
        .call("todo_get", json!({"id":task["id"]}))
        .await
        .structured_content
        .unwrap();
    assert_eq!(original["status"], "missed");
    let future = adapter
        .call(
            "todo_list",
            json!({"routine_id":routine["id"],"status":"active"}),
        )
        .await
        .structured_content
        .unwrap();
    assert!(!future["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn ledger_diagnostics_export_and_archived_reads_use_services() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    ledger_engine::infrastructure::sqlite::SqliteLedgerRepository::open(&cfg.ledger_db).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    for (name, args) in [
        (
            "ledger_category_create",
            json!({"name":"Food","kind":"expense"}),
        ),
        (
            "ledger_currency_create",
            json!({"code":"KRW","name":"Won","symbol":"W","decimal_places":0}),
        ),
        ("ledger_account_category_create", json!({"name":"Cash"})),
        (
            "ledger_account_create",
            json!({"name":"Wallet","category":"Cash","currency":"KRW","opening_balance":"0"}),
        ),
    ] {
        let r = adapter.call(name, args).await;
        assert_eq!(r.is_error, Some(false), "{r:?}");
    }
    let r=adapter.call("ledger_entry_create",json!({"date":"2026-10-03","content":"Archive probe","category":"Food","account":"Wallet","currency":"KRW","entry_type":"expense","amount":"1","request_key":"ledger.retry"})).await;
    assert_eq!(r.is_error, Some(false), "{r:?}");
    let id = r.structured_content.unwrap()["id"].clone();
    assert_eq!(
        adapter
            .call("ledger_entry_archive", json!({"id":id}))
            .await
            .is_error,
        Some(false)
    );
    assert_eq!(
        adapter
            .call("ledger_entry_get", json!({"id":id}))
            .await
            .is_error,
        Some(true)
    );
    assert_eq!(
        adapter
            .call("ledger_entry_get", json!({"id":id,"include_archived":true}))
            .await
            .is_error,
        Some(false)
    );
    let entries = adapter
        .call(
            "ledger_entry_list",
            json!({"include_archived":true,"content":"probe"}),
        )
        .await;
    assert_eq!(
        entries.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let masters = adapter
        .call("ledger_currency_list", json!({"query":"krw","limit":1}))
        .await;
    assert_eq!(
        masters.structured_content.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let doctor = adapter
        .call("ledger_doctor", json!({"max_records":1}))
        .await;
    assert_eq!(doctor.is_error, Some(false), "{doctor:?}");
    let export = adapter
        .call("ledger_export", json!({"include_archived":true}))
        .await;
    assert_eq!(export.is_error, Some(false), "{export:?}");
    assert_eq!(export.structured_content.unwrap()["restore_capable"], true);
}

#[tokio::test]
async fn keyed_timeout_leaves_pending_receipt_and_never_reexecutes() {
    let temp = tempfile::tempdir().unwrap();
    let mut adapter = McpAdapter::new(config(&temp)).unwrap();
    adapter.api = Router::new().route(
        "/api/v1/todo/tasks/propose",
        axum::routing::post(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            axum::Json(json!({"id":"would-be-created"}))
        }),
    );
    let args = json!({"title":"Slow","request_key":"timeout","timeout_seconds":1.0});
    let result = adapter.call("todo_task_create", args.clone()).await;
    let error = result.structured_content.unwrap();
    assert_eq!(error["code"], "request_outcome_unknown");
    assert!(error["committed"].is_null());
    let retry = adapter.call("todo_task_create", args).await;
    assert_eq!(
        retry.structured_content.unwrap()["code"],
        "request_outcome_unknown"
    );
    let invalid = adapter
        .call(
            "todo_task_create",
            json!({"title":"Slow","timeout_seconds":120}),
        )
        .await;
    assert_eq!(
        invalid.structured_content.unwrap()["code"],
        "validation_error"
    );
}

#[tokio::test]
async fn historical_metric_keys_and_archived_versions_remain_readable() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    health_engine::infrastructure::media::LocalMediaStore::new(&cfg.health_media_dir).unwrap();
    let adapter = McpAdapter::new(cfg.clone()).unwrap();
    // Construct an old non-daily fixture in a disposable store. No live store or new metric creation policy is used.
    let created = adapter.call("health_daily_upsert",json!({"metrics":[{"occurred_at":"2020-01-01T09:00:00+09:00","details":{"kind":"lab","key":"crp","name":"CRP","value":12,"unit":"mg/L"}}]})).await;
    assert_eq!(created.is_error, Some(false), "{created:?}");
    let item = created.structured_content.unwrap()["items"][0].clone();
    let conn = rusqlite::Connection::open(&cfg.health_db).unwrap();
    conn.execute("UPDATE health_events SET metric_key='historical_lab',name='Historical lab',daily_upsert=0,attributes_json=replace(replace(attributes_json,'crp','historical_lab'),'CRP','Historical lab') WHERE id=?1",[item["id"].as_str().unwrap()]).unwrap();
    drop(conn);
    let page = adapter
        .call(
            "health_event_list",
            json!({"metrics_only":true,"category":"lab","metric_key":"historical_lab","limit":1}),
        )
        .await;
    let page = page.structured_content.unwrap();
    assert_eq!(page["items"][0]["id"], item["id"]);
    assert_eq!(page["next_offset"], 1);
    let empty=adapter.call("health_event_list",json!({"metrics_only":true,"category":"lab","metric_key":"historical_lab","offset":1,"limit":1})).await.structured_content.unwrap();
    assert!(empty["items"].as_array().unwrap().is_empty());
    assert!(empty["next_offset"].is_null());
    let archived = adapter
        .call(
            "health_event_archive",
            json!({"id":item["id"],"expected_updated_at":item["updated_at"]}),
        )
        .await;
    assert_eq!(archived.is_error, Some(false), "{archived:?}");
    assert_eq!(
        adapter
            .call("health_event_get", json!({"id":item["id"]}))
            .await
            .is_error,
        Some(true)
    );
    let read = adapter
        .call(
            "health_event_get",
            json!({"id":item["id"],"include_archived":true}),
        )
        .await;
    assert_eq!(read.is_error, Some(false), "{read:?}");
    let read = read.structured_content.unwrap();
    assert_eq!(
        adapter
            .call(
                "health_event_restore",
                json!({"id":item["id"],"expected_updated_at":read["updated_at"]})
            )
            .await
            .is_error,
        Some(false)
    );
}

#[tokio::test]
async fn new_data_reads_do_not_initialize_missing_stores_or_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    let adapter = McpAdapter::new(cfg.clone()).unwrap();
    for (name, args) in [
        ("todo_list", json!({"scope":"today","today":"2026-10-03"})),
        ("ledger_doctor", json!({})),
        ("ledger_export", json!({"include_archived":true})),
        ("ledger_entry_list", json!({"include_archived":true})),
        ("health_event_list", json!({"metrics_only":true})),
    ] {
        let result = adapter.call(name, args).await;
        assert_eq!(result.is_error, Some(true), "{name}: {result:?}");
        let text = serde_json::to_string(&result).unwrap();
        assert!(!text.contains(temp.path().to_str().unwrap()));
    }
    assert!(!cfg.todo_db.exists());
    assert!(!cfg.ledger_db.exists());
    assert!(!cfg.health_db.exists());
    assert!(!adapter.receipt_path.exists());
}

#[tokio::test]
async fn health_categories_match_domain_and_condition_is_a_metric_key() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    health_engine::infrastructure::sqlite::SqliteHealthRepository::open(&cfg.health_db).unwrap();
    health_engine::infrastructure::media::LocalMediaStore::new(&cfg.health_media_dir).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    let spec = adapter
        .catalog
        .iter()
        .find(|s| s.tool.name == "health_event_list")
        .unwrap();
    for category in ["weight", "bowel", "sleep", "lab", "symptom", "medication"] {
        assert!(
            serde_json::from_value::<health_engine::domain::HealthCategory>(json!(category))
                .is_ok()
        );
        assert!(spec.validator.is_valid(&json!({"category":category})));
    }
    let invalid = adapter
        .call("health_event_list", json!({"category":"overall_condition"}))
        .await;
    assert_eq!(
        invalid.structured_content.unwrap()["code"],
        "validation_error"
    );
    let created=adapter.call("health_daily_upsert",json!({"metrics":[{"occurred_at":"2026-10-03T09:00:00+09:00","details":{"kind":"overall_condition","score":7}}]})).await;
    assert_eq!(created.is_error, Some(false), "{created:?}");
    let id = created.structured_content.unwrap()["items"][0]["id"].clone();
    let page = adapter
        .call(
            "health_event_list",
            json!({"category":"symptom","metric_key":"overall_condition","metrics_only":true}),
        )
        .await;
    assert_eq!(page.is_error, Some(false), "{page:?}");
    assert_eq!(page.structured_content.unwrap()["items"][0]["id"], id);
}

#[tokio::test]
async fn safely_uncommitted_busy_create_retries_same_key_then_replays_success() {
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let temp = tempfile::tempdir().unwrap();
    let mut adapter = McpAdapter::new(config(&temp)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    adapter.api = Router::new().route(
        "/api/v1/todo/tasks/propose",
        axum::routing::post(move || {
            let observed = observed.clone();
            async move {
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    crate::ApiError::from(ledger_engine::application::error::LedgerError::Busy(
                        "private database path".into(),
                    ))
                    .into_response()
                } else {
                    axum::Json(json!({"id":"created-once"})).into_response()
                }
            }
        }),
    );
    let args = json!({"title":"Retry safe","request_key":"safe-retry"});
    let first = adapter.call("todo_task_create", args.clone()).await;
    let error = first.structured_content.unwrap();
    assert_eq!(error["committed"], false);
    assert_eq!(error["retryable"], true);
    assert!(!error.to_string().contains("private database"));
    let second = adapter.call("todo_task_create", args.clone()).await;
    assert_eq!(second.is_error, Some(false));
    assert_eq!(
        second.structured_content.as_ref().unwrap()["id"],
        "created-once"
    );
    let third = adapter.call("todo_task_create", args).await;
    assert_eq!(second.structured_content, third.structured_content);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn uncertain_committed_and_nonretryable_receipts_never_release_claims() {
    for error in [
        json!({"committed":null,"retryable":true}),
        json!({"retryable":true}),
        json!({"committed":true,"retryable":true}),
        json!({"committed":false,"retryable":false}),
        json!({"committed":false}),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("retry.sqlite");
        assert!(matches!(
            receipts::claim(&path, "key", "digest").unwrap(),
            receipts::Claim::New
        ));
        let result = CallToolResult::structured_error(error);
        receipts::finish(&path, "key", "digest", &result).unwrap();
        assert!(matches!(
            receipts::claim(&path, "key", "digest").unwrap(),
            receipts::Claim::Replay(_)
        ));
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("retry.sqlite");
    receipts::claim(&path, "key", "digest").unwrap();
    let result = CallToolResult::structured(json!({"committed":false,"retryable":true}));
    receipts::finish(&path, "key", "digest", &result).unwrap();
    assert!(matches!(
        receipts::claim(&path, "key", "digest").unwrap(),
        receipts::Claim::Replay(_)
    ));
}

async fn rpc_json(
    app: &axum::Router,
    headers: &[(&str, &str)],
    method: &str,
    params: Value,
) -> Value {
    let response = rpc_as(app, headers, method, params).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn listed(result: &Value) -> Vec<String> {
    result["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn todo_store(cfg: &RavenApiConfig) {
    let connection =
        todo_engine::infrastructure::sqlite::connect(cfg.todo_db.to_str().unwrap()).unwrap();
    todo_engine::infrastructure::sqlite::init_schema(&connection).unwrap();
}

#[test]
fn every_catalog_tool_requires_known_scopes() {
    for spec in catalog::build() {
        let required = policy::required(&spec.tool.name)
            .unwrap_or_else(|| panic!("{} has no required scope", spec.tool.name));
        assert!(!required.is_empty());
        assert!(required.iter().all(|scope| policy::SCOPES.contains(scope)));
    }
    assert_eq!(policy::required("todo_unknown_tool"), None);
}

#[test]
fn tool_policy_matches_gateway_domain_and_media_rules() {
    let scopes = |list: &str| list.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let read = scopes("raven.health.read raven.health.write");
    let media = scopes("raven.health.read raven.health.write raven.health.media");
    let allowed = |name, args: Value, scopes: &[String]| policy::allowed(name, &args, scopes);
    assert!(allowed(
        "todo_get",
        json!({"id":"x"}),
        &scopes("raven.todo.read")
    ));
    assert!(!allowed(
        "todo_get",
        json!({"id":"x"}),
        &scopes("raven.todo.write")
    ));
    assert!(!allowed(
        "todo_task_create",
        json!({}),
        &scopes("raven.todo.read")
    ));
    assert!(!allowed(
        "ledger_entry_create",
        json!({}),
        &scopes("raven.todo.write")
    ));
    assert!(allowed(
        "ledger_entry_create",
        json!({}),
        &scopes("raven.ledger.write")
    ));
    assert!(!allowed(
        "raven_dashboard",
        json!({}),
        &scopes("raven.todo.read raven.ledger.read raven.health.read")
    ));
    assert!(!allowed(
        "ledger_export",
        json!({}),
        &scopes("raven.ledger.read")
    ));
    assert!(!allowed(
        "ledger_account_category_purge",
        json!({}),
        &scopes("raven.ledger.write")
    ));
    assert!(allowed(
        "ledger_account_category_purge",
        json!({}),
        &scopes("raven.ledger.write raven.ledger.purge")
    ));
    assert!(!allowed("health_diet_image_get", json!({}), &read));
    assert!(allowed("health_diet_image_get", json!({}), &media));
    assert!(allowed(
        "health_audit",
        json!({"record_type":"diet_entry"}),
        &read
    ));
    assert!(!allowed(
        "health_audit",
        json!({"record_type":"media_file"}),
        &read
    ));
    assert!(allowed(
        "health_audit",
        json!({"record_type":"media_file"}),
        &media
    ));
    assert!(!allowed(
        "health_search",
        json!({"scope":"health.other"}),
        &media
    ));
    assert!(allowed(
        "health_search",
        json!({"scope":"health.diet"}),
        &read
    ));
    assert!(!allowed(
        "health_diet_update",
        json!({"remove_image":true}),
        &read
    ));
    assert!(allowed(
        "health_diet_update",
        json!({"remove_image":false}),
        &read
    ));
    assert!(allowed(
        "health_diet_update",
        json!({"remove_image":true}),
        &media
    ));
    assert!(!allowed("todo_get", json!({}), &[]));
}

#[tokio::test]
async fn gateway_grant_with_six_scopes_lists_and_calls_read_and_write_tools_as_before() {
    use access::tests::{GATEWAY, SIX_SCOPES, access_token, scope_assertion};
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    todo_store(&cfg);
    let (auth, _) = access::tests::auth_and_token();
    let app = router_with_auth(cfg, auth).unwrap();
    let token = access_token(Some(GATEWAY));
    let full = scope_assertion(&format!(
        "{SIX_SCOPES} raven.ledger.export raven.ledger.purge raven.health.media"
    ));
    let all: Vec<String> = catalog::build()
        .into_iter()
        .map(|spec| spec.tool.name.to_string())
        .collect();
    assert!(!all.iter().any(|tool| tool == "raven_dashboard"));
    let headers = [
        ("cf-access-jwt-assertion", token.as_str()),
        ("raven-scope-assertion", full.as_str()),
    ];
    assert_eq!(
        listed(&rpc_json(&app, &headers, "tools/list", json!({})).await),
        all
    );
    let six = scope_assertion(SIX_SCOPES);
    let headers = [
        ("cf-access-jwt-assertion", token.as_str()),
        ("raven-scope-assertion", six.as_str()),
    ];
    let tools = listed(&rpc_json(&app, &headers, "tools/list", json!({})).await);
    for name in [
        "todo_task_create",
        "todo_get",
        "ledger_entry_create",
        "ledger_search",
        "health_diet_create",
        "health_daily_upsert",
    ] {
        assert!(tools.iter().any(|tool| tool == name), "{name}");
    }
    for name in [
        "raven_dashboard",
        "ledger_export",
        "ledger_account_category_purge",
        "health_diet_image_get",
        "health_diet_image_create",
    ] {
        assert!(!tools.iter().any(|tool| tool == name), "{name}");
    }
    let created = rpc_json(
        &app,
        &headers,
        "tools/call",
        json!({"name":"todo_task_create","arguments":{"title":"Gateway task"}}),
    )
    .await;
    assert_eq!(created["result"]["isError"], false, "{created}");
    let id = created["result"]["structuredContent"]["id"].clone();
    let read = rpc_json(
        &app,
        &headers,
        "tools/call",
        json!({"name":"todo_get","arguments":{"id":id}}),
    )
    .await;
    assert_eq!(read["result"]["isError"], false, "{read}");
    assert_eq!(read["result"]["structuredContent"]["title"], "Gateway task");
}

/// Captures every tracing event, at every level, as text.
#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<String>>);

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Text<'a>(&'a mut String);
        impl tracing::field::Visit for Text<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{}={value:?} ", field.name()));
            }
        }
        let mut text = self.0.lock().unwrap();
        event.record(&mut Text(&mut text));
        text.push('\n');
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn direct_read_only_caller_is_limited_and_denials_log_no_credentials() {
    use access::tests::{CURSOR_CLIENT, GATEWAY, READER, access_token, scope_assertion};
    let _serial = access::tests::DENIAL_LOGS.lock().await;
    let logs = Logs::default();
    let _guard = tracing::subscriber::set_default(logs.clone());
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    todo_store(&cfg);
    let (auth, _) = access::tests::auth_and_token();
    let app = router_with_auth(cfg, auth).unwrap();
    let reader = access_token(Some(READER));
    let headers = [("cf-access-jwt-assertion", reader.as_str())];
    let tools = listed(&rpc_json(&app, &headers, "tools/list", json!({})).await);
    assert!(tools.iter().any(|tool| tool == "todo_options"));
    assert!(tools.iter().all(|tool| tool.starts_with("todo_")));
    assert!(
        !tools
            .iter()
            .any(|tool| tool.ends_with("_create") || tool.ends_with("_update"))
    );
    let options = rpc_json(
        &app,
        &headers,
        "tools/call",
        json!({"name":"todo_options","arguments":{"type":"task"}}),
    )
    .await;
    assert_eq!(options["result"]["isError"], false, "{options}");
    for name in ["todo_task_create", "ledger_search", "health_search"] {
        let denied = rpc_json(
            &app,
            &headers,
            "tools/call",
            json!({"name":name,"arguments":{"title":"Denied"}}),
        )
        .await;
        assert_eq!(denied["error"]["code"], -32602, "{denied}");
        assert_eq!(
            denied["error"]["message"],
            "Tool unavailable for this permission"
        );
    }
    let unknown_dashboard = rpc_json(
        &app,
        &headers,
        "tools/call",
        json!({"name":"raven_dashboard","arguments":{}}),
    )
    .await;
    assert_eq!(
        unknown_dashboard["error"]["code"], -32602,
        "{unknown_dashboard}"
    );
    assert_eq!(
        unknown_dashboard["error"]["message"],
        "Unknown tool; read tools/list"
    );
    let gateway = access_token(Some(GATEWAY));
    let forged = format!("{}x", scope_assertion("raven.todo.read"));
    let response = rpc_as(
        &app,
        &[
            ("cf-access-jwt-assertion", gateway.as_str()),
            ("raven-scope-assertion", forged.as_str()),
        ],
        "tools/list",
        json!({}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // Parallel tests also hit the "authorized" callsite, which may have cached interest
    // before this subscriber existed; the callsite is registered by now, so refresh it.
    tracing::callsite::rebuild_interest_cache();
    let read_only = scope_assertion("raven.todo.read");
    let gateway_headers = [
        ("cf-access-jwt-assertion", gateway.as_str()),
        ("raven-scope-assertion", read_only.as_str()),
    ];
    let denied = rpc_json(
        &app,
        &gateway_headers,
        "tools/call",
        json!({"name":"ledger_entry_create","arguments":{}}),
    )
    .await;
    assert_eq!(denied["error"]["code"], -32602, "{denied}");
    let text = logs.0.lock().unwrap().clone();
    assert!(text.contains("todo_task_create"), "{text}");
    assert!(text.contains(READER), "{text}");
    assert!(text.contains(GATEWAY), "{text}");
    let authorized = text
        .lines()
        .find(|line| line.contains("MCP request authorized") && line.contains(GATEWAY))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(authorized.contains(CURSOR_CLIENT), "{text}");
    let denial = text
        .lines()
        .find(|line| line.contains("missing scope") && line.contains("ledger_entry_create"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        denial.contains(GATEWAY) && denial.contains(CURSOR_CLIENT),
        "{text}"
    );
    for secret in [&reader, &gateway, &forged, &read_only] {
        for part in secret.split('.') {
            assert!(!text.contains(part), "credential text logged: {text}");
        }
    }
}

#[test]
fn ledger_account_tools_accept_optional_bounded_purpose() {
    let tools = catalog::build();
    let find = |name: &str| tools.iter().find(|spec| spec.tool.name == name).unwrap();
    let create = find("ledger_account_create");
    let base = json!({"name":"Wallet","category":"Cash","currency":"KRW","opening_balance":"0"});
    assert!(create.validator.is_valid(&base));
    let mut with_purpose = base.clone();
    with_purpose["purpose"] = json!("Daily spending");
    assert!(create.validator.is_valid(&with_purpose));
    with_purpose["purpose"] = json!("x".repeat(500));
    assert!(create.validator.is_valid(&with_purpose));
    with_purpose["purpose"] = json!("x".repeat(501));
    assert!(!create.validator.is_valid(&with_purpose));
    with_purpose["purpose"] = json!(7);
    assert!(!create.validator.is_valid(&with_purpose));

    let update = find("ledger_account_update");
    assert!(
        update
            .validator
            .is_valid(&json!({"id":"account-1","purpose":"Bills"}))
    );
    assert!(
        update
            .validator
            .is_valid(&json!({"id":"account-1","purpose":null}))
    );
    let schema = serde_json::to_value(&*update.tool.input_schema).unwrap();
    assert!(
        schema["properties"]["purpose"]["description"]
            .as_str()
            .unwrap()
            .contains("null")
    );
    assert!(
        update
            .tool
            .description
            .as_deref()
            .unwrap()
            .contains("purpose")
    );
}

#[tokio::test]
async fn ledger_account_purpose_round_trips_through_mcp_tools() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(&temp);
    ledger_engine::infrastructure::sqlite::SqliteLedgerRepository::open(&cfg.ledger_db).unwrap();
    let adapter = McpAdapter::new(cfg).unwrap();
    for (name, args) in [
        (
            "ledger_currency_create",
            json!({"code":"KRW","name":"Won","symbol":"W","decimal_places":0}),
        ),
        ("ledger_account_category_create", json!({"name":"Cash"})),
    ] {
        let result = adapter.call(name, args).await;
        assert_eq!(result.is_error, Some(false), "{result:?}");
    }
    let created = adapter
        .call(
            "ledger_account_create",
            json!({"name":"Wallet","category":"Cash","currency":"KRW","opening_balance":"0","purpose":" Lunch money "}),
        )
        .await;
    assert_eq!(created.is_error, Some(false), "{created:?}");
    let created = created.structured_content.unwrap();
    assert_eq!(created["purpose"], "Lunch money");

    let search = adapter
        .call(
            "ledger_search",
            json!({"scope":"ledger.accounts","filters":[{"field":"purpose","operator":"contains","value":{"text":"lunch"}}],"sorts":[{"field":"purpose","direction":"asc"}]}),
        )
        .await;
    assert_eq!(search.is_error, Some(false), "{search:?}");
    let items = search.structured_content.unwrap()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["record"]["account"]["purpose"], "Lunch money");

    let cleared = adapter
        .call(
            "ledger_account_update",
            json!({"id":created["id"],"purpose":null}),
        )
        .await;
    assert_eq!(cleared.is_error, Some(false), "{cleared:?}");
    assert!(cleared.structured_content.unwrap()["purpose"].is_null());

    let listed = adapter
        .call("ledger_account_list", json!({"query":"Wallet"}))
        .await;
    assert_eq!(listed.is_error, Some(false), "{listed:?}");
    let listed = listed.structured_content.unwrap();
    assert!(listed["items"][0]["purpose"].is_null());
    assert!(
        listed["items"][0]
            .as_object()
            .unwrap()
            .contains_key("purpose")
    );
}

#[tokio::test]
async fn mcp_exposes_no_retention_maintenance_routes_or_tools() {
    let temp = tempfile::tempdir().unwrap();
    let adapter = McpAdapter::new(config(&temp)).unwrap();
    assert!(
        adapter
            .catalog
            .iter()
            .all(|spec| !spec.path.contains("maintenance") && !spec.path.contains("integrations"))
    );
    assert!(
        adapter
            .catalog
            .iter()
            .all(|spec| !spec.tool.name.contains("google") && !spec.tool.name.contains("calendar"))
    );
    for (method, uri) in [
        ("GET", "/api/v1/integrations/google-calendar"),
        ("GET", "/api/v1/integrations/google-calendar/calendars"),
        ("POST", "/api/v1/integrations/google-calendar/sync"),
        ("POST", "/api/v1/integrations/google-calendar/connect"),
        ("GET", "/__raven/google-calendar/callback"),
        ("GET", "/api/v1/maintenance/retention"),
        ("GET", "/api/v1/maintenance/retention/preview"),
        ("POST", "/api/v1/maintenance/retention/run"),
    ] {
        let response = adapter
            .api
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(
                        axum::http::header::AUTHORIZATION,
                        adapter.authorization.clone(),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    assert!(!temp.path().join("maintenance").exists());
    assert!(!temp.path().join("integrations").exists());
}
