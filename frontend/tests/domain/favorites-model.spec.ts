import { afterEach, describe, expect, it, vi } from "vitest";

import {
  loadFavoritePages,
  saveFavoritePages,
} from "@/features/favorites/api/favorites-api";
import {
  decodeFavoritePages,
  encodeFavoritePages,
  FAVORITES_PREFERENCE_URL,
  favoriteDropIndex,
  moveFavoritePageInList,
  moveFavoritePageToIndex,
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

  it("moves a favorite page to a target index immutably and clamps out-of-range targets", () => {
    const pages = ["daily", "transactions", "diet", "bowel"] as const;
    expect(moveFavoritePageToIndex(pages, "diet", 0)).toEqual([
      "diet", "daily", "transactions", "bowel",
    ]);
    expect(moveFavoritePageToIndex(pages, "daily", 3)).toEqual([
      "transactions", "diet", "bowel", "daily",
    ]);
    expect(moveFavoritePageToIndex(pages, "transactions", 2)).toEqual([
      "daily", "diet", "transactions", "bowel",
    ]);
    expect(moveFavoritePageToIndex(pages, "daily", -5)).toEqual([...pages]);
    expect(moveFavoritePageToIndex(pages, "daily", 99)).toEqual([
      "transactions", "diet", "bowel", "daily",
    ]);
    expect(moveFavoritePageToIndex(pages, "weekly", 0)).toEqual([...pages]);
    expect(moveFavoritePageToIndex(pages, "diet", 2)).not.toBe(pages);
  });

  it("computes the final index for dropping a favorite before or after another", () => {
    const pages = ["daily", "transactions", "diet", "bowel"] as const;
    expect(favoriteDropIndex(pages, "diet", "daily", "before")).toBe(0);
    expect(favoriteDropIndex(pages, "diet", "daily", "after")).toBe(1);
    expect(favoriteDropIndex(pages, "daily", "diet", "before")).toBe(1);
    expect(favoriteDropIndex(pages, "daily", "diet", "after")).toBe(2);
    expect(favoriteDropIndex(pages, "daily", "bowel", "after")).toBe(3);
    expect(favoriteDropIndex(pages, "diet", "diet", "after")).toBe(2);
    expect(favoriteDropIndex(pages, "weekly", "diet", "after")).toBeNull();
    expect(favoriteDropIndex(pages, "diet", "weekly", "after")).toBeNull();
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
