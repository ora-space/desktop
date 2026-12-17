import { Button, Switch } from "@ora/ui";
import { useTranslation } from "react-i18next";
import type { NotificationPreferences } from "@ora/contracts";
import { useNotificationPreferences } from "../../state/hooks/use-notification-preferences";
import { SettingsHeading } from "./settings-heading";

/** One switch row; categories are indented under the master switch they depend on. */
function PreferenceRow({
  field,
  label,
  description,
  checked,
  disabled,
  nested,
  onChange,
}: {
  field: keyof NotificationPreferences;
  label: string;
  description: string;
  checked: boolean;
  disabled: boolean;
  nested: boolean;
  onChange: (patch: Partial<NotificationPreferences>) => void;
}) {
  return (
    <div
      className={
        nested ? "flex items-center gap-4 pl-6" : "flex items-center gap-4"
      }
    >
      <div className="min-w-0 flex-1">
        <p className="text-sm font-medium">{label}</p>
        <p className="mt-1 text-xs leading-5 text-muted-foreground">
          {description}
        </p>
      </div>
      <Switch
        aria-label={label}
        checked={checked}
        disabled={disabled}
        onCheckedChange={(value) => onChange({ [field]: value })}
      />
    </div>
  );
}

/**
 * Presents the chat and workflow reminder switches. The note under the heading states that
 * scheduled-task notifications ignore them, because those are promised for every failure.
 */
export function NotificationSettings() {
  const { t } = useTranslation();
  const {
    preferences,
    isLoading,
    loadError,
    isSaving,
    updateError,
    submit,
    retry,
  } = useNotificationPreferences();
  const unavailable = preferences === undefined || isSaving;
  // Categories keep their own value while the master switch is off, so turning it back on
  // restores the earlier choice; they are only locked meanwhile.
  const categoriesLocked = unavailable || !preferences.chatAndWorkflow;

  return (
    <div className="space-y-6">
      <SettingsHeading
        title={t("settings.notifications.title")}
        description={t("settings.notifications.description")}
      />
      <p className="text-xs leading-5 text-muted-foreground">
        {t("settings.notifications.scheduledTaskNote")}
      </p>
      <section className="space-y-4 border-y border-border py-4">
        <PreferenceRow
          field="chatAndWorkflow"
          label={t("settings.notifications.chatAndWorkflow")}
          description={t("settings.notifications.chatAndWorkflowDescription")}
          checked={preferences?.chatAndWorkflow ?? true}
          disabled={unavailable}
          nested={false}
          onChange={submit}
        />
        <PreferenceRow
          field="chatTurns"
          label={t("settings.notifications.chatTurns")}
          description={t("settings.notifications.chatTurnsDescription")}
          checked={preferences?.chatTurns ?? true}
          disabled={categoriesLocked}
          nested
          onChange={submit}
        />
        <PreferenceRow
          field="workflowAwaiting"
          label={t("settings.notifications.workflowAwaiting")}
          description={t("settings.notifications.workflowAwaitingDescription")}
          checked={preferences?.workflowAwaiting ?? true}
          disabled={categoriesLocked}
          nested
          onChange={submit}
        />
        <PreferenceRow
          field="workflowRunEnded"
          label={t("settings.notifications.workflowRunEnded")}
          description={t("settings.notifications.workflowRunEndedDescription")}
          checked={preferences?.workflowRunEnded ?? true}
          disabled={categoriesLocked}
          nested
          onChange={submit}
        />
      </section>
      {isLoading && (
        <p role="status" className="text-xs text-muted-foreground">
          {t("settings.notifications.loading")}
        </p>
      )}
      {isSaving && (
        <p role="status" className="text-xs text-muted-foreground">
          {t("settings.notifications.saving")}
        </p>
      )}
      {loadError !== null && (
        <div className="flex items-center gap-2">
          <p role="alert" className="text-xs text-destructive">
            {t("settings.notifications.loadError")}
          </p>
          <Button size="sm" variant="outline" onClick={() => void retry()}>
            {t("common.retry")}
          </Button>
        </div>
      )}
      {updateError !== null && (
        <p role="alert" className="text-xs text-destructive">
          {t("settings.notifications.updateError")}
        </p>
      )}
    </div>
  );
}
