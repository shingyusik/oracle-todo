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
  if (index < 0) {
    return [...pages];
  }
  const targetIndex = index + direction;
  if (targetIndex < 0 || targetIndex >= pages.length) {
    return [...pages];
  }
  const next = [...pages];
  const [moved] = next.splice(index, 1);
  next.splice(targetIndex, 0, moved);
  return next;
}
