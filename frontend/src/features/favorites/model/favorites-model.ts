import {
  isFavoritePageId,
  type FavoritePageId,
} from "@/domain/workbench/navigation";

export const FAVORITES_PREFERENCE_KEY = "workbench.favorites.v1";
export const FAVORITES_PREFERENCE_URL = `/api/v1/preferences/${FAVORITES_PREFERENCE_KEY}`;

export type StoredFavoritesPayload = {
  value: {
    pages: FavoritePageId[];
  };
};

export function sanitizeFavoritePages(pages: readonly unknown[]): FavoritePageId[] {
  const seen = new Set<FavoritePageId>();
  const result: FavoritePageId[] = [];
  for (const candidate of pages) {
    if (!isFavoritePageId(candidate) || seen.has(candidate)) {
      continue;
    }
    seen.add(candidate);
    result.push(candidate);
  }
  return result;
}

export function decodeFavoritePages(raw: unknown): FavoritePageId[] {
  if (!raw || typeof raw !== "object") {
    return [];
  }
  const candidate = (raw as { pages?: unknown }).pages;
  if (!Array.isArray(candidate)) {
    return [];
  }
  return sanitizeFavoritePages(candidate);
}

export function encodeFavoritePages(
  pages: readonly FavoritePageId[],
): StoredFavoritesPayload {
  return {
    value: {
      pages: sanitizeFavoritePages(pages),
    },
  };
}

export function toggleFavoritePageList(
  pages: readonly FavoritePageId[],
  pageId: FavoritePageId,
): FavoritePageId[] {
  if (pages.includes(pageId)) {
    return pages.filter((page) => page !== pageId);
  }
  return [...pages, pageId];
}

export function moveFavoritePageInList(
  pages: readonly FavoritePageId[],
  pageId: FavoritePageId,
  direction: -1 | 1,
): FavoritePageId[] {
  const index = pages.indexOf(pageId);
  const targetIndex = index + direction;
  if (index < 0 || targetIndex < 0 || targetIndex >= pages.length) {
    return [...pages];
  }
  return moveFavoritePageToIndex(pages, pageId, targetIndex);
}

export type FavoriteDropPosition = "before" | "after";

export function moveFavoritePageToIndex(
  pages: readonly FavoritePageId[],
  pageId: FavoritePageId,
  targetIndex: number,
): FavoritePageId[] {
  const index = pages.indexOf(pageId);
  if (index < 0) {
    return [...pages];
  }
  const next = pages.filter((page) => page !== pageId);
  const clamped = Math.min(Math.max(targetIndex, 0), next.length);
  next.splice(clamped, 0, pageId);
  return next;
}

/** Final index of `pageId` after dropping it before/after `targetId`, or null if either is missing. */
export function favoriteDropIndex(
  pages: readonly FavoritePageId[],
  pageId: FavoritePageId,
  targetId: FavoritePageId,
  position: FavoriteDropPosition,
): number | null {
  const from = pages.indexOf(pageId);
  const target = pages.indexOf(targetId);
  if (from < 0 || target < 0) {
    return null;
  }
  const insertion = position === "after" ? target + 1 : target;
  return insertion > from ? insertion - 1 : insertion;
}
