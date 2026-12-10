import React, { createContext, useContext } from "react";
import {
  IconStar as Star,
  IconStarFilled as StarFilled,
} from "@tabler/icons-react";

export type PageFavorite = {
  label: string;
  isFavorite: boolean;
  onToggle(): void;
};

const PageFavoriteContext = createContext<PageFavorite | null>(null);

export const PageFavoriteProvider = PageFavoriteContext.Provider;

/** Icon-only favorite toggle for the current page; renders nothing outside a favorite-capable page. */
export function PageFavoriteToggle() {
  const favorite = useContext(PageFavoriteContext);
  if (!favorite) return null;
  const { label, isFavorite, onToggle } = favorite;
  const actionLabel = isFavorite ? `Remove ${label} from favorites` : `Add ${label} to favorites`;
  return (
    <button
      type="button"
      className="page-favorite-toggle"
      aria-pressed={isFavorite}
      aria-label={actionLabel}
      title={actionLabel}
      onClick={onToggle}
    >
      {isFavorite ? (
        <StarFilled size={16} aria-hidden="true" />
      ) : (
        <Star size={16} aria-hidden="true" />
      )}
    </button>
  );
}
