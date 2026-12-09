import {
  array,
  boolean,
  id,
  jsonRequest,
  nonEmptyString,
  nullableString,
  nullableTimestamp,
  RavenTransportError,
  record,
  requestJson,
  safeInteger,
  string,
  timestamp,
  type JsonObject,
} from "@/lib/raven-api";

export type LinearConnection = "disconnected" | "connected" | "reauth_required";

export type LinearAssigneeFilter = "me" | "all";

export type LinearTitleFormat = "identifier_prefix" | "title_only";

export type LinearAccount = {
  workspaceName: string;
  workspaceUrlKey: string | null;
  viewerName: string;
  viewerEmail: string | null;
};

export type LinearSettings = {
  enabled: boolean;
  pollIntervalSecs: number;
  teamIds: string[];
  assigneeFilter: LinearAssigneeFilter;
  projectIds: string[];
  includeBacklog: boolean;
  includeTriage: boolean;
  includeCompletedOnFirstSync: boolean;
  syncDescription: boolean;
  titleFormat: LinearTitleFormat;
};

export type LinearSettingsPatch = Partial<LinearSettings>;

export type LinearCounts = {
  projectsCreate: number;
  projectsUpdate: number;
  projectsComplete: number;
  projectsArchive: number;
  tasksCreate: number;
  tasksUpdate: number;
  tasksComplete: number;
  tasksArchive: number;
  failed: number;
};

export type LinearSyncRun = {
  runId: string;
  trigger: string;
  startedAt: string;
  finishedAt: string | null;
  outcome: string;
  counts: LinearCounts;
  errorKind: string | null;
  errorMessage: string | null;
};

export type LinearLinksSummary = {
  projects: number;
  tasks: number;
  error: number;
};

export type LinearStatus = {
  configured: boolean;
  connection: LinearConnection;
  account: LinearAccount | null;
  settings: LinearSettings;
  envOverride: "disabled" | null;
  schedule: { schedulerActive: boolean; nextRunAt: string | null };
  firstSyncPending: boolean;
  lastSync: LinearSyncRun | null;
  links: LinearLinksSummary;
};

export type LinearConnectStart = {
  authorizationUrl: string;
  expiresAt: string;
};

export type LinearTeam = {
  id: string;
  key: string;
  name: string;
};

export type LinearProjectSummary = {
  id: string;
  name: string;
  state: string;
  teamIds: string[];
};

export type LinearWorkspace = {
  teams: LinearTeam[];
  projects: LinearProjectSummary[];
};

export type LinearPreview = {
  firstSync: boolean;
  guardTripped: boolean;
  projectsCreate: number;
  projectsUpdate: number;
  projectsComplete: number;
  projectsArchive: number;
  tasksCreate: number;
  tasksUpdate: number;
  tasksComplete: number;
  tasksArchive: number;
};

export type LinearSyncOptions = {
  dryRun?: boolean;
  allowMassArchive?: boolean;
};

export type LinearSyncReport = {
  dryRun: boolean;
  guardTripped: boolean;
  outcome: string;
  projectsCreate: number;
  projectsUpdate: number;
  projectsComplete: number;
  projectsArchive: number;
  tasksCreate: number;
  tasksUpdate: number;
  tasksComplete: number;
  tasksArchive: number;
  failed: number;
  errorKind: string | null;
  errorMessage: string | null;
  lastSync: LinearSyncRun | null;
};

export type LinearDisconnectOptions = {
  forgetLinks?: boolean;
};

export const linearPollIntervalOptions: ReadonlyArray<{ secs: number; label: string }> = [
  { secs: 120, label: "Every 2 minutes" },
  { secs: 300, label: "Every 5 minutes" },
  { secs: 600, label: "Every 10 minutes" },
  { secs: 900, label: "Every 15 minutes" },
  { secs: 1800, label: "Every 30 minutes" },
];

export const linearPath = "/api/v1/integrations/linear";

