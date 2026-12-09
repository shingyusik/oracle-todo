"use client";

import React from "react";
import { createPortal } from "react-dom";

import {
  linearPollIntervalOptions,
  type LinearCounts,
  type LinearPreview,
  type LinearStatus,
} from "@/features/workbench/api/linear";
import {
  humanize,
  linearOutcomeLabel,
  useLinear,
  type LinearController,
  type LinearRedirectResult,
} from "@/features/workbench/hooks/useLinear";
import { DestructiveConfirmationDialog } from "@/features/workbench/ui/DestructiveConfirmationDialog";
import { useModalIsolation } from "@/features/workbench/ui/modal-lifecycle";

type LinearDialogProps = {
  onClose: () => void;
  /** Receives focus when the dialog closes. */
  returnFocusRef: React.RefObject<HTMLElement | null>;
  /** Result of the OAuth callback redirect that opened the dialog, if any. */
  redirectResult?: LinearRedirectResult | null;
  /** Invoked after a sync completes so workbench Projects and Tasks refresh immediately. */
  onSynced?: () => void;
};

export function LinearDialog(props: LinearDialogProps) {
  const [host, setHost] = React.useState<HTMLElement | null>(null);

  React.useLayoutEffect(() => {
    const element = document.createElement("div");
    element.dataset.ravenModalHost = "";
    document.body.append(element);
    setHost(element);
    return () => element.remove();
  }, []);

  return host ? createPortal(<LinearDialogContent {...props} />, host) : null;
}

function LinearDialogContent({
  onClose,
  returnFocusRef,
  redirectResult = null,
  onSynced,
}: LinearDialogProps) {
  const controller = useLinear({ redirectResult, onSynced });
  const dialogRef = React.useRef<HTMLElement>(null);
  const disconnectButtonRef = React.useRef<HTMLButtonElement>(null);
  const guardButtonRef = React.useRef<HTMLButtonElement>(null);
  const busy = controller.pending !== null;
  useModalIsolation(dialogRef, controller.confirm === null, "body");

  React.useEffect(() => {
    dialogRef.current?.focus();
    return () => {
      if (returnFocusRef.current?.isConnected) returnFocusRef.current.focus();
    };
  }, [returnFocusRef]);

  function handleKeyDown(event: React.KeyboardEvent<HTMLElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (!busy) onClose();
      return;
    }
    if (event.key !== "Tab" || !dialogRef.current) return;
    event.stopPropagation();
    const focusables = Array.from(dialogRef.current.querySelectorAll<HTMLElement>(
      "input:not([disabled]), select:not([disabled]), button:not([disabled]), a[href]",
    ));
    const index = focusables.indexOf(document.activeElement as HTMLElement);
    if (!event.shiftKey && index === focusables.length - 1) {
      event.preventDefault();
      focusables[0]?.focus();
    } else if (event.shiftKey && index <= 0) {
      event.preventDefault();
      focusables.at(-1)?.focus();
    }
  }

  const { load, notice, confirm } = controller;
  const status = load.kind === "ready" ? load.status : null;

  return (
    <div className="confirmation-backdrop">
      <section
        ref={dialogRef}
        className="confirmation-dialog retention-dialog linear-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Linear"
        aria-busy={busy || load.kind === "loading"}
        tabIndex={-1}
        onKeyDown={handleKeyDown}
      >
        <h2>Linear</h2>
        <p className="retention-intro">
          One-way sync from Linear projects and issues into Raven Projects and Tasks.
          Changes in Raven are never written back to Linear.
        </p>
        {notice ? (
          <p
            className="retention-result"
            data-ok={notice.ok}
            role={notice.ok ? "status" : "alert"}
          >
            {notice.message}
          </p>
        ) : null}
        {load.kind === "loading" ? (
          <p className="items-message">Loading Linear settings…</p>
        ) : null}
        {load.kind === "error" ? (
          <div className="items-message ledger-load-error">
            <p>Couldn&apos;t load Linear settings.</p>
            <button type="button" className="items-toolbar-button" onClick={controller.reload}>
              Retry
            </button>
          </div>
        ) : null}
        {status ? (
          <LinearBody
            controller={controller}
            status={status}
            disconnectButtonRef={disconnectButtonRef}
            guardButtonRef={guardButtonRef}
          />
        ) : null}
        <div className="dialog-actions retention-dialog-footer">
          <button
            type="button"
            className="items-toolbar-button"
            disabled={busy}
            onClick={onClose}
          >
            Close
          </button>
        </div>
      </section>
      {status && confirm?.kind === "disconnect" ? (
        <DestructiveConfirmationDialog
          title="Disconnect Linear?"
          description={controller.forgetLinks
            ? "Raven revokes its Linear access and forgets all sync links. Synced Projects and Tasks stay in Raven, but reconnecting later starts over and may create duplicates."
            : "Raven revokes its Linear access. Synced Projects and Tasks stay in Raven, and sync links are kept so reconnecting resumes where syncing left off."}
          confirmLabel="Disconnect"
          error={confirm.error}
          fallbackFocusRef={disconnectButtonRef}
          onCancel={controller.cancelConfirm}
          onConfirm={controller.confirmDisconnect}
        />
      ) : null}
      {status && confirm?.kind === "guard" ? (
        <DestructiveConfirmationDialog
          title="Confirm mass archive & sync?"
          description="Raven will sync again without the mass-archive safety limit and archive linked Raven Projects and Tasks that are no longer in your Linear scope."
          confirmLabel="Confirm mass archive & sync"
          error={confirm.error}
          fallbackFocusRef={guardButtonRef}
          onCancel={controller.cancelConfirm}
          onConfirm={controller.confirmGuard}
        />
      ) : null}
    </div>
  );
}

