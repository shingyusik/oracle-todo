//! `raven linear ...`: shares the same `Linear` runtime as the UI/API routes and scheduler.
//! JSON output matches the HTTP API response bodies.

use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::http::Uri;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use raven_api::Linear;
use raven_api::linear::{
    AssigneeFilter, CALLBACK_PATH, LinearError, LinearProjectSummaryView, LinearSettingsUpdate,
    LinearStatus, LinearSyncReport, LinearTeamView, Secret, SyncOptions, TitleFormat, Trigger,
    parse_callback_query,
};
use serde::Serialize;

use crate::cli::{
    LinearAssigneeArg, LinearClientCommand, LinearCommand, LinearConnectArgs, LinearProjectsArgs,
    LinearSetArgs, LinearSyncArgs, LinearTitleFormatArg, OutputFormat,
};
use crate::config::RavenPaths;
use crate::errors::CliError;

const MAX_SECRET_FILE_BYTES: u64 = 16 * 1024;

pub fn runtime(paths: &RavenPaths) -> Result<Linear> {
    Linear::builder(paths.home(), paths.todo_db()).build()
}

pub fn run(paths: &RavenPaths, command: LinearCommand) -> Result<()> {
    let linear = runtime(paths)?;
    let tokio = tokio::runtime::Runtime::new()?;
    let result = tokio.block_on(execute(&linear, command));
    tokio.shutdown_background();
    result
}

async fn execute(linear: &Linear, command: LinearCommand) -> Result<()> {
    match command {
        LinearCommand::Client {
            command:
                LinearClientCommand::Set {
                    client_id,
                    client_secret_file,
                },
        } => {
            let secret = match client_secret_file {
                Some(path) => Some(read_secret_file(&path)?),
                None => None,
            };
            let has_secret = secret.is_some();
            let stored_id = linear
                .set_oauth_client(&client_id, secret)
                .map_err(cli_error)?;
            print_compact(&ClientView {
                configured: true,
                client_id: Some(stored_id),
                has_client_secret: has_secret,
            });
        }
        LinearCommand::Client {
            command: LinearClientCommand::Show(args),
        } => {
            let client = linear.oauth_client().map_err(cli_error)?;
            let view = ClientView {
                configured: client.is_some(),
                has_client_secret: client.as_ref().is_some_and(|c| c.client_secret.is_some()),
                client_id: client.map(|c| c.client_id),
            };
            match args.format {
                OutputFormat::Json => print_pretty(&view),
                OutputFormat::Table => {
                    println!("configured: {}", view.configured);
                    println!("client_id: {}", view.client_id.as_deref().unwrap_or("-"));
                    println!("has_client_secret: {}", view.has_client_secret);
                }
            }
        }
        LinearCommand::Connect(args) => {
            let status = connect(linear, &args, |url| {
                eprintln!("Open this URL to connect Linear:\n{url}");
                if !args.no_open
                    && let Err(error) = open_browser(url)
                {
                    tracing::warn!(event = "browser_open_failed", %error, "browser could not be opened");
                }
            })
            .await?;
            print_compact(&status);
        }
        LinearCommand::Status(args) => {
            let status = linear.status().map_err(cli_error)?;
            match args.format {
                OutputFormat::Json => print_pretty(&status),
                OutputFormat::Table => print_status(&status),
            }
        }
        LinearCommand::Teams(args) => {
            let teams = linear.list_teams().await.map_err(cli_error)?;
            match args.format {
                OutputFormat::Json => print_pretty(&TeamsView { teams }),
                OutputFormat::Table => print_teams(&teams),
            }
        }
        LinearCommand::Projects(args) => projects(linear, args).await?,
        LinearCommand::Set(args) => set(linear, args)?,
        LinearCommand::Sync(args) => sync(linear, args).await?,
        LinearCommand::Disconnect(args) => print_compact(
            &linear
                .disconnect(args.forget_links)
                .await
                .map_err(cli_error)?,
        ),
    }
    Ok(())
}

#[derive(Serialize)]
struct ClientView {
    configured: bool,
    client_id: Option<String>,
    has_client_secret: bool,
}

#[derive(Serialize)]
struct TeamsView {
    teams: Vec<LinearTeamView>,
}

#[derive(Serialize)]
struct ProjectsView {
    projects: Vec<LinearProjectSummaryView>,
}

fn read_secret_file(path: &Path) -> Result<Secret> {
    let file = fs::File::open(path).map_err(|_| {
        CliError::new(
            "validation_error",
            "Could not read client secret file.",
            2,
            Some(false),
            false,
        )
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_SECRET_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            CliError::new(
                "validation_error",
                "Could not read client secret file.",
                2,
                Some(false),
                false,
            )
        })?;
    if bytes.len() as u64 > MAX_SECRET_FILE_BYTES {
        return Err(CliError::new(
            "validation_error",
            "Client secret file is too large.",
            2,
            Some(false),
            false,
        )
        .into());
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        CliError::new(
            "validation_error",
            "Client secret file must be UTF-8.",
            2,
            Some(false),
            false,
        )
    })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(CliError::new(
            "validation_error",
            "Client secret file is empty.",
            2,
            Some(false),
            false,
        )
        .into());
    }
    Ok(Secret::new(trimmed))
}