export function decodeLinearStatus(value: unknown): LinearStatus {
  const body = record(value, "linear");
  const settings = record(body.settings, "settings");
  const schedule = record(body.schedule ?? { scheduler_active: false, next_run_at: null }, "schedule");
  const links = record(body.links ?? { projects: 0, tasks: 0, error: 0 }, "links");

  const connection = body.connection;
  if (connection !== "disconnected" && connection !== "connected" && connection !== "reauth_required") {
    throw new RavenTransportError("protocol");
  }

  const envOverride = body.env_override ?? null;
  if (envOverride !== null && envOverride !== "disabled") {
    throw new RavenTransportError("protocol");
  }

  const assigneeFilter = settings.assignee_filter ?? "me";
  if (assigneeFilter !== "me" && assigneeFilter !== "all") {
    throw new RavenTransportError("protocol");
  }

  const titleFormat = settings.title_format ?? "identifier_prefix";
  if (titleFormat !== "identifier_prefix" && titleFormat !== "title_only") {
    throw new RavenTransportError("protocol");
  }

  const account = body.account ?? null;

  return {
    configured: boolean(body.configured, "configured"),
    connection,
    account: account === null ? null : decodeAccount(account),
    settings: {
      enabled: boolean(settings.enabled, "settings.enabled"),
      pollIntervalSecs: count(settings.poll_interval_secs, "settings.poll_interval_secs"),
      teamIds: stringArray(settings.team_ids ?? [], "settings.team_ids"),
      assigneeFilter,
      projectIds: stringArray(settings.project_ids ?? [], "settings.project_ids"),
      includeBacklog: boolean(settings.include_backlog ?? false, "settings.include_backlog"),
      includeTriage: boolean(settings.include_triage ?? false, "settings.include_triage"),
      includeCompletedOnFirstSync: boolean(
        settings.include_completed_on_first_sync ?? false,
        "settings.include_completed_on_first_sync",
      ),
      syncDescription: boolean(settings.sync_description ?? true, "settings.sync_description"),
      titleFormat,
    },
    envOverride,
    schedule: {
      schedulerActive: boolean(schedule.scheduler_active ?? false, "schedule.scheduler_active"),
      nextRunAt: nullableTimestamp(schedule.next_run_at ?? null, "schedule.next_run_at"),
    },
    firstSyncPending: boolean(body.first_sync_pending ?? false, "first_sync_pending"),
    lastSync: decodeRun(body.last_sync ?? null),
    links: {
      projects: count(links.projects ?? 0, "links.projects"),
      tasks: count(links.tasks ?? 0, "links.tasks"),
      error: count(links.error ?? 0, "links.error"),
    },
  };
}

export function decodeLinearConnectStart(value: unknown): LinearConnectStart {
  const body = record(value, "connect");
  const authorizationUrl = nonEmptyString(body.authorization_url, "authorization_url");
  let parsed: URL;
  try {
    parsed = new URL(authorizationUrl);
  } catch {
    throw new RavenTransportError("protocol");
  }
  if (parsed.protocol !== "https:") throw new RavenTransportError("protocol");
  return {
    authorizationUrl,
    expiresAt: timestamp(body.expires_at, "expires_at"),
  };
}

export function decodeLinearWorkspace(value: unknown): LinearWorkspace {
  const body = record(value, "workspace");
  const teams = array(body.teams ?? [], "workspace.teams").map((item, index) => {
    const field = `workspace.teams.${index}`;
    const entry = record(item, field);
    return {
      id: nonEmptyString(entry.id, `${field}.id`),
      key: nonEmptyString(entry.key, `${field}.key`),
      name: string(entry.name ?? "", `${field}.name`),
    };
  });
  const projects = array(body.projects ?? [], "workspace.projects").map((item, index) => {
    const field = `workspace.projects.${index}`;
    const entry = record(item, field);
    return {
      id: nonEmptyString(entry.id, `${field}.id`),
      name: string(entry.name ?? "", `${field}.name`),
      state: string(entry.state ?? "", `${field}.state`),
      teamIds: stringArray(entry.team_ids ?? [], `${field}.team_ids`),
    };
  });
  return { teams, projects };
}

export function decodeLinearPreview(value: unknown): LinearPreview {
  const body = record(value, "preview");
  return {
    firstSync: boolean(body.first_sync ?? false, "preview.first_sync"),
    guardTripped: boolean(body.guard_tripped ?? false, "preview.guard_tripped"),
    projectsCreate: count(body.projects_create ?? 0, "preview.projects_create"),
    projectsUpdate: count(body.projects_update ?? 0, "preview.projects_update"),
    projectsComplete: count(body.projects_complete ?? 0, "preview.projects_complete"),
    projectsArchive: count(body.projects_archive ?? 0, "preview.projects_archive"),
    tasksCreate: count(body.tasks_create ?? 0, "preview.tasks_create"),
    tasksUpdate: count(body.tasks_update ?? 0, "preview.tasks_update"),
    tasksComplete: count(body.tasks_complete ?? 0, "preview.tasks_complete"),
    tasksArchive: count(body.tasks_archive ?? 0, "preview.tasks_archive"),
  };
}

