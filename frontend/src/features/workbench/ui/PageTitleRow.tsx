import React from "react";

import { PageFavoriteToggle } from "@/features/favorites/ui/PageFavoriteToggle";

/** Shared page heading: big title on the left; page actions and the favorite toggle on the right. */
export function PageTitleRow({
  title,
  headingId,
  children,
}: {
  title: string;
  headingId?: string;
  children?: React.ReactNode;
}) {
  return (
    <div className="page-title-row">
      <h1 id={headingId}>{title}</h1>
      <div className="page-title-actions">
        {children ? <div className="page-title-page-actions">{children}</div> : null}
        <PageFavoriteToggle />
      </div>
    </div>
  );
}
