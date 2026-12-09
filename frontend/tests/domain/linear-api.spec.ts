import { afterEach, describe, expect, it, vi } from "vitest";

import {
  beginLinearConnect,
  completeLinearConnect,
  decodeLinearConnectStart,
  decodeLinearPreview,
  decodeLinearStatus,
  decodeLinearSyncReport,
  decodeLinearWorkspace,
  disconnectLinear,
  fetchLinearPreview,
  fetchLinearStatus,
  fetchLinearWorkspace,
  isLoopbackHostname,
  runLinearSync,
  updateLinearSettings,
} from "@/features/workbench/api/linear";
import { RavenTransportError } from "@/lib/raven-api";

const counts = {
  projects_create: 1,
  projects_update: 2,
  projects_complete: 0,
  projects_archive: 0,
  tasks_create: 5,
  tasks_update: 3,
  tasks_complete: 1,
  tasks_archive: 0,
  failed: 0,
};

const statusWire = {
  configured: true,
  connection: "connected",
  account: {
    workspace_name: "Acme",
    workspace_url_key: "acme",
    viewer_name: "Jane Doe",
    viewer_email: "jane@acme.test",
  },
  settings: {
    enabled: true,
    poll_interval_secs: 300,
    team_ids: ["team-1"],
    assignee_filter: "me",
    project_ids: ["proj-1"],
    include_backlog: false,
    include_triage: true,
    include_completed_on_first_sync: false,
    sync_description: true,
    title_format: "identifier_prefix",
  },
  env_override: null,
  schedule: { scheduler_active: true, next_run_at: "2026-12-09T05:05:00Z" },
  first_sync_pending: false,
  last_sync: {
    run_id: "run-1",
    trigger: "scheduled",
    started_at: "2026-12-09T05:00:00Z",
    finished_at: "2026-12-09T05:00:02Z",
    outcome: "ok",
    counts,
    error_kind: null,
    error_message: null,
  },
  links: { projects: 2, tasks: 14, error: 1 },
};

const workspaceWire = {
  teams: [
    { id: "team-1", key: "SHI", name: "Engineering" },
  ],
  projects: [
    { id: "proj-1", name: "Q4 Launch", state: "started", team_ids: ["team-1"] },
  ],
};

const previewWire = {
  first_sync: true,
  guard_tripped: false,
  projects_create: 2,
  projects_update: 0,
  projects_complete: 0,
  projects_archive: 0,
  tasks_create: 12,
  tasks_update: 1,
  tasks_complete: 0,
  tasks_archive: 0,
};

const syncReportWire = {
  dry_run: false,
  guard_tripped: false,
  outcome: "ok",
  ...counts,
  error_kind: null,
  error_message: null,
  last_sync: statusWire.last_sync,
};

function json(body: unknown, statusCode = 200): Response {
  return new Response(JSON.stringify(body), {
    status: statusCode,
    headers: { "content-type": "application/json" },
  });
}

