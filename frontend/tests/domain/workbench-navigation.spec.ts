import { describe, expect, it } from "vitest";

import {
  favoritePageIds,
  favoritePageLabel,
  isFavoritePageId,
  resolveInitialSelection,
  resolveSelection,
  toggleTodoGroupExpansion,
  toggleWorkspaceExpansion,
  workbenchNavigation,
} from "@/domain/workbench/navigation";

describe("workbench navigation", () => {
  it("starts on daily under todo planner", () => {
    expect(resolveInitialSelection()).toEqual({
      mainTabId: "todo",
      leafTabId: "daily",
      workspaceExpanded: false,
      plannerExpanded: true,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("resolves workspace under todo and opens areas by default", () => {
    expect(resolveSelection("workspace")).toEqual({
      mainTabId: "todo",
      leafTabId: "areas",
      workspaceExpanded: true,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("resolves planner to yearly and keeps planner expanded", () => {
    expect(resolveSelection("planner")).toEqual({
      mainTabId: "todo",
      leafTabId: "yearly",
      workspaceExpanded: false,
      plannerExpanded: true,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("keeps daily under the todo planner group", () => {
    expect(resolveSelection("daily")).toEqual({
      mainTabId: "todo",
      leafTabId: "daily",
      workspaceExpanded: false,
      plannerExpanded: true,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("resolves events and goals under workspace", () => {
    expect(resolveSelection("events")).toEqual({
      mainTabId: "todo",
      leafTabId: "events",
      workspaceExpanded: true,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
    expect(resolveSelection("goals")).toEqual({
      mainTabId: "todo",
      leafTabId: "goals",
      workspaceExpanded: true,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("collapses workspace children back to the todo panel", () => {
    expect(toggleWorkspaceExpansion(resolveSelection("routines"))).toEqual({
      mainTabId: "todo",
      leafTabId: "todo",
      workspaceExpanded: false,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("expands workspace children from the todo panel", () => {
    expect(toggleWorkspaceExpansion(resolveSelection("todo"))).toEqual({
      mainTabId: "todo",
      leafTabId: "areas",
      workspaceExpanded: true,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("keeps workspace open when planner opens as another todo group", () => {
    expect(
      toggleTodoGroupExpansion(resolveSelection("workspace"), "planner"),
    ).toEqual({
      mainTabId: "todo",
      leafTabId: "yearly",
      workspaceExpanded: true,
      plannerExpanded: true,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("collapses only the requested todo group", () => {
    const bothExpanded = toggleTodoGroupExpansion(
      resolveSelection("workspace"),
      "planner",
    );

    expect(toggleTodoGroupExpansion(bothExpanded, "workspace")).toEqual({
      mainTabId: "todo",
      leafTabId: "yearly",
      workspaceExpanded: false,
      plannerExpanded: true,
      ledgerExpanded: false,
      healthExpanded: false,
    });
    expect(toggleTodoGroupExpansion(bothExpanded, "planner")).toEqual({
      mainTabId: "todo",
      leafTabId: "areas",
      workspaceExpanded: true,
      plannerExpanded: false,
      ledgerExpanded: false,
      healthExpanded: false,
    });
  });

  it("defines the expected top-level tabs without dashboard or favorites", () => {
    expect(workbenchNavigation.mainTabs.map((tab) => tab.id)).toEqual([
      "todo",
      "ledger",
      "health",
    ]);
  });

  it("exposes all 17 leaf pages as favoritable", () => {
    expect(favoritePageIds).toHaveLength(17);
    expect(isFavoritePageId("daily")).toBe(true);
    expect(isFavoritePageId("transactions")).toBe(true);
    expect(isFavoritePageId("health-metrics")).toBe(true);
    expect(isFavoritePageId("dashboard")).toBe(false);
    expect(isFavoritePageId("favorites")).toBe(false);
    expect(isFavoritePageId("todo")).toBe(false);
    expect(favoritePageLabel("health-metrics")).toBe("Health Metrics");
  });

  it("opens domain parents at their first useful leaf", () => {
    expect(resolveSelection("ledger")).toMatchObject({
      mainTabId: "ledger",
      leafTabId: "transactions",
      ledgerExpanded: true,
      healthExpanded: false,
    });
    expect(resolveSelection("health")).toMatchObject({
      mainTabId: "health",
      leafTabId: "diet",
      ledgerExpanded: false,
      healthExpanded: true,
    });
  });

  it("keeps only one top-level workspace expanded", () => {
    const ledger = resolveSelection("ledger");
    const health = resolveSelection("health", ledger);

    expect(health).toMatchObject({
      ledgerExpanded: false,
      healthExpanded: true,
    });
  });

  it("defines the approved domain leaves without overview or reports tabs", () => {
    expect(workbenchNavigation.ledgerTabs.map((tab) => tab.label)).toEqual([
      "Transactions",
      "Accounts",
      "Categories",
    ]);
    expect(workbenchNavigation.healthTabs.map(({ id, label }) => [id, label])).toEqual([
      ["diet", "Diet"],
      ["bowel", "Bowel"],
      ["medication", "Medication"],
      ["health-metrics", "Health Metrics"],
    ]);
    expect([
      ...workbenchNavigation.ledgerTabs,
      ...workbenchNavigation.healthTabs,
    ]).not.toContainEqual(expect.objectContaining({ label: "Overview" }));
    expect([
      ...workbenchNavigation.ledgerTabs,
      ...workbenchNavigation.healthTabs,
    ]).not.toContainEqual(expect.objectContaining({ label: "Reports" }));
  });

  it("defines workspace and planner as sibling todo tabs", () => {
    expect(workbenchNavigation.todoTabs.map((tab) => tab.id)).toEqual([
      "workspace",
      "planner",
    ]);
    expect(workbenchNavigation.workspaceTabs.map((tab) => tab.id)).toEqual([
      "areas",
      "projects",
      "routines",
      "tasks",
      "events",
      "goals",
    ]);
  });
});
