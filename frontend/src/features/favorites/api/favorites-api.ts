import type { FavoritePageId } from "@/domain/workbench/navigation";
import {
  decodeFavoritePages,
  encodeFavoritePages,
  FAVORITES_PREFERENCE_URL,
} from "@/features/favorites/model/favorites-model";

export async function loadFavoritePages(): Promise<FavoritePageId[] | null> {
  try {
    const response = await fetch(FAVORITES_PREFERENCE_URL);
    if (response.status === 404) {
      return [];
    }
    if (!response.ok) {
      return null;
    }
    const raw = await response.json();
    return decodeFavoritePages(raw);
  } catch {
    return null;
  }
}

export async function saveFavoritePages(
  pages: readonly FavoritePageId[],
): Promise<void> {
  const response = await fetch(FAVORITES_PREFERENCE_URL, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(encodeFavoritePages(pages)),
  });
  if (!response.ok) {
    throw new Error(`Failed to save favorites (${response.status})`);
  }
}