function LinearBody({
  controller,
  status,
  disconnectButtonRef,
  guardButtonRef,
}: {
  controller: LinearController;
  status: LinearStatus;
  disconnectButtonRef: React.RefObject<HTMLButtonElement>;
  guardButtonRef: React.RefObject<HTMLButtonElement>;
}) {
  const busy = controller.pending !== null;
  const envNotice = status.envOverride !== null ? (
    <p className="items-message retention-notice">
      Automatic sync is turned off by the RAVEN_LINEAR environment setting. Remove it and
      restart Raven to sync on a schedule.
    </p>
  ) : null;

  if (!status.configured) {
    return (
      <>
        {envNotice}
        <SetupSteps onRecheck={controller.reload} />
      </>
    );
  }

  if (status.connection === "disconnected") {
    return (
      <>
        {envNotice}
        <section className="retention-section" aria-label="Connect">
          <p>Connect your Linear account, then choose which teams and issues to sync into Raven.</p>
          <ConnectControls controller={controller} label="Connect Linear" />
        </section>
      </>
    );
  }

  return (
    <>
      {envNotice}
      {status.connection === "reauth_required" ? (
        <section className="retention-section" aria-label="Reconnect">
          <p className="retention-warning">
            Linear access expired or was revoked. Reconnect to resume syncing.
          </p>
          <ConnectControls controller={controller} label="Reconnect Linear" />
        </section>
      ) : null}
      {controller.guardTripped ? (
        <section className="retention-section" aria-label="Mass archive guard">
          <p className="retention-warning" role="alert">
            The sync stopped before archiving many Projects or Tasks at once. If these
            archives are expected (for example after narrowing your scope), confirm below.
          </p>
          <div className="dialog-actions">
            <button
              ref={guardButtonRef}
              type="button"
              className="items-toolbar-button retention-button retention-danger"
              disabled={busy || controller.confirm !== null}
              onClick={controller.openGuard}
            >
              Confirm mass archive &amp; sync
            </button>
          </div>
        </section>
      ) : null}
      {status.firstSyncPending ? (
        <FirstSyncSection controller={controller} status={status} />
      ) : (
        <ActiveSyncSection controller={controller} status={status} />
      )}
      <section className="retention-section" aria-label="Disconnect">
        <h3>Disconnect</h3>
        <div className="linear-checkbox-stack">
          <label className="field-checkbox">
            <input
              type="checkbox"
              checked={controller.forgetLinks}
              disabled={busy}
              onChange={(event) => controller.setForgetLinks(event.target.checked)}
            />
            Also forget sync links
          </label>
        </div>
        <p className="retention-hint">
          Synced Projects and Tasks are never deleted when you disconnect. Forgetting links
          means a later reconnect starts over with a first sync.
        </p>
        <div className="dialog-actions">
          <button
            ref={disconnectButtonRef}
            type="button"
            className="items-toolbar-button retention-button retention-danger"
            disabled={busy || controller.confirm !== null}
            onClick={controller.openDisconnect}
          >
            Disconnect
          </button>
        </div>
      </section>
    </>
  );
}