async fn projects(linear: &Linear, args: LinearProjectsArgs) -> Result<()> {
    let team_ids = match args
        .team
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(filter) => {
            let teams = linear.list_teams().await.map_err(cli_error)?;
            let matched = teams
                .iter()
                .find(|t| t.id == filter || t.key.eq_ignore_ascii_case(filter))
                .map(|t| t.id.clone())
                .unwrap_or_else(|| filter.to_owned());
            vec![matched]
        }
        None => Vec::new(),
    };
    let projects = linear.list_projects(team_ids).await.map_err(cli_error)?;
    match args.format {
        OutputFormat::Json => print_pretty(&ProjectsView { projects }),
        OutputFormat::Table => print_projects(&projects),
    }
    Ok(())
}

fn parse_csv_ids(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn set(linear: &Linear, args: LinearSetArgs) -> Result<()> {
    let status = linear
        .update_settings(LinearSettingsUpdate {
            enabled: args.enabled,
            poll_interval_secs: args.poll_interval_secs,
            team_ids: args.teams.as_deref().map(parse_csv_ids),
            assignee_filter: args.assignee.map(|a| match a {
                LinearAssigneeArg::Me => AssigneeFilter::Me,
                LinearAssigneeArg::All => AssigneeFilter::All,
            }),
            project_ids: args.projects.as_deref().map(parse_csv_ids),
            include_backlog: args.include_backlog,
            include_triage: args.include_triage,
            include_completed_on_first_sync: args.include_completed,
            sync_description: args.sync_description,
            title_format: args.title_format.map(|f| match f {
                LinearTitleFormatArg::IdentifierPrefix => TitleFormat::IdentifierPrefix,
                LinearTitleFormatArg::TitleOnly => TitleFormat::Plain,
            }),
        })
        .map_err(cli_error)?;
    print_compact(&status);
    Ok(())
}

async fn sync(linear: &Linear, args: LinearSyncArgs) -> Result<()> {
    let report = linear
        .sync(
            Trigger::Manual,
            SyncOptions {
                dry_run: args.dry_run,
                allow_mass_archive: args.allow_mass_archive,
            },
        )
        .await
        .map_err(cli_error)?;
    match args.format {
        OutputFormat::Json => print_pretty(&report),
        OutputFormat::Table => print_report(&report),
    }
    outcome_error(&report)
}

fn outcome_error(report: &LinearSyncReport) -> Result<()> {
    if report.dry_run {
        return Ok(());
    }
    match report.outcome.as_str() {
        "partial" | "failed" => Err(CliError::new(
            "linear_sync_failed",
            "Linear sync did not complete.",
            1,
            None,
            true,
        )
        .into()),
        "guard_tripped" => Err(CliError::new(
            "linear_guard_tripped",
            "Sync stopped before mass archive; rerun with --allow-mass-archive to apply.",
            2,
            Some(false),
            false,
        )
        .into()),
        "reauth_required" => Err(cli_error(LinearError::ReauthRequired)),
        _ => Ok(()),
    }
}

/// Runs a temporary loopback listener on `127.0.0.1:<port>` for Linear's redirect, calls
/// `show_url` with the authorization URL, and waits up to `--timeout-secs`.
pub async fn connect(
    linear: &Linear,
    args: &LinearConnectArgs,
    show_url: impl FnOnce(&str),
) -> Result<LinearStatus> {
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, args.port))).await?;
    let addr = listener.local_addr()?;
    let redirect_uri = format!("http://{addr}{CALLBACK_PATH}");
    let start = linear.begin_connect(&redirect_uri).map_err(cli_error)?;
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<Result<LinearStatus, LinearError>>(1);
    let handler_linear = linear.clone();
    let app = Router::new().route(
        CALLBACK_PATH,
        get(move |uri: Uri| {
            let linear = handler_linear.clone();
            let sender = sender.clone();
            async move {
                let result = match parse_callback_query(uri.query().unwrap_or_default()) {
                    Ok((state, code)) => linear.complete_connect(&state, &code).await,
                    Err(error) => Err(error),
                };
                let page = if result.is_ok() {
                    "Linear is connected. You can close this window."
                } else {
                    "Linear could not be connected. Return to the terminal."
                };
                let _ = sender.send(result).await;
                (
                    [
                        (axum::http::header::CACHE_CONTROL, "no-store"),
                        (axum::http::header::REFERRER_POLICY, "no-referrer"),
                    ],
                    Html(format!(
                        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Raven</title></head><body><p>{page}</p></body></html>"
                    )),
                )
                    .into_response()
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    show_url(&start.authorization_url);
    let outcome =
        tokio::time::timeout(Duration::from_secs(args.timeout_secs), receiver.recv()).await;
    server.abort();
    match outcome {
        Ok(Some(result)) => result.map_err(cli_error),
        Ok(None) => Err(anyhow::anyhow!("connect listener stopped")),
        Err(_) => Err(CliError::new(
            "linear_connect_timeout",
            "Timed out waiting for Linear's redirect.",
            1,
            Some(false),
            true,
        )
        .into()),
    }
}

pub fn cli_error(error: LinearError) -> anyhow::Error {
    let (code, message, exit, retryable) = match &error {
        LinearError::NotConfigured => (
            "linear_not_configured",
            "Linear access is not set up; run `raven linear client set --client-id <ID>`.",
            2,
            false,
        ),
        LinearError::NotConnected => (
            "linear_not_connected",
            "Linear is not connected; run `raven linear connect`.",
            2,
            false,
        ),
        LinearError::ReauthRequired => (
            "linear_reauth_required",
            "Linear access expired or was revoked; run `raven linear connect`.",
            2,
            false,
        ),
        LinearError::SyncInProgress => (
            "linear_sync_in_progress",
            "A Linear sync is already in progress.",
            2,
            true,
        ),
        LinearError::NoTeamsSelected => (
            "linear_no_teams_selected",
            "No Linear teams are selected; run `raven linear set --teams <ID,...>`.",
            2,
            false,
        ),
        LinearError::Upstream(_) => (
            "upstream_unavailable",
            "Linear is unavailable; try again later.",
            1,
            true,
        ),
        LinearError::Validation { field } => {
            let mut result = CliError::new(
                "validation_error",
                "Input validation failed.",
                2,
                Some(false),
                false,
            );
            let detail = match *field {
                "poll_interval_secs" => "Use 60 through 3600 seconds.",
                "client_id" => "Provide a non-empty ASCII client ID.",
                "client_secret" => "Provide a non-empty ASCII client secret.",
                _ => "Invalid value.",
            };
            result.fields.insert((*field).to_owned(), detail.to_owned());
            return result.into();
        }
        LinearError::Storage(_) | LinearError::TodoUnavailable => {
            ("internal_error", "Linear sync failed.", 1, false)
        }
    };
    CliError::new(code, message, exit, Some(false), retryable).into()
}

fn print_status(status: &LinearStatus) {
    println!("configured: {}", status.configured);
    println!("connection: {}", status.connection);
    if let Some(account) = &status.account {
        println!("workspace: {}", account.workspace_name);
        println!("viewer: {}", account.viewer_name);
    }
    println!("enabled: {}", status.settings.enabled);
    println!("poll_interval_secs: {}", status.settings.poll_interval_secs);
    println!(
        "team_ids: {}",
        if status.settings.team_ids.is_empty() {
            "-".to_owned()
        } else {
            status.settings.team_ids.join(",")
        }
    );
    println!(
        "assignee_filter: {}",
        match status.settings.assignee_filter {
            AssigneeFilter::Me => "me",
            AssigneeFilter::All => "all",
        }
    );
    println!(
        "title_format: {}",
        match status.settings.title_format {
            TitleFormat::IdentifierPrefix => "identifier_prefix",
            TitleFormat::Plain => "title_only",
        }
    );
    println!("first_sync_pending: {}", status.first_sync_pending);
    println!(
        "links: projects={} tasks={} error={}",
        status.links.projects, status.links.tasks, status.links.error
    );
    if let Some(last) = &status.last_sync {
        println!(
            "last_sync: outcome={} trigger={} finished_at={}",
            last.outcome,
            last.trigger,
            last.finished_at.as_deref().unwrap_or("-")
        );
    }
}

fn print_teams(teams: &[LinearTeamView]) {
    if teams.is_empty() {
        println!("No teams found.");
        return;
    }
    println!("KEY\tID\tNAME");
    for team in teams {
        println!("{}\t{}\t{}", team.key, team.id, team.name);
    }
}

fn print_projects(projects: &[LinearProjectSummaryView]) {
    if projects.is_empty() {
        println!("No projects found.");
        return;
    }
    println!("ID\tSTATE\tTEAMS\tNAME");
    for project in projects {
        println!(
            "{}\t{}\t{}\t{}",
            project.id,
            project.state,
            project.team_ids.join(","),
            project.name
        );
    }
}

fn print_report(report: &LinearSyncReport) {
    println!(
        "outcome={} dry_run={} guard_tripped={} projects(+{} ~{} ✓{} -{}) tasks(+{} ~{} ✓{} -{}) failed={}",
        report.outcome,
        report.dry_run,
        report.guard_tripped,
        report.projects_create,
        report.projects_update,
        report.projects_complete,
        report.projects_archive,
        report.tasks_create,
        report.tasks_update,
        report.tasks_complete,
        report.tasks_archive,
        report.failed,
    );
}

fn print_compact<T: Serialize>(value: &T) {
    println!("{}", serde_json::to_string(value).unwrap_or_default());
}

fn print_pretty<T: Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    let child = command.spawn()?;
    reap_child(child);
    Ok(())
}

fn reap_child(mut child: Child) -> JoinHandle<std::io::Result<ExitStatus>> {
    std::thread::spawn(move || child.wait())
}

#[cfg(test)]
mod tests;
