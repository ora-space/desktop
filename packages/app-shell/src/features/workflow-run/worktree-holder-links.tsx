import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import type { WorktreeHolder } from "@ora/contracts";
import { Button } from "@ora/ui";
import { useContractsClient } from "../../contracts-client-context";
import { openWorktreeHolder } from "../../state/notifications/attention-reminders";

/** Opens the actual run or session blocking a file operation. */
export function WorktreeHolderLinks(
  { holders, onOpened }: { holders: WorktreeHolder[]; onOpened: () => void },
) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const queryClient = useQueryClient();
  const sequence = useRef(0);
  useEffect(() => () => {
    sequence.current += 1;
  }, []);
  return holders.filter((holder) =>
    holder.kind === "run" || holder.kind === "session"
  ).map((holder, index) => (
    <Button
      key={`${holder.kind}:${holder.id}:${index}`}
      variant="outline"
      size="sm"
      onClick={() => {
        const current = ++sequence.current;
        void openWorktreeHolder(
          { client, queryClient },
          holder.kind as "run" | "session",
          holder.id,
          () => current === sequence.current,
        ).then((opened) => {
          if (opened && current === sequence.current) onOpened();
        });
      }}
    >
      {t("workspace.busy.openHolder", { name: holder.name })}
    </Button>
  ));
}