function SetupSteps({ onRecheck }: { onRecheck: () => void }) {
  return (
    <section className="retention-section" aria-label="Set up Linear access">
      <h3>Set up Linear access</h3>
      <p>Raven needs your own Linear OAuth application before it can connect:</p>
      <ol className="linear-steps">
        <li>In Linear Settings &gt; API &gt; OAuth Applications, create a new application.</li>
        <li>
          Add <code>http://127.0.0.1:3001/__raven/linear/callback</code> as a
          redirect callback URL.
        </li>
        <li>
          On the machine running Raven, run{" "}
          <code>raven linear client set --client-id &lt;id&gt; [--client-secret-file &lt;path&gt;]</code>.
        </li>
      </ol>
      <div className="dialog-actions">
        <button type="button" className="items-toolbar-button retention-button" onClick={onRecheck}>
          Check again
        </button>
      </div>
    </section>
  );
}

function ConnectControls({
  controller,
  label,
}: {
  controller: LinearController;
  label: string;
}) {
  const redirectId = React.useId();
  const hintId = `${redirectId}-hint`;
  const busy = controller.pending !== null;
  const { connectFlow } = controller;

  return (
    <>
      {!controller.loopback ? (
        <p className="retention-hint">
          <strong>Connect from the machine running Raven</strong>
          {" "}Linear returns to Raven at 127.0.0.1, which only opens locally. On another
          device, approve access in Linear, then paste the address of the page that fails to load.
        </p>
      ) : null}
      <div className="dialog-actions">
        <button
          type="button"
          className="items-toolbar-button button-primary retention-button"
          disabled={busy}
          aria-busy={controller.pending === "connect"}
          onClick={() => void controller.connect()}
        >
          {controller.pending === "connect" ? "Connecting…" : label}
        </button>
        <button
          type="button"
          className="items-toolbar-button retention-button"
          aria-expanded={controller.pasteFallbackOpen}
          disabled={busy}
          onClick={() => controller.setPasteFallbackOpen(!controller.pasteFallbackOpen)}
        >
          Paste redirect URL
        </button>
      </div>
      {connectFlow.kind === "awaiting_redirect" ? (
        <p>
          <a
            className="items-toolbar-button retention-button"
            href={connectFlow.authorizationUrl}
            target="_blank"
            rel="noopener noreferrer"
          >
            Open Linear sign-in
          </a>
        </p>
      ) : null}
      {controller.pasteFallbackOpen ? (
        <form
          className="retention-settings-form"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void controller.completeConnect();
          }}
        >
          <label className="field-label" htmlFor={redirectId}>
            Redirect URL
            <input
              id={redirectId}
              type="url"
              inputMode="url"
              autoComplete="off"
              spellCheck={false}
              placeholder="http://127.0.0.1:3001/__raven/linear/callback?code=..."
              value={controller.redirectText}
              disabled={busy}
              aria-describedby={hintId}
              onChange={(event) => controller.setRedirectText(event.target.value)}
            />
          </label>
          <p id={hintId} className="retention-hint">
            After approving access in Linear, copy the full address from the page that failed
            to load and paste it here.
          </p>
          <div className="dialog-actions">
            <button
              type="submit"
              className="items-toolbar-button button-primary retention-button"
              disabled={busy || controller.redirectText.trim() === ""}
            >
              {controller.pending === "complete" ? "Connecting…" : "Finish connecting"}
            </button>
          </div>
        </form>
      ) : null}
    </>
  );
}

