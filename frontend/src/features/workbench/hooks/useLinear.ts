"use client";

import React from "react";

import {
  beginLinearConnect,
  completeLinearConnect,
  disconnectLinear,
  fetchLinearPreview,
  fetchLinearStatus,
  fetchLinearWorkspace,
  isLoopbackHostname,
  runLinearSync,
  updateLinearSettings,
  type LinearAssigneeFilter,
  type LinearPreview,
  type LinearSettingsPatch,
  type LinearStatus,
  type LinearSyncReport,
  type LinearTitleFormat,
  type LinearWorkspace,
} from "@/features/workbench/api/linear";
import { RavenApiError, RavenTransportError } from "@/lib/raven-api";

/** Browser seams for navigation and origin checks; tests replace them. */
export const linearBrowser = {
  hostname: (): string => window.location.hostname,
  assign: (url: string): void => window.location.assign(url),
};

export type LinearRedirectResult = "connected" | "error";

export const linearRedirectParam = "linear";

export type LinearLoad =
  | { kind: "loading" }
  | { kind: "error" }
  | { kind: "ready"; status: LinearStatus };

export type LinearWorkspaceState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "error" }
  | { kind: "ready"; workspace: LinearWorkspace };

export type LinearPreviewState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "error" }
  | { kind: "ready"; preview: LinearPreview };

export type LinearConnectFlow =
  | { kind: "idle" }
  | { kind: "awaiting_redirect"; authorizationUrl: string };

export type LinearConfirm =
  | { kind: "disconnect"; error: string | null }
  | { kind: "guard"; error: string | null };

export type LinearAction =
  | "save"
  | "save_scope"
  | "connect"
  | "complete"
  | "preview"
  | "sync";

export type LinearNotice = { ok: boolean; message: string };

export type LinearController = {
  load: LinearLoad;
  notice: LinearNotice | null;
  pending: LinearAction | null;
  loopback: boolean;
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
  scopeDirty: boolean;
  workspace: LinearWorkspaceState;
  preview: LinearPreviewState;
  connectFlow: LinearConnectFlow;
  pasteFallbackOpen: boolean;
  redirectText: string;
  forgetLinks: boolean;
  guardTripped: boolean;
  confirm: LinearConfirm | null;
  reload: () => void;
  setEnabled: (value: boolean) => void;
  setPollIntervalSecs: (value: number) => void;
  toggleTeamId: (teamId: string) => void;
  setAssigneeFilter: (value: LinearAssigneeFilter) => void;
  toggleProjectId: (projectId: string) => void;
  setIncludeBacklog: (value: boolean) => void;
  setIncludeTriage: (value: boolean) => void;
  setIncludeCompletedOnFirstSync: (value: boolean) => void;
  setSyncDescription: (value: boolean) => void;
  setTitleFormat: (value: LinearTitleFormat) => void;
  saveSettings: () => Promise<void>;
  saveScope: () => Promise<void>;
  connect: () => Promise<void>;
  setPasteFallbackOpen: (open: boolean) => void;
  setRedirectText: (value: string) => void;
  completeConnect: () => Promise<void>;
  loadWorkspace: () => Promise<void>;
  loadPreview: () => Promise<void>;
  startSyncing: () => Promise<void>;
  syncNow: () => Promise<void>;
  setForgetLinks: (value: boolean) => void;
  openDisconnect: () => void;
  openGuard: () => void;
  cancelConfirm: () => void;
  confirmDisconnect: () => Promise<void>;
  confirmGuard: () => Promise<void>;
};

const redirectNotices: Record<LinearRedirectResult, LinearNotice> = {
  connected: { ok: true, message: "Linear connected." },
  error: {
    ok: false,
    message: "Linear connection didn't complete. Try connecting again.",
  },
};

export type UseLinearOptions = {
  redirectResult?: LinearRedirectResult | null;
  onSynced?: () => void;
};