function serve(body: unknown) {
  const fetchMock = vi.fn((_input: RequestInfo | URL, _init?: RequestInit) =>
    Promise.resolve(json(body)));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

function lastCall(fetchMock: ReturnType<typeof serve>) {
  const [input, init] = fetchMock.mock.calls.at(-1)!;
  return {
    url: String(input),
    method: init?.method ?? "GET",
    cache: init?.cache,
    headers: new Headers(init?.headers),
    body: init?.body === undefined ? undefined : JSON.parse(String(init.body)),
  };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("Linear API decoders", () => {
  it("decodes the status response", () => {
    expect(decodeLinearStatus(statusWire)).toEqual({
      configured: true,
      connection: "connected",
      account: {
        workspaceName: "Acme",
        workspaceUrlKey: "acme",
        viewerName: "Jane Doe",
        viewerEmail: "jane@acme.test",
      },
      settings: {
        enabled: true,
        pollIntervalSecs: 300,
        teamIds: ["team-1"],
        assigneeFilter: "me",
        projectIds: ["proj-1"],
        includeBacklog: false,
        includeTriage: true,
        includeCompletedOnFirstSync: false,
        syncDescription: true,
        titleFormat: "identifier_prefix",
      },
      envOverride: null,
      schedule: { schedulerActive: true, nextRunAt: "2026-12-09T05:05:00Z" },
      firstSyncPending: false,
      lastSync: {
        runId: "run-1",
        trigger: "scheduled",
        startedAt: "2026-12-09T05:00:00Z",
        finishedAt: "2026-12-09T05:00:02Z",
        outcome: "ok",
        counts: {
          projectsCreate: 1,
          projectsUpdate: 2,
          projectsComplete: 0,
          projectsArchive: 0,
          tasksCreate: 5,
          tasksUpdate: 3,
          tasksComplete: 1,
          tasksArchive: 0,
          failed: 0,
        },
        errorKind: null,
        errorMessage: null,
      },
      links: { projects: 2, tasks: 14, error: 1 },
    });
  });

  it("decodes unconfigured status with null account and last_sync", () => {
    const decoded = decodeLinearStatus({
      ...statusWire,
      configured: false,
      connection: "disconnected",
      account: null,
      env_override: "disabled",
      last_sync: null,
    });
    expect(decoded.configured).toBe(false);
    expect(decoded.account).toBeNull();
    expect(decoded.envOverride).toBe("disabled");
    expect(decoded.lastSync).toBeNull();
  });

  it.each([
    ["unknown connection", { ...statusWire, connection: "pending" }],
    ["unknown env_override", { ...statusWire, env_override: "on" }],
    ["unknown assignee_filter", {
      ...statusWire,
      settings: { ...statusWire.settings, assignee_filter: "team" },
    }],
    ["unknown title_format", {
      ...statusWire,
      settings: { ...statusWire.settings, title_format: "custom" },
    }],
    ["negative count", {
      ...statusWire,
      last_sync: { ...statusWire.last_sync, counts: { ...counts, tasks_create: -1 } },
    }],
  ])("rejects %s", (_label, body) => {
    expect(() => decodeLinearStatus(body)).toThrow(RavenTransportError);
  });

  it("decodes workspace teams and projects", () => {
    expect(decodeLinearWorkspace(workspaceWire)).toEqual({
      teams: [{ id: "team-1", key: "SHI", name: "Engineering" }],
      projects: [{ id: "proj-1", name: "Q4 Launch", state: "started", teamIds: ["team-1"] }],
    });
  });

  it("decodes preview counts and guard flag", () => {
    expect(decodeLinearPreview(previewWire)).toEqual({
      firstSync: true,
      guardTripped: false,
      projectsCreate: 2,
      projectsUpdate: 0,
      projectsComplete: 0,
      projectsArchive: 0,
      tasksCreate: 12,
      tasksUpdate: 1,
      tasksComplete: 0,
      tasksArchive: 0,
    });
  });

  it("decodes sync report", () => {
    expect(decodeLinearSyncReport(syncReportWire)).toMatchObject({
      dryRun: false,
      guardTripped: false,
      outcome: "ok",
      projectsCreate: 1,
      tasksCreate: 5,
    });
  });

  it("rejects a non-HTTPS authorization URL", () => {
    expect(() =>
      decodeLinearConnectStart({
        authorization_url: "javascript:alert(1)",
        expires_at: "2026-12-09T05:15:00Z",
      }),
    ).toThrow(RavenTransportError);
  });

  it("recognizes loopback hostnames", () => {
    expect(isLoopbackHostname("127.0.0.1")).toBe(true);
    expect(isLoopbackHostname("localhost")).toBe(true);
    expect(isLoopbackHostname("[::1]")).toBe(true);
    expect(isLoopbackHostname("raven.example.com")).toBe(false);
  });
});

describe("Linear API calls", () => {
  const base = "/api/v1/integrations/linear";

  it("reads status, workspace, and preview with GET and cache: no-store", async () => {
    let fetchMock = serve(statusWire);
    await fetchLinearStatus();
    expect(lastCall(fetchMock)).toMatchObject({ url: base, method: "GET", cache: "no-store" });

    fetchMock = serve(workspaceWire);
    await fetchLinearWorkspace();
    expect(lastCall(fetchMock)).toMatchObject({
      url: `${base}/workspace`,
      method: "GET",
      cache: "no-store",
    });

    fetchMock = serve(previewWire);
    await fetchLinearPreview();
    expect(lastCall(fetchMock)).toMatchObject({
      url: `${base}/preview`,
      method: "GET",
      cache: "no-store",
    });
  });

  it("sends X-Raven-Integration: 1, cache: no-store, and JSON bodies on every write", async () => {
    const cases: Array<[() => Promise<unknown>, unknown, string, string, unknown]> = [
      [
        () => updateLinearSettings({
          enabled: false,
          pollIntervalSecs: 600,
          teamIds: ["team-1", "team-2"],
          assigneeFilter: "all",
          projectIds: [],
          includeBacklog: true,
          includeTriage: false,
          includeCompletedOnFirstSync: true,
          syncDescription: false,
          titleFormat: "title_only",
        }),
        statusWire,
        base,
        "PUT",
        {
          enabled: false,
          poll_interval_secs: 600,
          team_ids: ["team-1", "team-2"],
          assignee_filter: "all",
          project_ids: [],
          include_backlog: true,
          include_triage: false,
          include_completed_on_first_sync: true,
          sync_description: false,
          title_format: "title_only",
        },
      ],
      [
        () => updateLinearSettings({ enabled: true }),
        statusWire,
        base,
        "PUT",
        { enabled: true },
      ],
      [
        () => beginLinearConnect(),
        {
          authorization_url: "https://linear.app/oauth/authorize?client_id=abc",
          expires_at: "2026-12-09T05:15:00Z",
        },
        `${base}/connect`,
        "POST",
        {},
      ],
      [
        () => completeLinearConnect("http://127.0.0.1:3001/__raven/linear/callback?code=c&state=s"),
        statusWire,
        `${base}/connect/complete`,
        "POST",
        { redirect_url: "http://127.0.0.1:3001/__raven/linear/callback?code=c&state=s" },
      ],
      [
        () => runLinearSync({ dryRun: false, allowMassArchive: true }),
        syncReportWire,
        `${base}/sync`,
        "POST",
        { dry_run: false, allow_mass_archive: true },
      ],
      [
        () => disconnectLinear({ forgetLinks: true }),
        { ...statusWire, connection: "disconnected", account: null },
        `${base}/disconnect`,
        "POST",
        { forget_links: true },
      ],
    ];

    for (const [call, response, url, method, body] of cases) {
      const fetchMock = serve(response);
      await call();
      const request = lastCall(fetchMock);
      expect(request).toMatchObject({ url, method, cache: "no-store", body });
      expect(request.headers.get("X-Raven-Integration")).toBe("1");
      expect(request.headers.get("content-type")).toBe("application/json");
    }
  });
});