function FirstSyncSection({
  controller,
  status,
}: {
  controller: LinearController;
  status: LinearStatus;
}) {
  const busy = controller.pending !== null;
  const noTeamsSelected = controller.teamIds.length === 0;

  return (
    <>
      {status.account ? (
        <section className="retention-section" aria-label="Connected account">
          <dl className="retention-summary">
            <dt>Workspace</dt>
            <dd>{status.account.workspaceName || "Connected"}</dd>
            <dt>Account</dt>
            <dd>{accountLabel(status)}</dd>
          </dl>
        </section>
      ) : null}
      <section className="retention-section" aria-label="Scope and first sync">
        <h3>Scope &amp; first sync</h3>
        <p className="retention-hint">
          Choose which Linear teams and issues to import, preview the changes, then start syncing.
        </p>
        <ScopeControls controller={controller} showFirstSyncOption />
        <PreviewSummary preview={controller.preview} />
        <div className="dialog-actions retention-run-actions">
          <button
            type="button"
            className="items-toolbar-button retention-button"
            disabled={busy || noTeamsSelected}
            aria-busy={controller.pending === "preview"}
            onClick={() => void controller.loadPreview()}
          >
            {controller.pending === "preview" ? "Previewing…" : "Preview sync"}
          </button>
          <button
            type="button"
            className="items-toolbar-button button-primary retention-button"
            disabled={busy || noTeamsSelected}
            aria-busy={controller.pending === "sync"}
            onClick={() => void controller.startSyncing()}
          >
            {controller.pending === "sync" ? "Syncing…" : "Start syncing"}
          </button>
        </div>
        {noTeamsSelected ? (
          <p className="retention-hint">Select at least one team to preview or start syncing.</p>
        ) : null}
      </section>
    </>
  );
}

