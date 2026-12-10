import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { favoritePageIds, favoritePageLabel } from "@/domain/workbench/navigation";
import { FAVORITES_PREFERENCE_URL } from "@/features/favorites/model/favorites-model";
import { WorkbenchPageClient } from "@/features/workbench/ui/WorkbenchPageClient";

function jsonResponse(value: unknown, status = 200) {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function mockWorkbenchFetch(options?: {
  initialFavorites?: string[] | null;
  favoritesStatus?: number;
  onSaveFavorites?: (pages: string[]) => Response | Promise<Response>;
}) {
  const savedWrites: string[][] = [];
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === FAVORITES_PREFERENCE_URL) {
      if (init?.method === "PUT") {
        const body = JSON.parse(String(init.body)) as { value: { pages: string[] } };
        savedWrites.push(body.value.pages);
        return Promise.resolve(
          options?.onSaveFavorites
            ? options.onSaveFavorites(body.value.pages)
            : new Response(null, { status: 204 }),
        );
      }
      if (options?.favoritesStatus === 404) {
        return Promise.resolve(new Response(null, { status: 404 }));
      }
      return Promise.resolve(
        jsonResponse(
          options?.initialFavorites ? { pages: options.initialFavorites } : null,
        ),
      );
    }
    if (url === "/api/v1/todo/table/query") {
      return Promise.resolve(jsonResponse({ items: [], next_offset: null }));
    }
    if (url.startsWith("/api/v1/todo/table/lookups")) {
      return Promise.resolve(jsonResponse({ items: [] }));
    }
    if (url.startsWith("/api/v1/preferences/")) {
      return Promise.resolve(jsonResponse(null));
    }
    if (url.startsWith("/api/v1/ledger/") || url.startsWith("/api/v1/health/")) {
      return Promise.resolve(jsonResponse({ items: [], next_offset: null }));
    }
    return Promise.resolve(jsonResponse([]));
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, savedWrites };
}