export function decodeLinearSyncReport(value: unknown): LinearSyncReport {
  const body = record(value, "sync");
  const lastSync = decodeRun(body.last_sync ?? null);
  const outcome = body.outcome !== undefined
    ? nonEmptyString(body.outcome, "sync.outcome")
    : lastSync?.outcome ?? "ok";
  const guardTripped = body.guard_tripped !== undefined
    ? boolean(body.guard_tripped, "sync.guard_tripped")
    : outcome === "guard_tripped";
  const sourceCounts = lastSync?.counts;

  return {
    dryRun: boolean(body.dry_run ?? false, "sync.dry_run"),
    guardTripped,
    outcome,
    projectsCreate: count(body.projects_create ?? sourceCounts?.projectsCreate ?? 0, "sync.projects_create"),
    projectsUpdate: count(body.projects_update ?? sourceCounts?.projectsUpdate ?? 0, "sync.projects_update"),
    projectsComplete: count(body.projects_complete ?? sourceCounts?.projectsComplete ?? 0, "sync.projects_complete"),
    projectsArchive: count(body.projects_archive ?? sourceCounts?.projectsArchive ?? 0, "sync.projects_archive"),
    tasksCreate: count(body.tasks_create ?? sourceCounts?.tasksCreate ?? 0, "sync.tasks_create"),
    tasksUpdate: count(body.tasks_update ?? sourceCounts?.tasksUpdate ?? 0, "sync.tasks_update"),
    tasksComplete: count(body.tasks_complete ?? sourceCounts?.tasksComplete ?? 0, "sync.tasks_complete"),
    tasksArchive: count(body.tasks_archive ?? sourceCounts?.tasksArchive ?? 0, "sync.tasks_archive"),
    failed: count(body.failed ?? sourceCounts?.failed ?? 0, "sync.failed"),
    errorKind: nullableString(body.error_kind ?? lastSync?.errorKind ?? null, "sync.error_kind"),
    errorMessage: nullableString(
      body.error_message ?? lastSync?.errorMessage ?? null,
      "sync.error_message",
    ),
    lastSync,
  };
}

export function fetchLinearStatus(signal?: AbortSignal): Promise<LinearStatus> {
  return requestJson(linearPath, { cache: "no-store", signal }, decodeLinearStatus);
}

export function updateLinearSettings(patch: LinearSettingsPatch): Promise<LinearStatus> {
  const wire: JsonObject = {};
  if (patch.enabled !== undefined) wire.enabled = patch.enabled;
  if (patch.pollIntervalSecs !== undefined) wire.poll_interval_secs = patch.pollIntervalSecs;
  if (patch.teamIds !== undefined) wire.team_ids = patch.teamIds;
  if (patch.assigneeFilter !== undefined) wire.assignee_filter = patch.assigneeFilter;
  if (patch.projectIds !== undefined) wire.project_ids = patch.projectIds;
  if (patch.includeBacklog !== undefined) wire.include_backlog = patch.includeBacklog;
  if (patch.includeTriage !== undefined) wire.include_triage = patch.includeTriage;
  if (patch.includeCompletedOnFirstSync !== undefined) {
    wire.include_completed_on_first_sync = patch.includeCompletedOnFirstSync;
  }
  if (patch.syncDescription !== undefined) wire.sync_description = patch.syncDescription;
  if (patch.titleFormat !== undefined) wire.title_format = patch.titleFormat;

  return requestJson(linearPath, integrationRequest("PUT", wire), decodeLinearStatus);
}

export function beginLinearConnect(): Promise<LinearConnectStart> {
  return requestJson(
    `${linearPath}/connect`,
    integrationRequest("POST", {}),
    decodeLinearConnectStart,
  );
}

export function completeLinearConnect(redirectUrl: string): Promise<LinearStatus> {
  return requestJson(
    `${linearPath}/connect/complete`,
    integrationRequest("POST", { redirect_url: redirectUrl }),
    decodeLinearStatus,
  );
}