function ActiveSyncSection({
  controller,
  status,
}: {
  controller: LinearController;
  status: LinearStatus;
}) {
  const busy = controller.pending !== null;
  const reauth = status.connection === "reauth_required";
  const pollId = React.useId();

  return (
    <>
      <section className="retention-section" aria-label="Sync status">
        <dl className="retention-summary">
          <dt>Workspace</dt>
          <dd>{status.account?.workspaceName || "Connected"}</dd>
          {status.account ? (
            <>
              <dt>Account</dt>
              <dd>{accountLabel(status)}</dd>
            </>
          ) : null}
          <dt>Linked items</dt>
          <dd>{linksText(status)}</dd>
          <dt>Next sync</dt>
          <dd>{nextRunText(status)}</dd>
        </dl>
        <div className="dialog-actions retention-run-actions">
          <button
            type="button"
            className="items-toolbar-button button-primary retention-button"
            disabled={busy || reauth}
            aria-busy={controller.pending === "sync"}
            onClick={() => void controller.syncNow()}
          >
            {controller.pending === "sync" ? "Syncing…" : "Sync now"}
          </button>
        </div>
      </section>
      <LastSyncSection status={status} />
      <section className="retention-section" aria-label="Auto-sync settings">
        <h3>Auto-sync</h3>
        <form
          className="retention-settings-form"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            void controller.saveSettings();
          }}
        >
          <div className="linear-checkbox-stack">
            <label className="field-checkbox">
              <input
                type="checkbox"
                checked={controller.enabled}
                disabled={busy}
                onChange={(event) => controller.setEnabled(event.target.checked)}
              />
              Sync automatically
            </label>
          </div>
          <label className="field-label" htmlFor={pollId}>
            Poll interval
            <select
              id={pollId}
              value={String(controller.pollIntervalSecs)}
              disabled={busy}
              onChange={(event) => controller.setPollIntervalSecs(Number(event.target.value))}
            >
              {pollOptionsFor(controller.pollIntervalSecs).map((option) => (
                <option key={option.secs} value={String(option.secs)}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <div className="dialog-actions">
            <button
              type="submit"
              className="items-toolbar-button button-primary retention-button"
              disabled={busy}
            >
              {controller.pending === "save" ? "Saving…" : "Save settings"}
            </button>
          </div>
        </form>
      </section>
      <section className="retention-section" aria-label="Sync scope">
        <h3>Sync scope</h3>
        <ScopeControls controller={controller} showFirstSyncOption={false} />
        <PreviewSummary preview={controller.preview} />
        <div className="dialog-actions retention-run-actions">
          <button
            type="button"
            className="items-toolbar-button retention-button"
            disabled={busy || controller.teamIds.length === 0 || reauth}
            aria-busy={controller.pending === "preview"}
            onClick={() => void controller.loadPreview()}
          >
            {controller.pending === "preview" ? "Previewing…" : "Preview sync"}
          </button>
          <button
            type="button"
            className="items-toolbar-button button-primary retention-button"
            disabled={busy || !controller.scopeDirty || controller.teamIds.length === 0}
            aria-busy={controller.pending === "save_scope"}
            onClick={() => void controller.saveScope()}
          >
            {controller.pending === "save_scope" ? "Saving…" : "Save scope"}
          </button>
        </div>
      </section>
    </>
  );
}

function ScopeControls({
  controller,
  showFirstSyncOption,
}: {
  controller: LinearController;
  showFirstSyncOption: boolean;
}) {
  const assigneeRadioName = React.useId();
  const busy = controller.pending !== null;
  const { workspace } = controller;

  const availableProjects = workspace.kind === "ready" && controller.teamIds.length > 0
    ? workspace.workspace.projects.filter((project) =>
      project.teamIds.length === 0
      || project.teamIds.some((teamId) => controller.teamIds.includes(teamId)))
    : [];

  return (
    <div className="linear-scope-controls">
      <div className="linear-field-group">
        <p className="linear-group-heading">Teams</p>
        {workspace.kind === "loading" || workspace.kind === "idle" ? (
          <p className="retention-muted">Loading teams and projects…</p>
        ) : null}
        {workspace.kind === "error" ? (
          <div className="items-message ledger-load-error">
            <p>Couldn&apos;t load Linear teams.</p>
            <button
              type="button"
              className="items-toolbar-button"
              onClick={() => void controller.loadWorkspace()}
            >
              Retry
            </button>
          </div>
        ) : null}
        {workspace.kind === "ready" && workspace.workspace.teams.length === 0 ? (
          <p className="retention-muted">No teams found in this Linear workspace.</p>
        ) : null}
        {workspace.kind === "ready" && workspace.workspace.teams.length > 0 ? (
          <div className="linear-checkbox-stack" role="group" aria-label="Teams">
            {workspace.workspace.teams.map((team) => (
              <label key={team.id} className="field-checkbox">
                <input
                  type="checkbox"
                  checked={controller.teamIds.includes(team.id)}
                  disabled={busy}
                  onChange={() => controller.toggleTeamId(team.id)}
                />
                {team.name ? `${team.name} (${team.key})` : team.key}
              </label>
            ))}
          </div>
        ) : null}
      </div>

      <div className="linear-field-group">
        <p className="linear-group-heading">Assignee filter</p>
        <div
          className="linear-checkbox-stack"
          role="radiogroup"
          aria-label="Assignee filter"
        >
          <label className="field-checkbox">
            <input
              type="radio"
              name={assigneeRadioName}
              value="me"
              checked={controller.assigneeFilter === "me"}
              disabled={busy}
              onChange={() => controller.setAssigneeFilter("me")}
            />
            Me only
          </label>
          <label className="field-checkbox">
            <input
              type="radio"
              name={assigneeRadioName}
              value="all"
              checked={controller.assigneeFilter === "all"}
              disabled={busy}
              onChange={() => controller.setAssigneeFilter("all")}
            />
            All assignees
          </label>
        </div>
      </div>

      {workspace.kind === "ready" && controller.teamIds.length > 0 && availableProjects.length > 0 ? (
        <div className="linear-field-group">
          <p className="linear-group-heading">Projects (optional)</p>
          <p className="retention-hint">
            Leave all unchecked to sync every project in the selected teams.
          </p>
          <div className="linear-checkbox-stack" role="group" aria-label="Projects">
            {availableProjects.map((project) => (
              <label key={project.id} className="field-checkbox">
                <input
                  type="checkbox"
                  checked={controller.projectIds.includes(project.id)}
                  disabled={busy}
                  onChange={() => controller.toggleProjectId(project.id)}
                />
                {project.state ? `${project.name} (${humanize(project.state)})` : project.name}
              </label>
            ))}
          </div>
        </div>
      ) : null}

      <div className="linear-field-group">
        <p className="linear-group-heading">Sync options</p>
        <div className="linear-checkbox-stack" role="group" aria-label="Sync options">
          <label className="field-checkbox">
            <input
              type="checkbox"
              checked={controller.includeBacklog}
              disabled={busy}
              onChange={(event) => controller.setIncludeBacklog(event.target.checked)}
            />
            Include backlog
          </label>
          <label className="field-checkbox">
            <input
              type="checkbox"
              checked={controller.includeTriage}
              disabled={busy}
              onChange={(event) => controller.setIncludeTriage(event.target.checked)}
            />
            Include triage
          </label>
          {showFirstSyncOption ? (
            <label className="field-checkbox">
              <input
                type="checkbox"
                checked={controller.includeCompletedOnFirstSync}
                disabled={busy}
                onChange={(event) => controller.setIncludeCompletedOnFirstSync(event.target.checked)}
              />
              Include completed on first sync
            </label>
          ) : null}
          <label className="field-checkbox">
            <input
              type="checkbox"
              checked={controller.syncDescription}
              disabled={busy}
              onChange={(event) => controller.setSyncDescription(event.target.checked)}
            />
            Sync descriptions
          </label>
          <label className="field-checkbox">
            <input
              type="checkbox"
              checked={controller.titleFormat === "identifier_prefix"}
              disabled={busy}
              onChange={(event) =>
                controller.setTitleFormat(
                  event.target.checked ? "identifier_prefix" : "title_only",
                )
              }
            />
            Prefix task titles with issue ID ([SHI-123])
          </label>
        </div>
      </div>
    </div>
  );
}

function PreviewSummary({ preview }: { preview: LinearController["preview"] }) {
  if (preview.kind === "idle") return null;
  if (preview.kind === "loading") {
    return <p className="retention-muted">Calculating preview…</p>;
  }
  if (preview.kind === "error") {
    return <p className="retention-field-error">Couldn&apos;t load preview.</p>;
  }
  const data = preview.preview;
  return (
    <div className="linear-preview-box" aria-label="Sync preview">
      <p className="linear-group-heading">
        {data.firstSync ? "First sync preview" : "Sync preview"}
      </p>
      <dl className="retention-summary">
        <dt>Projects</dt>
        <dd>{entityPreviewText(data, "projects")}</dd>
        <dt>Tasks</dt>
        <dd>{entityPreviewText(data, "tasks")}</dd>
      </dl>
    </div>
  );
}

function LastSyncSection({ status }: { status: LinearStatus }) {
  const run = status.lastSync;
  return (
    <section className="retention-section" aria-label="Last sync">
      <h3>Last sync</h3>
      {run === null ? <p>Raven hasn&apos;t synced with Linear yet.</p> : (
        <>
          {run.errorKind || run.errorMessage ? (
            <p className="retention-warning" role="alert">
              {run.errorMessage ?? humanize(run.errorKind ?? "error")}
            </p>
          ) : null}
          <dl className="retention-summary">
            <dt>Finished</dt>
            <dd>{formatDateTime(run.finishedAt ?? run.startedAt)}</dd>
            <dt>Outcome</dt>
            <dd>{linearOutcomeLabel(run.outcome)}</dd>
            <dt>Trigger</dt>
            <dd>{run.trigger === "api" ? "Manual" : humanize(run.trigger)}</dd>
            <dt>Projects</dt>
            <dd>{entityCountsText(run.counts, "projects")}</dd>
            <dt>Tasks</dt>
            <dd>{entityCountsText(run.counts, "tasks")}</dd>
            {run.counts.failed > 0 ? (
              <>
                <dt>Failed</dt>
                <dd>{run.counts.failed}</dd>
              </>
            ) : null}
          </dl>
        </>
      )}
    </section>
  );
}

function entityPreviewText(preview: LinearPreview, kind: "projects" | "tasks"): string {
  const create = kind === "projects" ? preview.projectsCreate : preview.tasksCreate;
  const update = kind === "projects" ? preview.projectsUpdate : preview.tasksUpdate;
  const complete = kind === "projects" ? preview.projectsComplete : preview.tasksComplete;
  const archive = kind === "projects" ? preview.projectsArchive : preview.tasksArchive;
  return formatActionCounts(create, update, complete, archive);
}

function entityCountsText(counts: LinearCounts, kind: "projects" | "tasks"): string {
  const create = kind === "projects" ? counts.projectsCreate : counts.tasksCreate;
  const update = kind === "projects" ? counts.projectsUpdate : counts.tasksUpdate;
  const complete = kind === "projects" ? counts.projectsComplete : counts.tasksComplete;
  const archive = kind === "projects" ? counts.projectsArchive : counts.tasksArchive;
  return formatActionCounts(create, update, complete, archive);
}

function formatActionCounts(
  create: number,
  update: number,
  complete: number,
  archive: number,
): string {
  return `${create} create, ${update} update, ${complete} complete, ${archive} archive`;
}

function accountLabel(status: LinearStatus): string {
  const account = status.account;
  if (!account) return "Connected";
  if (account.viewerName && account.viewerEmail) {
    return `${account.viewerName} (${account.viewerEmail})`;
  }
  return account.viewerName || account.viewerEmail || "Connected";
}

function linksText(status: LinearStatus): string {
  const { projects, tasks, error } = status.links;
  const projectPart = projects === 1 ? "1 project" : `${projects} projects`;
  const taskPart = tasks === 1 ? "1 task" : `${tasks} tasks`;
  const base = `${projectPart}, ${taskPart}`;
  return error > 0 ? `${base} (${error} with errors)` : base;
}

function nextRunText(status: LinearStatus): string {
  if (status.envOverride !== null) return "Turned off by RAVEN_LINEAR";
  if (status.connection === "reauth_required") return "Paused until you reconnect";
  if (!status.settings.enabled) return "Automatic sync is off";
  if (!status.schedule.schedulerActive) return "Runs only while Raven UI or API is running";
  const every = intervalText(status.settings.pollIntervalSecs);
  return status.schedule.nextRunAt
    ? `${formatDateTime(status.schedule.nextRunAt)} (every ${every})`
    : `Every ${every}`;
}

function pollOptionsFor(currentSecs: number): ReadonlyArray<{ secs: number; label: string }> {
  if (linearPollIntervalOptions.some((option) => option.secs === currentSecs)) {
    return linearPollIntervalOptions;
  }
  return [
    ...linearPollIntervalOptions,
    { secs: currentSecs, label: `Every ${intervalText(currentSecs)}` },
  ].sort((a, b) => a.secs - b.secs);
}

function intervalText(seconds: number): string {
  if (seconds % 60 === 0) {
    const minutes = seconds / 60;
    return minutes === 1 ? "minute" : `${minutes} minutes`;
  }
  return seconds === 1 ? "second" : `${seconds} seconds`;
}

function formatDateTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" })
      .format(date);
  } catch {
    return date.toISOString();
  }
}
