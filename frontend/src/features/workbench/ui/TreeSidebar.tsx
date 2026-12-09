import {
  IconCashBanknote as Banknote,
  IconCalendar as CalendarDays,
  IconChevronDown as ChevronDown,
  IconChevronUp as ChevronUp,
  IconFolder as Folder,
  IconHeartbeat as HeartPulse,
  IconListCheck as ListTodo,
  IconStar as Star,
} from "@tabler/icons-react";
import React from "react";

import {
  favoritePageLabel,
  workbenchNavigation,
  type MainTabId,
  type NavigationTab,
  type WorkbenchSelection,
  type WorkbenchTabId,
} from "@/domain/workbench/navigation";
import type { WorkbenchController } from "@/features/workbench/model/workbench-model";

type TreeSidebarProps = {
  controller: WorkbenchController;
  ariaLabel: string;
  mobile?: boolean;
  onNavigate?: () => void;
};

type ExpandedTreeState = Omit<WorkbenchSelection, "mainTabId"> & {
  mainTabId: MainTabId | null;
};

export function TreeSidebar({
  controller,
  ariaLabel,
  mobile = false,
  onNavigate,
}: TreeSidebarProps) {
  const { selection, selectTab, favoritePages, favoritesError, moveFavoritePage } = controller;
  const [expanded, setExpanded] = React.useState<ExpandedTreeState>(selection);
  React.useEffect(() => setExpanded(selection), [selection, mobile]);
  const tree: ExpandedTreeState = mobile ? expanded : selection;
  const todoVisible = tree.mainTabId === "todo";
  function selectParent(tabId: "todo" | "ledger" | "health" | "workspace" | "planner") {
    if (!mobile) {
      selectTab(tabId);
      return;
    }
    setExpanded((current) => {
      if (tabId === "workspace" || tabId === "planner") {
        const key = tabId === "workspace" ? "workspaceExpanded" : "plannerExpanded";
        return { ...current, [key]: !current[key] };
      }
      const mainTabId = current.mainTabId === tabId ? null : tabId;
      return {
        ...current,
        mainTabId,
        ledgerExpanded: mainTabId === "ledger",
        healthExpanded: mainTabId === "health",
      };
    });
  }
  const renderLeaves = (tabs: readonly NavigationTab[]) =>
    tabs.map((tab) => (
      <button
        key={tab.id}
        type="button"
        className="tree-sidebar-tab tree-sidebar-leaf"
        data-active={tree.mainTabId === selection.mainTabId && tab.id === selection.leafTabId}
        aria-current={tree.mainTabId === selection.mainTabId && tab.id === selection.leafTabId ? "page" : undefined}
        onClick={() => {
          selectTab(
            tab.id as WorkbenchTabId,
            mobile && tree.mainTabId ? tree.mainTabId : undefined,
          );
          onNavigate?.();
        }}
      >
        {tab.label}
      </button>
    ));

  return (
    <nav className="tree-sidebar" aria-label={ariaLabel}>
      <section className="tree-sidebar-favorites" aria-label="Favorites">
        <div className="tree-sidebar-favorites-heading">
          <Star size={14} aria-hidden="true" />
          <span>Favorites</span>
        </div>
        {favoritePages.length === 0 ? (
          <p className="tree-sidebar-favorites-empty">No favorites yet</p>
        ) : (
          <ul className="tree-sidebar-favorites-list">
            {favoritePages.map((pageId, index) => {
              const label = favoritePageLabel(pageId);
              const active = selection.leafTabId === pageId;
              return (
                <li key={pageId} className="tree-sidebar-favorite-item">
                  <button
                    type="button"
                    className="tree-sidebar-tab tree-sidebar-favorite-link"
                    data-active={active}
                    aria-current={active ? "page" : undefined}
                    onClick={() => {
                      selectTab(pageId);
                      onNavigate?.();
                    }}
                  >
                    {label}
                  </button>
                  <div className="tree-sidebar-favorite-actions">
                    <button
                      type="button"
                      className="tree-sidebar-favorite-move"
                      aria-label={`Move ${label} up`}
                      disabled={index === 0}
                      onClick={() => moveFavoritePage(pageId, -1)}
                    >
                      <ChevronUp size={14} aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      className="tree-sidebar-favorite-move"
                      aria-label={`Move ${label} down`}
                      disabled={index === favoritePages.length - 1}
                      onClick={() => moveFavoritePage(pageId, 1)}
                    >
                      <ChevronDown size={14} aria-hidden="true" />
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
        {favoritesError ? (
          <p className="tree-sidebar-favorites-error" role="alert">
            {favoritesError}
          </p>
        ) : null}
      </section>
      <div className="tree-sidebar-divider" role="separator" />
      <button
        type="button"
        className="tree-sidebar-tab tree-sidebar-top-level"
        data-active={selection.mainTabId === "todo"}
        aria-current={selection.leafTabId === "todo" ? "page" : undefined}
        aria-expanded={todoVisible}
        onClick={() => selectParent("todo")}
      >
        <ListTodo aria-hidden="true" />
        ToDo
      </button>
      {todoVisible ? (
        <div className="tree-sidebar-children">
          {workbenchNavigation.todoTabs.map((tab) => {
            const workspace = tab.id === "workspace";
            const expanded = workspace
              ? tree.workspaceExpanded
              : tree.plannerExpanded;
            const Icon = workspace ? Folder : CalendarDays;
            const leaves = workspace
              ? workbenchNavigation.workspaceTabs
              : workbenchNavigation.plannerTabs;
            return (
              <div key={tab.id} className="tree-sidebar-group">
                <button
                  type="button"
                  className="tree-sidebar-tab tree-sidebar-parent"
                  aria-expanded={expanded}
                  data-active={expanded}
                  onClick={() => selectParent(tab.id)}
                >
                  <span>
                    <Icon aria-hidden="true" />
                    {tab.label}
                  </span>
                  <ChevronDown aria-hidden="true" />
                </button>
                {expanded ? (
                  <div className="tree-sidebar-leaves">
                    {renderLeaves(leaves)}
                  </div>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}
      <button
        type="button"
        className="tree-sidebar-tab tree-sidebar-top-level"
        data-active={selection.mainTabId === "ledger"}
        aria-expanded={tree.ledgerExpanded}
        onClick={() => selectParent("ledger")}
      >
        <Banknote aria-hidden="true" />
        Ledger
      </button>
      {tree.ledgerExpanded ? (
        <div className="tree-sidebar-children">
          {renderLeaves(workbenchNavigation.ledgerTabs)}
        </div>
      ) : null}
      <button
        type="button"
        className="tree-sidebar-tab tree-sidebar-top-level"
        data-active={selection.mainTabId === "health"}
        aria-expanded={tree.healthExpanded}
        onClick={() => selectParent("health")}
      >
        <HeartPulse aria-hidden="true" />
        Health Journal
      </button>
      {tree.healthExpanded ? (
        <div className="tree-sidebar-children">
          {renderLeaves(workbenchNavigation.healthTabs)}
        </div>
      ) : null}
    </nav>
  );
}
