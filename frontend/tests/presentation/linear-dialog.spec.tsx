import "@testing-library/jest-dom/vitest";

import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { linearBrowser } from "@/features/workbench/hooks/useLinear";
import { LinearDialog } from "@/features/workbench/ui/LinearDialog";

const base = "/api/v1/integrations/linear";
const authorizationUrl = "https://linear.app/oauth/authorize?client_id=test-client";

const zeroCounts = {
  projects_create: 0,
  projects_update: 0,
  projects_complete: 0,
  projects_archive: 0,
  tasks_create: 0,
  tasks_update: 0,
  tasks_complete: 0,
  tasks_archive: 0,
  failed: 0,
};

function lastSync(overrides: Record<string, unknown> = {}) {
  return {
    run_id: "run-1",
    trigger: "scheduled",
    started_at: "2026-12-09T05:00:00Z",
    finished_at: "2026-12-09T05:00:02Z",
    outcome: "ok",
    counts: { ...zeroCounts, projects_create: 1, tasks_create: 4, tasks_update: 2 },
    error_kind: null,
    error_message: null,
    ...overrides,
  };
}

function statusBody(overrides: Record<string, unknown> = {}) {
  return {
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
      project_ids: [],
      include_backlog: false,
      include_triage: false,
      include_completed_on_first_sync: false,
      sync_description: true,
      title_format: "identifier_prefix",
    },
    env_override: null,
    schedule: { scheduler_active: true, next_run_at: "2026-12-09T05:05:00Z" },
    first_sync_pending: false,
    last_sync: lastSync(),
    links: { projects: 2, tasks: 14, error: 0 },
    ...overrides,
  };
}

const workspaceBody = {
  teams: [
    { id: "team-1", key: "SHI", name: "Engineering" },
    { id: "team-2", key: "DES", name: "Design" },
  ],
  projects: [
    { id: "proj-1", name: "Q4 Launch", state: "started", team_ids: ["team-1"] },
    { id: "proj-2", name: "Design Refresh", state: "planned", team_ids: ["team-2"] },
  ],
};

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

type Handler = (path: string, method: string, body: unknown) => Response | undefined;

function serve(initial: unknown, handler: Handler = () => undefined) {
  const state = { status: initial };
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const path = String(input).split("?")[0]!;
    const method = init?.method ?? "GET";
    const body = init?.body === undefined ? undefined : JSON.parse(String(init.body));
    const answer = handler(path, method, body);
    if (answer) return Promise.resolve(answer);
    if (path === base && method === "GET") return Promise.resolve(json(state.status));
    if (path === `${base}/workspace`) return Promise.resolve(json(workspaceBody));
    return Promise.resolve(json(state.status));
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, state };
}

