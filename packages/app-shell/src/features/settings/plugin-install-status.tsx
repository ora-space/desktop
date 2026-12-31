import { Button } from "@ora/ui";
import {
  IconAlertTriangle,
  IconArrowBigUpLines,
  IconCheck,
  IconLoader2,
  IconRefresh,
} from "@tabler/icons-react";
import { useTranslation } from "react-i18next";

export type InstallStatus =
  "checking" | "unavailable" | "recorded" | "attention" | "additions";

/** Keep pack status visible alongside the separate action for retrying member installs. */
export function PluginInstallStatus({
  status,
  disabled,
  onReinstall,
  onRetryStatus,
  compact = false,
}: {
  status: InstallStatus;
  disabled: boolean;
  onRetryStatus: () => void;
  onReinstall: () => void;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  if (status === "additions") {
    return (
      <span className="inline-flex shrink-0 items-center gap-2">
        <span className="text-sm text-primary">
          {t("settings.plugins.packUpdateAvailable")}
        </span>
        <Button
          variant="outline"
          size={compact ? "icon" : "default"}
          disabled={disabled}
          title={t("settings.plugins.packUpdateHint")}
          aria-label={t("settings.plugins.update")}
          onClick={(event) => {
            event.stopPropagation();
            onReinstall();
          }}
        >
          <IconArrowBigUpLines />
          {!compact && t("settings.plugins.update")}
        </Button>
      </span>
    );
  }
  const checking = status === "checking";
  const label = {
    checking: t("settings.plugins.checkingInstall"),
    unavailable: t("settings.plugins.installUnknown"),
    recorded: t("settings.plugins.installed"),
    attention: t("settings.plugins.packAttention"),
  }[status];
  const Icon = checking
    ? IconLoader2
    : status === "recorded"
      ? IconCheck
      : IconAlertTriangle;
  const reinstall = t("settings.plugins.reinstallPack");
  return (
    <span className="inline-flex shrink-0 items-center gap-2">
      <span
        role="img"
        aria-label={label}
        title={label}
        className="inline-flex items-center gap-1 text-sm"
      >
        <Icon className={checking ? "size-5 animate-spin" : "size-5"} />
        {!compact && label}
      </span>
      {status === "unavailable" && (
        <Button
          variant="outline"
          size="sm"
          onClick={(event) => {
            event.stopPropagation();
            onRetryStatus();
          }}
        >
          {t("settings.plugins.retryStatus")}
        </Button>
      )}
      {(status === "recorded" || status === "attention") && (
        <Button
          variant="outline"
          size={compact ? "icon" : "default"}
          disabled={disabled}
          title={reinstall}
          aria-label={reinstall}
          onClick={(event) => {
            event.stopPropagation();
            onReinstall();
          }}
        >
          <IconRefresh />
          {!compact && reinstall}
        </Button>
      )}
    </span>
  );
}
