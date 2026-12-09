import { afterEach, describe, expect, it, vi } from "vitest";

import {
  loadFavoritePages,
  saveFavoritePages,
} from "@/features/favorites/api/favorites-api";
import {
  decodeFavoritePages,
  encodeFavoritePages,
  FAVORITES_PREFERENCE_URL,
  moveFavoritePageInList,
  toggleFavoritePageList,
} from "@/features/favorites/model/favorites-model";

describe("favorites model and api", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("decodes valid leaf page ids while filtering unknown and duplicate entries", () => {
    expect(
      decodeFavoritePages({
        pages: ["daily", "dashboard", "transactions", "daily", "favorites", 42, "diet"],
      }),
    ).toEqual(["daily", "transactions", "diet"]);
    expect(decodeFavoritePages(null)).toEqual([]);
    expect(decodeFavoritePages({})).toEqual([]);
    expect(decodeFavoritePages({ pages: "daily" })).toEqual([]);
  });

  it("encodes deduplicated favorite pages in the preference payload envelope", () => {
    expect(encodeFavoritePages(["daily", "transactions", "daily"])).toEqual({
      value: {
        pages: ["daily", "transactions"],
      },
    });
  });

  it("toggles and reorders favorite pages immutably", () => {
    const added = toggleFavoritePageList(["daily"], "transactions");
    expect(added).toEqual(["daily", "transactions"]);
    expect(toggleFavoritePageList(added, "daily")).toEqual(["transactions"]);

    expect(moveFavoritePageInList(["daily", "transactions", "diet"], "transactions", -1)).toEqual([
      "transactions",
      "daily",
      "diet",
    ]);
    expect(moveFavoritePageInList(["daily", "transactions", "diet"], "transactions", 1)).toEqual([
      "daily",
      "diet",
      "transactions",
    ]);
    expect(moveFavoritePageInList(["daily", "transactions"], "daily", -1)).toEqual([
      "daily",
      "transactions",
    ]);
    expect(moveFavoritePageInList(["daily", "transactions"], "transactions", 1)).toEqual([
      "daily",
      "transactions",
    ]);
  });

  it("loads favorites from GET preference endpoint and treats 404 as empty", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(new Response(null, { status: 404 })),
    );
    await expect(loadFavoritePages()).resolves.toEqual([]);
    expect(fetch).toHaveBeenCalledWith(FAVORITES_PREFERENCE_URL);

    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(
        new Response(JSON.stringify({ pages: ["diet", "unknown", "daily"] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      ),
    );
    await expect(loadFavoritePages()).resolves.toEqual(["diet", "daily"]);

    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(new Response(null, { status: 500 })),
    );
    await expect(loadFavoritePages()).resolves.toBeNull();
  });

  it("saves favorites via PUT preference endpoint and throws on failure", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(new Response(null, { status: 204 }))
      .mockResolvedValueOnce(new Response(null, { status: 500 }));
    vi.stubGlobal("fetch", fetchMock);

    await saveFavoritePages(["transactions", "daily"]);
    expect(fetchMock).toHaveBeenCalledWith(FAVORITES_PREFERENCE_URL, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ value: { pages: ["transactions", "daily"] } }),
    });

    await expect(saveFavoritePages(["daily"])).rejects.toThrow(/500/);
  });
});