function renderDialog(props: { onClose?: () => void; onSynced?: () => void } = {}) {
  const returnFocusRef = React.createRef<HTMLButtonElement>();
  const onClose = props.onClose ?? vi.fn();
  const onSynced = props.onSynced ?? vi.fn();
  render(
    <>
      <button ref={returnFocusRef} type="button">Trigger</button>
      <LinearDialog
        returnFocusRef={returnFocusRef}
        onClose={onClose}
        onSynced={onSynced}
      />
    </>,
  );
  return { onClose, onSynced };
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("LinearDialog", () => {
  it("renders setup instructions when not configured and rechecks on demand", async () => {
    const user = userEvent.setup();
    const { state } = serve(statusBody({
      configured: false,
      connection: "disconnected",
      account: null,
      last_sync: null,
    }));

    renderDialog();

    expect(await screen.findByText(/Set up Linear access/i)).toBeInTheDocument();
    expect(screen.getByText("http://127.0.0.1:3001/__raven/linear/callback")).toBeInTheDocument();
    expect(
      screen.getByText("raven linear client set --client-id <id> [--client-secret-file <path>]"),
    ).toBeInTheDocument();

    state.status = statusBody({
      configured: true,
      connection: "disconnected",
      account: null,
      last_sync: null,
    });
    await user.click(screen.getByRole("button", { name: "Check again" }));

    expect(await screen.findByRole("button", { name: "Connect Linear" })).toBeInTheDocument();
  });

  it("supports OAuth connect and collapsible paste redirect URL fallback when disconnected", async () => {
    const user = userEvent.setup();
    vi.spyOn(linearBrowser, "hostname").mockReturnValue("raven.example.test");
    const connectedPending = statusBody({
      first_sync_pending: true,
      last_sync: null,
      settings: { ...statusBody().settings, enabled: false, team_ids: [] },
    });

    const { fetchMock, state } = serve(
      statusBody({ connection: "disconnected", account: null, last_sync: null }),
      (path, method) => {
        if (path === `${base}/connect` && method === "POST") {
          return json({
            authorization_url: authorizationUrl,
            expires_at: "2026-12-09T05:15:00Z",
          });
        }
        if (path === `${base}/connect/complete` && method === "POST") {
          state.status = connectedPending;
          return json(connectedPending);
        }
        return undefined;
      },
    );

    renderDialog();

    await user.click(await screen.findByRole("button", { name: "Connect Linear" }));

    const signInLink = await screen.findByRole("link", { name: "Open Linear sign-in" });
    expect(signInLink).toHaveAttribute("href", authorizationUrl);

    const urlInput = screen.getByLabelText("Redirect URL");
    expect(urlInput).toHaveAttribute(
      "placeholder",
      "http://127.0.0.1:3001/__raven/linear/callback?code=...",
    );
    await user.type(urlInput, "http://127.0.0.1:3001/__raven/linear/callback?code=abc&state=xyz");
    await user.click(screen.getByRole("button", { name: "Finish connecting" }));

    expect(await screen.findByText(/Scope & first sync/i)).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledWith(
      `${base}/connect/complete`,
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("handles scope selection, preview counts, and Start syncing with workbench refresh", async () => {
    const user = userEvent.setup();
    const initial = statusBody({
      first_sync_pending: true,
      last_sync: null,
      settings: { ...statusBody().settings, enabled: false, team_ids: [] },
    });
    const active = statusBody({ first_sync_pending: false });
    const putPayloads: unknown[] = [];

    const { state } = serve(initial, (path, method, body) => {
      if (path === base && method === "PUT") {
        putPayloads.push(body);
        const current = state.status as ReturnType<typeof statusBody>;
        state.status = {
          ...current,
          settings: { ...current.settings, ...(body as Record<string, unknown>) },
        };
        return json(state.status);
      }
      if (path === `${base}/preview` && method === "GET") {
        return json({
          first_sync: true,
          guard_tripped: false,
          projects_create: 1,
          projects_update: 0,
          projects_complete: 0,
          projects_archive: 0,
          tasks_create: 8,
          tasks_update: 0,
          tasks_complete: 0,
          tasks_archive: 0,
        });
      }
      if (path === `${base}/sync` && method === "POST") {
        state.status = active;
        return json({
          dry_run: false,
          guard_tripped: false,
          outcome: "ok",
          ...zeroCounts,
          projects_create: 1,
          tasks_create: 8,
          error_kind: null,
          error_message: null,
          last_sync: lastSync(),
        });
      }
      return undefined;
    });

    const { onSynced } = renderDialog();

    const engTeam = await screen.findByLabelText("Engineering (SHI)");
    expect(screen.getByRole("button", { name: "Start syncing" })).toBeDisabled();

    await user.click(engTeam);
    await user.click(screen.getByLabelText("Q4 Launch (Started)"));
    await user.click(screen.getByLabelText("Include backlog"));
    await user.click(screen.getByLabelText("All assignees"));

    await user.click(screen.getByRole("button", { name: "Preview sync" }));

    expect(await screen.findByText("1 create, 0 update, 0 complete, 0 archive")).toBeInTheDocument();
    expect(screen.getByText("8 create, 0 update, 0 complete, 0 archive")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Start syncing" }));

    await waitFor(() => expect(onSynced).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("button", { name: "Sync now" })).toBeInTheDocument();
    expect(putPayloads.some((payload) => (payload as Record<string, unknown>).enabled === true))
      .toBe(true);
  });

  it("renders active dashboard, runs Sync now, handles mass-archive guard, and confirms disconnect", async () => {
    const user = userEvent.setup();
    const guardStatus = statusBody({
      last_sync: lastSync({
        outcome: "guard_tripped",
        error_kind: "mass_archive_guard",
        error_message: "Stopped before archiving 12 tasks.",
      }),
    });
    const syncBodies: unknown[] = [];
    const disconnectBodies: unknown[] = [];

    const { state } = serve(guardStatus, (path, method, body) => {
      if (path === `${base}/sync` && method === "POST") {
        syncBodies.push(body);
        state.status = statusBody();
        return json({
          dry_run: false,
          guard_tripped: false,
          outcome: "ok",
          ...zeroCounts,
          tasks_archive: 12,
          error_kind: null,
          error_message: null,
          last_sync: lastSync({ outcome: "ok" }),
        });
      }
      if (path === `${base}/disconnect` && method === "POST") {
        disconnectBodies.push(body);
        const disconnected = statusBody({
          connection: "disconnected",
          account: null,
          last_sync: null,
        });
        state.status = disconnected;
        return json(disconnected);
      }
      return undefined;
    });

    const { onSynced } = renderDialog();

    expect(await screen.findByText("Acme")).toBeInTheDocument();
    expect(screen.getByText("2 projects, 14 tasks")).toBeInTheDocument();
    expect(screen.getByText("Stopped before archiving 12 tasks.")).toBeInTheDocument();

    // Trigger mass-archive guard confirmation
    await user.click(screen.getByRole("button", { name: "Confirm mass archive & sync" }));
    const guardConfirmDialog = await screen.findByRole("dialog", { name: "Confirm mass archive & sync?" });
    await user.click(within(guardConfirmDialog).getByRole("button", { name: "Confirm mass archive & sync" }));

    await waitFor(() => expect(onSynced).toHaveBeenCalledTimes(1));
    expect(syncBodies).toEqual([{ dry_run: false, allow_mass_archive: true }]);

    // Trigger normal Sync now
    await user.click(screen.getByRole("button", { name: "Sync now" }));
    await waitFor(() => expect(onSynced).toHaveBeenCalledTimes(2));
    expect(syncBodies.at(-1)).toEqual({ dry_run: false, allow_mass_archive: false });

    // Disconnect with forget_links checked
    await user.click(screen.getByLabelText("Also forget sync links"));
    await user.click(screen.getByRole("button", { name: "Disconnect" }));
    const disconnectDialog = await screen.findByRole("dialog", { name: "Disconnect Linear?" });
    await user.click(within(disconnectDialog).getByRole("button", { name: "Disconnect" }));

    expect(await screen.findByRole("button", { name: "Connect Linear" })).toBeInTheDocument();
    expect(disconnectBodies).toEqual([{ forget_links: true }]);
  });
});