export function useLinear(options: UseLinearOptions = {}): LinearController {
  const { redirectResult = null, onSynced } = options;
  const onSyncedRef = React.useRef(onSynced);
  onSyncedRef.current = onSynced;

  const [load, setLoad] = React.useState<LinearLoad>({ kind: "loading" });
  const [notice, setNotice] = React.useState<LinearNotice | null>(
    redirectResult ? redirectNotices[redirectResult] : null,
  );
  const [pending, setPending] = React.useState<LinearAction | null>(null);
  const [loopback] = React.useState(() => isLoopbackHostname(linearBrowser.hostname()));

  const [enabled, setEnabled] = React.useState(false);
  const [pollIntervalSecs, setPollIntervalSecs] = React.useState(300);
  const [teamIds, setTeamIds] = React.useState<string[]>([]);
  const [assigneeFilter, setAssigneeFilter] = React.useState<LinearAssigneeFilter>("me");
  const [projectIds, setProjectIds] = React.useState<string[]>([]);
  const [includeBacklog, setIncludeBacklog] = React.useState(false);
  const [includeTriage, setIncludeTriage] = React.useState(false);
  const [includeCompletedOnFirstSync, setIncludeCompletedOnFirstSync] = React.useState(false);
  const [syncDescription, setSyncDescription] = React.useState(true);
  const [titleFormat, setTitleFormat] = React.useState<LinearTitleFormat>("identifier_prefix");

  const [workspace, setWorkspace] = React.useState<LinearWorkspaceState>({ kind: "idle" });
  const [preview, setPreview] = React.useState<LinearPreviewState>({ kind: "idle" });
  const [connectFlow, setConnectFlow] = React.useState<LinearConnectFlow>({ kind: "idle" });
  const [pasteFallbackOpen, setPasteFallbackOpen] = React.useState(false);
  const [redirectText, setRedirectText] = React.useState("");
  const [forgetLinks, setForgetLinks] = React.useState(false);
  const [lastSyncGuardTripped, setLastSyncGuardTripped] = React.useState(false);
  const [confirm, setConfirm] = React.useState<LinearConfirm | null>(null);

  const mounted = React.useRef(true);
  const loadSequence = React.useRef(0);

  const applyStatus = React.useCallback((status: LinearStatus) => {
    setLoad({ kind: "ready", status });
    setEnabled(status.settings.enabled);
    setPollIntervalSecs(status.settings.pollIntervalSecs);
    setTeamIds(status.settings.teamIds);
    setAssigneeFilter(status.settings.assigneeFilter);
    setProjectIds(status.settings.projectIds);
    setIncludeBacklog(status.settings.includeBacklog);
    setIncludeTriage(status.settings.includeTriage);
    setIncludeCompletedOnFirstSync(status.settings.includeCompletedOnFirstSync);
    setSyncDescription(status.settings.syncDescription);
    setTitleFormat(status.settings.titleFormat);
    setLastSyncGuardTripped(status.lastSync?.outcome === "guard_tripped");
  }, []);

  const refresh = React.useCallback(async (showLoading: boolean): Promise<LinearStatus | null> => {
    const sequence = ++loadSequence.current;
    if (showLoading) setLoad({ kind: "loading" });
    try {
      const status = await fetchLinearStatus();
      if (mounted.current && sequence === loadSequence.current) {
        applyStatus(status);
        return status;
      }
    } catch {
      if (mounted.current && sequence === loadSequence.current && showLoading) {
        setLoad({ kind: "error" });
      }
    }
    return null;
  }, [applyStatus]);

  React.useEffect(() => {
    mounted.current = true;
    void refresh(true);
    return () => {
      mounted.current = false;
    };
  }, [refresh]);

  const status = load.kind === "ready" ? load.status : null;
  const connected = status !== null && status.configured && status.connection !== "disconnected";

  const loadWorkspace = React.useCallback(async () => {
    setWorkspace({ kind: "loading" });
    try {
      const data = await fetchLinearWorkspace();
      if (mounted.current) setWorkspace({ kind: "ready", workspace: data });
    } catch {
      if (mounted.current) setWorkspace({ kind: "error" });
    }
  }, []);

  React.useEffect(() => {
    if (connected && status.connection === "connected" && workspace.kind === "idle") {
      void loadWorkspace();
    }
  }, [connected, loadWorkspace, status?.connection, workspace.kind]);

  const scopeDirty = status !== null && (
    !sameStringSet(teamIds, status.settings.teamIds)
    || assigneeFilter !== status.settings.assigneeFilter
    || !sameStringSet(projectIds, status.settings.projectIds)
    || includeBacklog !== status.settings.includeBacklog
    || includeTriage !== status.settings.includeTriage
    || includeCompletedOnFirstSync !== status.settings.includeCompletedOnFirstSync
    || syncDescription !== status.settings.syncDescription
    || titleFormat !== status.settings.titleFormat
  );

  const buildScopePatch = React.useCallback((): LinearSettingsPatch => ({
    teamIds,
    assigneeFilter,
    projectIds,
    includeBacklog,
    includeTriage,
    includeCompletedOnFirstSync,
    syncDescription,
    titleFormat,
  }), [
    assigneeFilter,
    includeBacklog,
    includeCompletedOnFirstSync,
    includeTriage,
    projectIds,
    syncDescription,
    teamIds,
    titleFormat,
  ]);

  const failAction = React.useCallback((cause: unknown, fallback: string) => {
    setNotice({ ok: false, message: errorMessage(cause, fallback) });
    if (isStateConflict(cause)) void refresh(false);
  }, [refresh]);

  const toggleTeamId = React.useCallback((teamId: string) => {
    setTeamIds((current) => {
      const nextTeams = current.includes(teamId)
        ? current.filter((item) => item !== teamId)
        : [...current, teamId];
      if (workspace.kind === "ready") {
        const validProjectIds = new Set(
          workspace.workspace.projects
            .filter((project) =>
              project.teamIds.length === 0
              || project.teamIds.some((id) => nextTeams.includes(id)))
            .map((project) => project.id),
        );
        setProjectIds((prevProjects) => prevProjects.filter((id) => validProjectIds.has(id)));
      }
      return nextTeams;
    });
    setPreview({ kind: "idle" });
  }, [workspace]);

  const toggleProjectId = React.useCallback((projectId: string) => {
    setProjectIds((current) =>
      current.includes(projectId)
        ? current.filter((item) => item !== projectId)
        : [...current, projectId],
    );
    setPreview({ kind: "idle" });
  }, []);

  const saveSettings = React.useCallback(async () => {
    if (!status || pending) return;
    setNotice(null);
    setPending("save");
    loadSequence.current += 1;
    try {
      const next = await updateLinearSettings({
        enabled,
        pollIntervalSecs,
      });
      if (!mounted.current) return;
      applyStatus(next);
      setNotice({ ok: true, message: "Linear settings saved." });
    } catch (cause) {
      if (mounted.current) failAction(cause, "Couldn't save Linear settings. Try again.");
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [applyStatus, enabled, failAction, pending, pollIntervalSecs, status]);

  const saveScope = React.useCallback(async () => {
    if (!status || pending) return;
    setNotice(null);
    setPending("save_scope");
    loadSequence.current += 1;
    try {
      const next = await updateLinearSettings(buildScopePatch());
      if (!mounted.current) return;
      applyStatus(next);
      setPreview({ kind: "idle" });
      setNotice({ ok: true, message: "Sync scope saved." });
    } catch (cause) {
      if (mounted.current) failAction(cause, "Couldn't save sync scope. Try again.");
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [applyStatus, buildScopePatch, failAction, pending, status]);

  const connect = React.useCallback(async () => {
    if (pending) return;
    setNotice(null);
    setPending("connect");
    let navigating = false;
    try {
      const start = await beginLinearConnect();
      if (!mounted.current) return;
      if (loopback) {
        navigating = true;
        linearBrowser.assign(start.authorizationUrl);
      } else {
        setRedirectText("");
        setPasteFallbackOpen(true);
        setConnectFlow({ kind: "awaiting_redirect", authorizationUrl: start.authorizationUrl });
      }
    } catch (cause) {
      if (mounted.current) failAction(cause, "Couldn't start connecting to Linear. Try again.");
    } finally {
      if (mounted.current && !navigating) setPending(null);
    }
  }, [failAction, loopback, pending]);

  const completeConnect = React.useCallback(async () => {
    const redirectUrl = redirectText.trim();
    if (pending || !redirectUrl) return;
    setNotice(null);
    setPending("complete");
    loadSequence.current += 1;
    try {
      const next = await completeLinearConnect(redirectUrl);
      if (!mounted.current) return;
      setConnectFlow({ kind: "idle" });
      setPasteFallbackOpen(false);
      setRedirectText("");
      setWorkspace({ kind: "idle" });
      setPreview({ kind: "idle" });
      applyStatus(next);
      setNotice(redirectNotices.connected);
    } catch (cause) {
      if (mounted.current) {
        failAction(
          cause,
          "Couldn't finish connecting. Paste the full address from the address bar, or connect again.",
        );
      }
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [applyStatus, failAction, pending, redirectText]);

  const loadPreview = React.useCallback(async () => {
    if (pending) return;
    setNotice(null);
    setPending("preview");
    setPreview({ kind: "loading" });
    try {
      if (scopeDirty) {
        loadSequence.current += 1;
        const updated = await updateLinearSettings(buildScopePatch());
        if (!mounted.current) return;
        applyStatus(updated);
      }
      const next = await fetchLinearPreview();
      if (mounted.current) setPreview({ kind: "ready", preview: next });
    } catch (cause) {
      if (mounted.current) {
        setPreview({ kind: "error" });
        failAction(cause, "Couldn't load the sync preview. Try again.");
      }
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [applyStatus, buildScopePatch, failAction, pending, scopeDirty]);

  const syncNow = React.useCallback(async () => {
    if (pending) return;
    setNotice(null);
    setPending("sync");
    try {
      const report = await runLinearSync({ dryRun: false, allowMassArchive: false });
      if (!mounted.current) return;
      setLastSyncGuardTripped(report.guardTripped || report.outcome === "guard_tripped");
      setNotice(syncNotice(report));
      await refresh(false);
      if (mounted.current && report.outcome !== "failed" && report.outcome !== "guard_tripped") {
        onSyncedRef.current?.();
      }
    } catch (cause) {
      if (mounted.current) failAction(cause, "Couldn't sync with Linear. Try again.");
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [failAction, pending, refresh]);

  const startSyncing = React.useCallback(async () => {
    if (pending || !status) return;
    setNotice(null);
    setPending("sync");
    try {
      if (scopeDirty) {
        loadSequence.current += 1;
        const updated = await updateLinearSettings(buildScopePatch());
        if (!mounted.current) return;
        applyStatus(updated);
      }
      const report = await runLinearSync({ dryRun: false, allowMassArchive: false });
      if (!mounted.current) return;
      const tripped = report.guardTripped || report.outcome === "guard_tripped";
      setLastSyncGuardTripped(tripped);
      setNotice(syncNotice(report));
      if (!tripped && report.outcome !== "failed" && !status.settings.enabled) {
        try {
          await updateLinearSettings({ enabled: true });
        } catch {
          if (mounted.current) {
            setNotice({
              ok: false,
              message: "The first sync finished, but automatic sync couldn't be turned on. Turn it on below.",
            });
          }
        }
      }
      if (mounted.current) {
        await refresh(false);
        if (!tripped && report.outcome !== "failed") {
          onSyncedRef.current?.();
        }
      }
    } catch (cause) {
      if (mounted.current) failAction(cause, "Couldn't start syncing. Try again.");
    } finally {
      if (mounted.current) setPending(null);
    }
  }, [applyStatus, buildScopePatch, failAction, pending, refresh, scopeDirty, status]);

  const confirmDisconnect = React.useCallback(async () => {
    try {
      loadSequence.current += 1;
      const next = await disconnectLinear({ forgetLinks });
      if (!mounted.current) return;
      setConfirm(null);
      setForgetLinks(false);
      setConnectFlow({ kind: "idle" });
      setPasteFallbackOpen(false);
      setWorkspace({ kind: "idle" });
      setPreview({ kind: "idle" });
      applyStatus(next);
      setNotice({ ok: true, message: "Linear disconnected." });
    } catch (cause) {
      if (!mounted.current) return;
      setConfirm({ kind: "disconnect", error: errorMessage(cause, "Couldn't disconnect. Try again.") });
      if (isStateConflict(cause)) void refresh(false);
    }
  }, [applyStatus, forgetLinks, refresh]);

  const confirmGuard = React.useCallback(async () => {
    try {
      const report = await runLinearSync({ dryRun: false, allowMassArchive: true });
      if (!mounted.current) return;
      setConfirm(null);
      setLastSyncGuardTripped(report.guardTripped || report.outcome === "guard_tripped");
      setNotice(syncNotice(report));
      await refresh(false);
      if (mounted.current && report.outcome !== "failed" && report.outcome !== "guard_tripped") {
        onSyncedRef.current?.();
      }
    } catch (cause) {
      if (!mounted.current) return;
      setConfirm({ kind: "guard", error: errorMessage(cause, "Couldn't sync with Linear. Try again.") });
      if (isStateConflict(cause)) void refresh(false);
    }
  }, [refresh]);

  const guardTripped = lastSyncGuardTripped
    || status?.lastSync?.outcome === "guard_tripped"
    || (preview.kind === "ready" && preview.preview.guardTripped);

  return {
    load,
    notice,
    pending,
    loopback,
    enabled,
    pollIntervalSecs,
    teamIds,
    assigneeFilter,
    projectIds,
    includeBacklog,
    includeTriage,
    includeCompletedOnFirstSync,
    syncDescription,
    titleFormat,
    scopeDirty,
    workspace,
    preview,
    connectFlow,
    pasteFallbackOpen,
    redirectText,
    forgetLinks,
    guardTripped,
    confirm,
    reload: () => void refresh(true),
    setEnabled,
    setPollIntervalSecs,
    toggleTeamId,
    setAssigneeFilter: (value) => {
      setAssigneeFilter(value);
      setPreview({ kind: "idle" });
    },
    toggleProjectId,
    setIncludeBacklog: (value) => {
      setIncludeBacklog(value);
      setPreview({ kind: "idle" });
    },
    setIncludeTriage: (value) => {
      setIncludeTriage(value);
      setPreview({ kind: "idle" });
    },
    setIncludeCompletedOnFirstSync: (value) => {
      setIncludeCompletedOnFirstSync(value);
      setPreview({ kind: "idle" });
    },
    setSyncDescription: (value) => {
      setSyncDescription(value);
      setPreview({ kind: "idle" });
    },
    setTitleFormat: (value) => {
      setTitleFormat(value);
      setPreview({ kind: "idle" });
    },
    saveSettings,
    saveScope,
    connect,
    setPasteFallbackOpen,
    setRedirectText,
    completeConnect,
    loadWorkspace,
    loadPreview,
    startSyncing,
    syncNow,
    setForgetLinks,
    openDisconnect: () => {
      setNotice(null);
      setConfirm({ kind: "disconnect", error: null });
    },
    openGuard: () => {
      setNotice(null);
      setConfirm({ kind: "guard", error: null });
    },
    cancelConfirm: () => setConfirm(null),
    confirmDisconnect,
    confirmGuard,
  };
}

/**
 * Reads the OAuth callback result once on page load and removes it from the address bar so
 * a reload does not repeat it.
 */
export function useLinearRedirect(
  onResult: (result: LinearRedirectResult) => void,
): void {
  const callback = React.useRef(onResult);
  callback.current = onResult;

  React.useEffect(() => {
    const result = consumeLinearRedirect();
    if (result) callback.current(result);
  }, []);
}

export function consumeLinearRedirect(): LinearRedirectResult | null {
  const url = new URL(window.location.href);
  if (!url.searchParams.has(linearRedirectParam)) return null;
  const value = url.searchParams.get(linearRedirectParam);
  url.searchParams.delete(linearRedirectParam);
  window.history.replaceState(window.history.state, "", `${url.pathname}${url.search}${url.hash}`);
  return value === "connected" || value === "error" ? value : null;
}

export function linearOutcomeLabel(outcome: string): string {
  switch (outcome) {
    case "ok":
      return "Completed";
    case "partial":
      return "Partially completed";
    case "failed":
      return "Failed";
    case "guard_tripped":
      return "Stopped before mass archive";
    case "reauth_required":
      return "Reconnect required";
    case "nothing_to_do":
      return "Nothing to sync";
    default:
      return humanize(outcome);
  }
}

export function humanize(value: string): string {
  const text = value.replace(/_/g, " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function syncNotice(report: LinearSyncReport): LinearNotice {
  const outcome = report.guardTripped ? "guard_tripped" : report.outcome;
  return {
    ok: outcome !== "failed" && outcome !== "guard_tripped" && outcome !== "reauth_required",
    message: `Sync finished: ${linearOutcomeLabel(outcome)}.`,
  };
}

function sameStringSet(a: string[], b: string[]): boolean {
  if (a.length !== b.length) return false;
  const set = new Set(a);
  return b.every((item) => set.has(item));
}

function errorStatus(cause: unknown): number | undefined {
  return cause instanceof RavenApiError || cause instanceof RavenTransportError
    ? cause.status
    : undefined;
}

function errorCode(cause: unknown): string | null {
  return cause instanceof RavenApiError ? cause.code.replace(/^linear_/, "") : null;
}

function isStateConflict(cause: unknown): boolean {
  return errorStatus(cause) === 409;
}

function errorMessage(cause: unknown, fallback: string): string {
  const status = errorStatus(cause);
  switch (errorCode(cause)) {
    case "sync_in_progress":
      return "A sync is already in progress. Try again after it finishes.";
    case "reauth_required":
      return "Linear access expired. Reconnect to continue syncing.";
    case "not_connected":
      return "Linear isn't connected. Connect it and try again.";
    case "no_teams_selected":
      return "Choose at least one team first.";
    case "not_configured":
      return "Linear access isn't set up yet. Follow the setup steps first.";
    case "upstream_unavailable":
      return "Linear didn't respond. Try again in a moment.";
    default:
      break;
  }
  if (status === 502) return "Linear didn't respond. Try again in a moment.";
  if (status === 401 || status === 403 || status === 421) {
    return "Raven refused the request from this page. Reload the page and try again.";
  }
  return fallback;
}
