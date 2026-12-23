import { useContext } from "react";
import { useTranslation } from "react-i18next";
import { IconTerminal2 } from "@tabler/icons-react";
import type { RemoteOperation } from "@ora/contracts";
import { Button } from "@ora/ui";
import { BackgroundTasksContext, useBackgroundTasks } from "./background-tasks";

/** Opens the list of background tasks and tells how many still run while it is closed. */
export function BackgroundTasksButton({
  operations,
}: {
  operations: RemoteOperation[];
}) {
  const { t } = useTranslation();
  const panel = useContext(BackgroundTasksContext);
  const { tasks } = useBackgroundTasks(operations);
  if (panel === null) return null;
  const count = tasks.running.length;
  return (
    <Button
      type="button"
      size="sm"
      variant={panel.isOpen ? "secondary" : "ghost"}
      className="h-7 px-2 text-xs text-muted-foreground"
      aria-pressed={panel.isOpen}
      onClick={panel.toggle}
    >
      <IconTerminal2 aria-hidden="true" />
      {t("backgroundTasks.title")}
      {count > 0 && (
        <span
          className="rounded-full bg-primary/10 px-1.5 text-[11px] tabular-nums text-foreground"
          aria-label={t("backgroundTasks.running", { count })}
        >
          {count}
        </span>
      )}
    </Button>
  );
}