export function fetchLinearWorkspace(signal?: AbortSignal): Promise<LinearWorkspace> {
  return requestJson(
    `${linearPath}/workspace`,
    { cache: "no-store", signal },
    decodeLinearWorkspace,
  );
}

export function fetchLinearPreview(signal?: AbortSignal): Promise<LinearPreview> {
  return requestJson(
    `${linearPath}/preview`,
    { cache: "no-store", signal },
    decodeLinearPreview,
  );
}

export function runLinearSync(options: LinearSyncOptions = {}): Promise<LinearSyncReport> {
  const wire: JsonObject = {};
  if (options.dryRun !== undefined) wire.dry_run = options.dryRun;
  if (options.allowMassArchive !== undefined) wire.allow_mass_archive = options.allowMassArchive;

  return requestJson(
    `${linearPath}/sync`,
    integrationRequest("POST", wire),
    decodeLinearSyncReport,
  );
}

export function disconnectLinear(options: LinearDisconnectOptions = {}): Promise<LinearStatus> {
  const wire: JsonObject = {};
  if (options.forgetLinks !== undefined) wire.forget_links = options.forgetLinks;

  return requestJson(
    `${linearPath}/disconnect`,
    integrationRequest("POST", wire),
    decodeLinearStatus,
  );
}

/** The OAuth redirect URI is loopback-only, so connecting completes automatically only there. */
export function isLoopbackHostname(hostname: string): boolean {
  const host = hostname.toLowerCase();
  return host === "localhost" ||
    host === "[::1]" ||
    host === "::1" ||
    /^127(\.\d{1,3}){3}$/.test(host);
}

function integrationRequest(method: "POST" | "PUT", body: JsonObject): RequestInit {
  const init = jsonRequest(method, body);
  const headers = new Headers(init.headers);
  headers.set("X-Raven-Integration", "1");
  return { ...init, cache: "no-store", headers };
}

function decodeAccount(value: unknown): LinearAccount {
  const account = record(value, "account");
  return {
    workspaceName: string(account.workspace_name ?? "", "account.workspace_name"),
    workspaceUrlKey: nullableString(account.workspace_url_key ?? null, "account.workspace_url_key"),
    viewerName: string(account.viewer_name ?? "", "account.viewer_name"),
    viewerEmail: nullableString(account.viewer_email ?? null, "account.viewer_email"),
  };
}

function decodeRun(value: unknown): LinearSyncRun | null {
  if (value === null) return null;
  const run = record(value, "last_sync");
  return {
    runId: id(run.run_id, "last_sync.run_id"),
    trigger: nonEmptyString(run.trigger, "last_sync.trigger"),
    startedAt: timestamp(run.started_at, "last_sync.started_at"),
    finishedAt: nullableTimestamp(run.finished_at ?? null, "last_sync.finished_at"),
    outcome: nonEmptyString(run.outcome, "last_sync.outcome"),
    counts: decodeCounts(run.counts ?? {}, "last_sync.counts"),
    errorKind: nullableString(run.error_kind ?? null, "last_sync.error_kind"),
    errorMessage: nullableString(run.error_message ?? null, "last_sync.error_message"),
  };
}

function decodeCounts(value: unknown, field: string): LinearCounts {
  const body = record(value, field);
  return {
    projectsCreate: count(body.projects_create ?? 0, `${field}.projects_create`),
    projectsUpdate: count(body.projects_update ?? 0, `${field}.projects_update`),
    projectsComplete: count(body.projects_complete ?? 0, `${field}.projects_complete`),
    projectsArchive: count(body.projects_archive ?? 0, `${field}.projects_archive`),
    tasksCreate: count(body.tasks_create ?? 0, `${field}.tasks_create`),
    tasksUpdate: count(body.tasks_update ?? 0, `${field}.tasks_update`),
    tasksComplete: count(body.tasks_complete ?? 0, `${field}.tasks_complete`),
    tasksArchive: count(body.tasks_archive ?? 0, `${field}.tasks_archive`),
    failed: count(body.failed ?? 0, `${field}.failed`),
  };
}

function stringArray(value: unknown, field: string): string[] {
  return array(value, field).map((item, index) => nonEmptyString(item, `${field}.${index}`));
}

function count(value: unknown, field: string): number {
  const result = safeInteger(value, field);
  if (result < 0) throw new RavenTransportError("protocol");
  return result;
}
