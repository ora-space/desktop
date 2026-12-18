import type { ComponentProps, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AlertDialogContent, cn } from "@ora/ui";

/**
 * The popup of an uninstall or delete confirmation, laid out as a column so that
 * {@link RemovalDialogBody} takes whatever height the title, the choices and the buttons leave.
 *
 * Reserving a fixed height for those parts breaks as soon as a long plugin name wraps the title:
 * the popup outgrows the window again and the buttons drop below the fold.
 */
export function RemovalDialogContent({
  className,
  ...props
}: ComponentProps<typeof AlertDialogContent>) {
  return (
    <AlertDialogContent className={cn("flex flex-col", className)} {...props} />
  );
}

/**
 * The scrollable middle of an uninstall or delete confirmation.
 *
 * Impact warnings grow with the user's library (every dependent workflow, its node titles, active
 * runs, pack members), while the title and the cancel/confirm buttons must stay reachable however
 * long they get. Everything between the header and the footer therefore shares this one region, so
 * a dialog never shows nested scrollbars and never pushes its buttons past the window edge. Inside
 * {@link RemovalDialogContent} it shrinks to the space actually left, down to nothing.
 */
export function RemovalDialogBody({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  return (
    <div
      role="region"
      aria-label={t("settings.plugins.removalDetails")}
      // A scrolled region must be reachable by keyboard so its overflow can be read without a mouse.
      tabIndex={0}
      // Node titles may hold unbroken identifiers (pasted build ids); wrap them instead of letting
      // the region scroll sideways.
      className="-mx-4 max-h-[28rem] min-h-0 min-w-0 space-y-3 overflow-y-auto px-4 wrap-anywhere outline-none empty:hidden focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      {children}
    </div>
  );
}