describe("sidebar favorites and page favorite toggle", () => {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("renders Favorites section without Dashboard or a Favorites page, and falls back to Daily when empty", async () => {
    mockWorkbenchFetch({ favoritesStatus: 404 });
    render(<WorkbenchPageClient />);

    const nav = screen.getByRole("navigation", { name: "Raven navigation" });
    expect(within(nav).queryByRole("button", { name: "Dashboard" })).toBeNull();
    expect(within(nav).queryByRole("button", { name: "Favorites" })).toBeNull();

    const favoritesRegion = within(nav).getByRole("region", { name: "Favorites" });
    expect(within(favoritesRegion).getByText("No favorites yet")).toBeInTheDocument();

    expect(
      screen.getByRole("button", { name: "Add Daily to favorites" }),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("adds, removes, and reorders favorites from leaf pages and sidebar with persistence", async () => {
    const user = userEvent.setup();
    const { savedWrites } = mockWorkbenchFetch({ favoritesStatus: 404 });
    render(<WorkbenchPageClient />);

    const nav = screen.getByRole("navigation", { name: "Raven navigation" });
    const favoritesRegion = within(nav).getByRole("region", { name: "Favorites" });

    // Favorite Daily from the top button
    await user.click(screen.getByRole("button", { name: "Add Daily to favorites" }));
    expect(
      screen.getByRole("button", { name: "Remove Daily from favorites" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(within(favoritesRegion).getByRole("button", { name: "Daily" })).toHaveAttribute(
      "aria-current",
      "page",
    );

    // Navigate to Ledger -> Transactions and favorite it
    await user.click(within(nav).getByRole("button", { name: "Ledger" }));
    await user.click(screen.getByRole("button", { name: "Add Transactions to favorites" }));
    expect(
      screen.getByRole("button", { name: "Remove Transactions from favorites" }),
    ).toHaveAttribute("aria-pressed", "true");

    // Verify order in sidebar Favorites list: Daily, Transactions
    const getFavoriteLabels = () =>
      within(favoritesRegion)
        .getAllByRole("listitem")
        .map((item) => within(item).getAllByRole("button")[0]?.textContent);

    expect(getFavoriteLabels()).toEqual(["Daily", "Transactions"]);
    expect(within(favoritesRegion).getByRole("button", { name: "Move Daily up" })).toBeDisabled();
    expect(within(favoritesRegion).getByRole("button", { name: "Move Transactions down" })).toBeDisabled();

    // Move Transactions up so it becomes the first favorite
    await user.click(
      within(favoritesRegion).getByRole("button", { name: "Move Transactions up" }),
    );
    expect(getFavoriteLabels()).toEqual(["Transactions", "Daily"]);

    await waitFor(() =>
      expect(savedWrites.at(-1)).toEqual(["transactions", "daily"]),
    );

    // Clicking Daily in sidebar Favorites navigates straight to Daily
    await user.click(within(favoritesRegion).getByRole("button", { name: "Daily" }));
    expect(
      screen.getByRole("button", { name: "Remove Daily from favorites" }),
    ).toHaveAttribute("aria-pressed", "true");

    // Unfavoriting removes it from the sidebar Favorites list
    await user.click(screen.getByRole("button", { name: "Remove Daily from favorites" }));
    expect(getFavoriteLabels()).toEqual(["Transactions"]);
    await waitFor(() => expect(savedWrites.at(-1)).toEqual(["transactions"]));
  });

  it.each(favoritePageIds.map((page) => ({ page, label: favoritePageLabel(page) })))(
    "renders $label with the shared big title row and an icon-only favorite toggle",
    async ({ page, label }) => {
      mockWorkbenchFetch({ initialFavorites: [page] });
      render(<WorkbenchPageClient />);

      const toggle = await screen.findByRole("button", { name: `Remove ${label} from favorites` });
      const titleRow = toggle.closest(".page-title-row");
      expect(titleRow).not.toBeNull();
      expect(
        within(titleRow as HTMLElement).getByRole("heading", { level: 1, name: label }),
      ).toBeInTheDocument();
      expect(toggle).toHaveTextContent(/^$/);
      expect(toggle).toHaveAttribute("title", `Remove ${label} from favorites`);
      expect(toggle).toHaveAttribute("aria-pressed", "true");
      expect(document.querySelector(".planner-view-pill")).toBeNull();
      expect(document.querySelector(".page-favorite-bar")).toBeNull();
    },
  );

  it("keeps existing top-right page buttons on the title row beside the favorite", async () => {
    mockWorkbenchFetch({ initialFavorites: ["tasks"] });
    render(<WorkbenchPageClient />);

    const toggle = await screen.findByRole("button", { name: "Remove Tasks from favorites" });
    const titleRow = toggle.closest(".page-title-row") as HTMLElement;
    expect(within(titleRow).getByRole("button", { name: "Archive selected items" })).toBeInTheDocument();
  });

  it("keeps workspace view tabs directly below the title row", async () => {
    mockWorkbenchFetch({ initialFavorites: ["tasks"] });
    render(<WorkbenchPageClient />);

    const toggle = await screen.findByRole("button", { name: "Remove Tasks from favorites" });
    const titleRow = toggle.closest(".page-title-row") as HTMLElement;
    const tabs = screen.getByRole("tablist", { name: "Tasks views" });
    expect(tabs.parentElement).toBe(titleRow.parentElement);
    const controls = within(titleRow).getByRole("group", { name: "Tasks controls" });
    expect(controls.parentElement).toHaveClass("page-title-page-actions");
    expect(within(controls).getByRole("button", { name: "Add to Tasks" })).toHaveClass("items-toolbar-button");
  });

  it.each([
    {
      page: "transactions",
      label: "Transactions",
      buttons: [
        "Filter Transactions", "Sort Transactions", "Group Transactions",
        "Add transaction", "Archive selected transactions",
      ],
    },
    {
      page: "accounts",
      label: "Accounts",
      buttons: [
        "Filter Accounts", "Sort Accounts", "Group Accounts",
        "Account settings", "Add account", "Delete selected",
      ],
    },
    {
      page: "categories",
      label: "Categories",
      buttons: [
        "Filter Categories", "Sort Categories", "Group Categories",
        "Add category", "Delete selected",
      ],
    },
    {
      page: "diet",
      label: "Diet",
      buttons: ["Filter Diet", "Sort Diet", "Group Diet", "Add diet entry", "Archive selected diet entries"],
    },
    {
      page: "bowel",
      label: "Bowel",
      buttons: ["Filter Bowel", "Sort Bowel", "Group Bowel", "Add bowel entry", "Archive selected bowel entries"],
    },
    {
      page: "medication",
      label: "Medication",
      buttons: [
        "Filter Medication", "Sort Medication", "Group Medication",
        "Add medication entry", "Archive selected medication entries",
      ],
    },
    {
      page: "health-metrics",
      label: "Health Metrics",
      buttons: [
        "Filter Health Metrics", "Sort Health Metrics", "Group Health Metrics",
        "Add health metrics entry", "Archive selected health metrics entries",
      ],
    },
  ])("puts $label toolbar buttons on the title row like workspace pages", async ({ page, label, buttons }) => {
    mockWorkbenchFetch({ initialFavorites: [page] });
    render(<WorkbenchPageClient />);

    const toggle = await screen.findByRole("button", { name: `Remove ${label} from favorites` });
    const titleRow = toggle.closest(".page-title-row") as HTMLElement;
    await within(titleRow).findByRole("button", { name: buttons[0] });
    expect(
      [...titleRow.querySelectorAll("button")].map((button) => button.getAttribute("aria-label")),
    ).toEqual([...buttons, `Remove ${label} from favorites`]);
    for (const name of buttons) {
      expect(within(titleRow).getByRole("button", { name })).not.toHaveClass("button-primary");
    }
    // Like the workspace "Add to ..." button, Add sits inside the controls group (same spacing).
    const controls = within(titleRow).getByRole("group", { name: `${label} controls` });
    const add = buttons.find((name) => name.startsWith("Add "))!;
    expect(within(controls).getByRole("button", { name: add })).toHaveClass("items-toolbar-button");
    expect(controls.lastElementChild).toBe(within(titleRow).getByRole("button", { name: add }));

    const header = titleRow.parentElement as HTMLElement;
    const tabs = screen.getByRole("tablist", { name: `${label} views` });
    expect(header).toHaveClass("workspace-table-header");
    expect(tabs.parentElement).toBe(header);
    for (const name of buttons) {
      expect(tabs.contains(within(titleRow).getByRole("button", { name }))).toBe(false);
    }
  });

  it.each([
    { page: "daily", label: "Daily", control: "Choose Daily date" },
    { page: "weekly", label: "Weekly", control: "Choose Weekly date" },
  ])("keeps $label page controls below the title row", async ({ page, label, control }) => {
    mockWorkbenchFetch({ initialFavorites: [page] });
    render(<WorkbenchPageClient />);

    const toggle = await screen.findByRole("button", { name: `Remove ${label} from favorites` });
    const titleRow = toggle.closest(".page-title-row") as HTMLElement;
    const controlButton = await screen.findByRole("button", { name: control });
    expect(titleRow).not.toBeNull();
    expect(titleRow.contains(controlButton)).toBe(false);
  });

  it("lands on the first saved favorite page on startup", async () => {
    mockWorkbenchFetch({ initialFavorites: ["diet", "transactions"] });
    render(<WorkbenchPageClient />);

    const nav = screen.getByRole("navigation", { name: "Raven navigation" });
    const favoritesRegion = within(nav).getByRole("region", { name: "Favorites" });

    await waitFor(() => {
      expect(within(favoritesRegion).getByRole("button", { name: "Diet" })).toHaveAttribute(
        "aria-current",
        "page",
      );
    });
    expect(
      screen.getByRole("button", { name: "Remove Diet from favorites" }),
    ).toHaveAttribute("aria-pressed", "true");
  });

  it("closes the mobile drawer when clicking a favorite item", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn().mockReturnValue({
        matches: true,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      }),
    );
    const user = userEvent.setup();
    mockWorkbenchFetch({ initialFavorites: ["daily", "accounts"] });
    render(<WorkbenchPageClient />);

    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Remove Daily from favorites" }),
      ).toBeInTheDocument(),
    );

    await user.click(screen.getByRole("button", { name: "Open Raven navigation" }));
    const drawer = screen.getByRole("dialog", { name: "Raven navigation drawer" });
    const favoritesRegion = within(drawer).getByRole("region", { name: "Favorites" });

    await user.click(within(favoritesRegion).getByRole("button", { name: "Accounts" }));
    expect(screen.queryByRole("dialog", { name: "Raven navigation drawer" })).toBeNull();
    expect(
      screen.getByRole("button", { name: "Remove Accounts from favorites" }),
    ).toHaveAttribute("aria-pressed", "true");
  });
});
