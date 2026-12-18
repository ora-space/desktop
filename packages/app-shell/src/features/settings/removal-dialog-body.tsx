import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

/**
 * The scrollable middle of an uninstall or delete confirmation.
 *
 * Impact warnings grow with the user's library (every dependent workflow, its node titles, active
 * runs, pack members), while the title and the cancel/confirm buttons must stay reachable however
 * long they get. Everything between the header and the footer therefore shares this one region, so
 * a dialog never shows nested scrollbars and never pushes its buttons past the window edge.
 */
export function RemovalDialogBody({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  return (
    <div
      role="region"
      aria-label={t("settings.plugins.removalDetails")}
      // A scrolled region must be reachable by keyboard so its overflow can be read without a mouse.
      tabIndex={0}
      className="-mx-4 max-h-[min(28rem,calc(100dvh-16rem))] min-w-0 space-y-3 overflow-y-auto overscroll-contain px-4 outline-none empty:hidden focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      {children}
    </div>
  );
}
