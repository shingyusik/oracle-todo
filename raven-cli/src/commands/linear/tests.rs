use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use raven_api::linear::{
    AccessToken, AssigneeFilter, IssueQuery, Linear, LinearApi, LinearFuture, LinearIssue,
    LinearOAuthApi, LinearProject, LinearTeam, LinearViewer, OAuthClientConfig, ProjectQuery,
    Secret, TitleFormat, TokenResponse,
};
use tempfile::TempDir;
use time::OffsetDateTime;
use todo_engine::infrastructure::sqlite::{connect as connect_todo, init_schema};

use super::*;
use crate::cli::{Cli, Command, LinearClientCommand, LinearCommand};

#[derive(Clone, Default)]
struct FakeCliLinear;

impl LinearApi for FakeCliLinear {
    fn fetch_viewer<'a>(&'a self, _token: &'a AccessToken) -> LinearFuture<'a, LinearViewer> {
        Box::pin(async {
            Ok(LinearViewer {
                id: "v1".into(),
                name: "Bob".into(),
                display_name: Some("Bob".into()),
                email_redacted: Some("b***@acme.dev".into()),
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

impl LinearOAuthApi for FakeCliLinear {
    fn exchange_code<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _code: &'a Secret,
        _code_verifier: &'a Secret,
        _redirect_uri: &'a str,
    ) -> LinearFuture<'a, TokenResponse> {
        Box::pin(async {
            Ok(TokenResponse {
                access_token: AccessToken::new(Secret::new("at_cli")),
                refresh_token: Some(Secret::new("rt_cli")),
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
                access_token: AccessToken::new(Secret::new("at_cli_2")),
                refresh_token: Some(Secret::new("rt_cli_2")),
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

#[test]
fn parses_all_linear_subcommands_and_flags() {
    let cli = Cli::try_parse_from([
        "raven",
        "linear",
        "client",
        "set",
        "--client-id",
        "cid-1",
        "--client-secret-file",
        "/tmp/secret.txt",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Client {
                command: LinearClientCommand::Set { .. }
            }
        }
    ));

    let cli = Cli::try_parse_from([
        "raven",
        "linear",
        "set",
        "--enabled",
        "true",
        "--poll-interval-secs",
        "120",
        "--teams",
        "t1,t2",
        "--assignee",
        "all",
        "--projects",
        "p1",
        "--include-backlog",
        "true",
        "--include-triage",
        "false",
        "--include-completed",
        "true",
        "--sync-description",
        "false",
        "--title-format",
        "title-only",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Set(_)
        }
    ));

    let cli = Cli::try_parse_from([
        "raven",
        "linear",
        "connect",
        "--port",
        "0",
        "--no-open",
        "--timeout-secs",
        "30",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Connect(_)
        }
    ));

    let cli = Cli::try_parse_from([
        "raven",
        "linear",
        "sync",
        "--dry-run",
        "--allow-mass-archive",
        "--format",
        "json",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Sync(_)
        }
    ));

    let cli = Cli::try_parse_from(["raven", "linear", "projects", "--team", "ENG"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Projects(_)
        }
    ));

    let cli = Cli::try_parse_from(["raven", "linear", "disconnect", "--forget-links"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Linear {
            command: LinearCommand::Disconnect(_)
        }
    ));
}

#[tokio::test]
async fn cli_client_set_settings_sync_and_disconnect_flow() {
    let dir = TempDir::new().unwrap();
    let todo_db = dir.path().join("todo.sqlite");
    let conn = connect_todo(todo_db.to_str().unwrap()).unwrap();
    init_schema(&conn).unwrap();
    drop(conn);
    let secret_file = dir.path().join("secret.txt");
    std::fs::write(&secret_file, "  super-secret-value \n").unwrap();

    let fake = FakeCliLinear;
    let linear = Linear::builder(dir.path(), &todo_db)
        .api(Arc::new(fake.clone()))
        .oauth(Arc::new(fake))
        .clock(Arc::new(OffsetDateTime::now_utc))
        .monotonic(Arc::new(Instant::now))
        .sleeper(Arc::new(|_| Box::pin(async {})))
        .env_disabled(false)
        .build()
        .unwrap();

    // `client set` with secret file.
    execute(
        &linear,
        LinearCommand::Client {
            command: LinearClientCommand::Set {
                client_id: "cid-cli".into(),
                client_secret_file: Some(secret_file),
            },
        },
    )
    .await
    .unwrap();
    let cfg = linear.oauth_client().unwrap().unwrap();
    assert_eq!(cfg.client_id, "cid-cli");
    assert_eq!(
        cfg.client_secret.as_ref().map(Secret::expose),
        Some("super-secret-value")
    );

    // `set` updates settings.
    execute(
        &linear,
        LinearCommand::Set(LinearSetArgs {
            enabled: Some(true),
            poll_interval_secs: Some(180),
            teams: Some("team-1".into()),
            assignee: Some(LinearAssigneeArg::All),
            projects: Some(String::new()),
            include_backlog: Some(true),
            include_triage: None,
            include_completed: None,
            sync_description: Some(false),
            title_format: Some(LinearTitleFormatArg::TitleOnly),
        }),
    )
    .await
    .unwrap();
    let s = linear.settings().unwrap();
    assert!(s.enabled);
    assert_eq!(s.poll_interval_secs, 180);
    assert_eq!(s.team_ids, vec!["team-1"]);
    assert_eq!(s.assignee_filter, AssigneeFilter::All);
    assert!(s.project_ids.is_empty());
    assert!(s.include_backlog);
    assert!(!s.sync_description);
    assert_eq!(s.title_format, TitleFormat::Plain);

    // Connect via begin_connect + complete_connect, then run teams, projects, sync, disconnect.
    let start = linear
        .begin_connect("http://127.0.0.1:9999/__raven/linear/callback")
        .unwrap();
    let state = start
        .authorization_url
        .split("state=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    linear
        .complete_connect(&Secret::new(state), &Secret::new("code-cli"))
        .await
        .unwrap();

    execute(
        &linear,
        LinearCommand::Teams(crate::cli::LinearFormatArgs {
            format: OutputFormat::Json,
        }),
    )
    .await
    .unwrap();

    execute(
        &linear,
        LinearCommand::Projects(LinearProjectsArgs {
            team: Some("ENG".into()),
            format: OutputFormat::Table,
        }),
    )
    .await
    .unwrap();

    execute(
        &linear,
        LinearCommand::Sync(LinearSyncArgs {
            dry_run: true,
            allow_mass_archive: false,
            format: OutputFormat::Json,
        }),
    )
    .await
    .unwrap();

    execute(
        &linear,
        LinearCommand::Disconnect(crate::cli::LinearDisconnectArgs { forget_links: true }),
    )
    .await
    .unwrap();
    assert_eq!(linear.status().unwrap().connection, "disconnected");
}
