import type { ReactNode } from "react";

export type BannerTone = "info" | "warn" | "danger" | "success";

export interface BannerProps {
  tone?: BannerTone;
  title?: ReactNode;
  children?: ReactNode;
  /** Optional trailing actions (e.g. a dismiss button). */
  actions?: ReactNode;
  /**
   * Announce as an alert. Defaults to true for warn/danger; pass false for
   * static callouts that are part of the page (not a reaction to an action).
   */
  alert?: boolean;
}

/** Inline callout with info/warn/danger/success tone. */
export function Banner({ tone = "info", title, children, actions, alert }: BannerProps) {
  const isAlert = alert ?? (tone === "danger" || tone === "warn");
  return (
    <div className={`banner banner-${tone}`} role={isAlert ? "alert" : "note"}>
      <div className="banner-body">
        {title && <p className="banner-title">{title}</p>}
        {children && <div className="banner-text">{children}</div>}
      </div>
      {actions && <div className="row">{actions}</div>}
    </div>
  );
}
