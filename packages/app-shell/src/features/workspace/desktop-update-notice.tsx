import { useTranslation } from "react-i18next";
import { IconArrowUp } from "@tabler/icons-react";
import { Button, cn } from "@ora/ui";
import { useUiStore } from "../../state/stores/ui-store";
import {
  ignoreDesktopUpdate,
  useIgnoredDesktopUpdate,
} from "./ignored-desktop-update";
import { useDesktopUpdate } from "./use-desktop-update";

/** Offers a non-modal shortcut to release details when the native updater reports a release. */
export function DesktopUpdateNotice({
  surfaceVisible = false,
}: {
  surfaceVisible?: boolean;
}) {
  const { t } = useTranslation();
  const { status } = useDesktopUpdate();
  const version =
    status.kind === "ready" || status.kind === "manual_update"
      ? status.version
      : null;
  const ignored = useIgnoredDesktopUpdate(version);
  const visible = version !== null && !ignored;
  const message = visible ? t("update.notice", { version }) : "";

  return (
    <>
      <span role="status" className="sr-only">
        {message}
      </span>
      {visible && (
        <div
          className={cn(
            "fixed z-40 flex w-80 max-w-[calc(100vw-2rem)] items-start gap-3 rounded-xl border border-border bg-popover p-4 text-popover-foreground shadow-lg motion-safe:animate-in motion-safe:fade-in-0 motion-safe:slide-in-from-bottom-2",
            // Keep the prompt clear of the native surface and the installed release notes card.
            surfaceVisible ? "top-16 left-4" : "right-4 bottom-4",
          )}
        >
          <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">
            <IconArrowUp aria-hidden="true" className="size-5" />
          </span>
          <div className="min-w-0 flex-1">
            <p
              aria-hidden="true"
              className="text-sm font-semibold wrap-anywhere"
            >
              {message}
            </p>
            <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                onClick={() =>
                  useUiStore.getState().openSettingsAt("releaseNotes")
                }
              >
                {t("update.review")}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="text-muted-foreground"
                onClick={() => ignoreDesktopUpdate(version)}
              >
                {t("update.ignoreVersion")}
              </Button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
