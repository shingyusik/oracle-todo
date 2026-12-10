import {
  IconCashBanknote as Banknote,
  IconCalendar as CalendarDays,
  IconChevronDown as ChevronDown,
  IconFolder as Folder,
  IconGripVertical as GripVertical,
  IconHeartbeat as HeartPulse,
  IconListCheck as ListTodo,
  IconStar as Star,
} from "@tabler/icons-react";
import React from "react";

import {
  favoritePageLabel,
  workbenchNavigation,
  type FavoritePageId,
  type MainTabId,
  type NavigationTab,
  type WorkbenchSelection,
  type WorkbenchTabId,
} from "@/domain/workbench/navigation";
import {
  favoriteDropIndex,
  type FavoriteDropPosition,
} from "@/features/favorites/model/favorites-model";
import type { WorkbenchController } from "@/features/workbench/model/workbench-model";

type TreeSidebarProps = {
  controller: WorkbenchController;
  ariaLabel: string;
  mobile?: boolean;
  onNavigate?: () => void;
};

type FavoriteDropTarget = { pageId: FavoritePageId; position: FavoriteDropPosition };
type FavoritePointerDrag = {
  pageId: FavoritePageId;
  pointerId: number;
  startY: number;
  active: boolean;
};

const FAVORITE_DRAG_THRESHOLD_PX = 4;

/** Row under `clientY` (clamped to the first/last row) and which half of it the pointer is in. */
function favoriteDropTargetAt(list: HTMLElement | null, clientY: number): FavoriteDropTarget | null {
  const rows = list ? [...list.querySelectorAll<HTMLElement>("[data-favorite-id]")] : [];
  if (rows.length === 0) return null;
  const row =
    rows.find((candidate) => clientY < candidate.getBoundingClientRect().bottom) ?? rows.at(-1)!;
  const rect = row.getBoundingClientRect();
  return {
    pageId: row.dataset.favoriteId as FavoritePageId,
    position: clientY > rect.top + rect.height / 2 ? "after" : "before",
  };
}

type ExpandedTreeState = Omit<WorkbenchSelection, "mainTabId"> & {
  mainTabId: MainTabId | null;
};

export function TreeSidebar({
  controller,
  ariaLabel,
  mobile = false,
  onNavigate,
}: TreeSidebarProps) {
  const {
    selection,
    selectTab,
    favoritePages,
    favoritesError,
    moveFavoritePage,
    moveFavoritePageToIndex,
  } = controller;
  const favoritesListRef = React.useRef<HTMLUListElement>(null);
  const favoriteDragRef = React.useRef<FavoritePointerDrag | null>(null);
  const [draggedFavorite, setDraggedFavorite] = React.useState<FavoritePageId | null>(null);
  const [favoriteDropTarget, setFavoriteDropTarget] = React.useState<FavoriteDropTarget | null>(null);
  function endFavoriteDrag() {
    favoriteDragRef.current = null;
    setDraggedFavorite(null);
    setFavoriteDropTarget(null);
  }
  function startFavoriteDrag(pageId: FavoritePageId, event: React.PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || !event.isPrimary) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture?.(event.pointerId);
    favoriteDragRef.current = { pageId, pointerId: event.pointerId, startY: event.clientY, active: false };
  }
  function moveFavoriteDrag(event: React.PointerEvent<HTMLButtonElement>) {
    const drag = favoriteDragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (!drag.active) {
      if (Math.abs(event.clientY - drag.startY) < FAVORITE_DRAG_THRESHOLD_PX) return;
      drag.active = true;
      setDraggedFavorite(drag.pageId);
    }
    const target = favoriteDropTargetAt(favoritesListRef.current, event.clientY);
    setFavoriteDropTarget((current) =>
      current?.pageId === target?.pageId && current?.position === target?.position ? current : target,
    );
  }
  function finishFavoriteDrag(event: React.PointerEvent<HTMLButtonElement>) {
    const drag = favoriteDragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    const target = drag.active ? favoriteDropTargetAt(favoritesListRef.current, event.clientY) : null;
    endFavoriteDrag();
    if (!target) return;
    const targetIndex = favoriteDropIndex(favoritePages, drag.pageId, target.pageId, target.position);
    if (targetIndex !== null) moveFavoritePageToIndex(drag.pageId, targetIndex);
  }
  function cancelFavoriteDrag(event: React.PointerEvent<HTMLButtonElement>) {
    if (favoriteDragRef.current?.pointerId === event.pointerId) endFavoriteDrag();
  }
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
          <ul ref={favoritesListRef} className="tree-sidebar-favorites-list">
            {favoritePages.map((pageId) => {
              const label = favoritePageLabel(pageId);
              const active = selection.leafTabId === pageId;
              const dropPosition =
                favoriteDropTarget?.pageId === pageId && draggedFavorite !== pageId
                  ? favoriteDropTarget.position
                  : undefined;
              return (
                <li
                  key={pageId}
                  className="tree-sidebar-favorite-item"
                  data-favorite-id={pageId}
                  data-dragging={draggedFavorite === pageId ? true : undefined}
                  data-drop-position={dropPosition}
                >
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
                  <button
                    type="button"
                    className="tree-sidebar-favorite-drag-handle"
                    aria-label={`Reorder ${label}`}
                    title="Drag to reorder (Alt+Arrow keys)"
                    onPointerDown={(event) => startFavoriteDrag(pageId, event)}
                    onPointerMove={moveFavoriteDrag}
                    onPointerUp={finishFavoriteDrag}
                    onPointerCancel={cancelFavoriteDrag}
                    onLostPointerCapture={cancelFavoriteDrag}
                    onKeyDown={(event) => {
                      if (!event.altKey) return;
                      if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
                      event.preventDefault();
                      moveFavoritePage(pageId, event.key === "ArrowUp" ? -1 : 1);
                    }}
                  >
                    <GripVertical size={14} aria-hidden="true" />
                  </button>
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
