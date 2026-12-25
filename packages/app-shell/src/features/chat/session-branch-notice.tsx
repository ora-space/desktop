import { IconInfoCircle, IconX } from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import type { BranchSessionWarning } from "@ora/contracts";

interface SessionBranchNoticeProps {
  warnings: readonly BranchSessionWarning[];
  onDismiss: () => void;
}

/** Subtle, dismissible notice for non-blocking branch config inheritance fallbacks. */
export function SessionBranchNotice({
  warnings,
  onDismiss,
}: SessionBranchNoticeProps) {
  const { t } = useTranslation();
  const unique = Array.from(new Set(warnings));
  if (unique.length === 0) return null;
  return (
    <div
      role="status"
      data-branch-notice
      className="flex items-start gap-2 border-b border-border/70 bg-sky-500/5 px-3 py-1.5 text-xs text-muted-foreground sm:px-5"
    >
      <IconInfoCircle className="mt-0.5 size-3.5 shrink-0 text-sky-600" />
      <div className="flex min-w-0 flex-1 flex-wrap gap-x-3 gap-y-0.5">
        {unique.map((warning) => (
          <span key={warning}>{t(`chat.branch.warning_${warning}`)}</span>
        ))}
      </div>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={t("chat.branch.dismiss")}
        onClick={onDismiss}
      >
        <IconX className="size-3.5" />
      </Button>
    </div>
  );
}
