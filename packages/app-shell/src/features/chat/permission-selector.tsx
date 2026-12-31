import { useSessions } from "../../state/hooks/use-sessions";
import { useManagedChats } from "../../state/hooks/use-managed-chats";
import { useManagedPermissions } from "../../state/hooks/use-managed-chats";
import { useContractsClient } from "../../contracts-client-context";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { usePendingAgentStore } from "../../state/stores/pending-agent-store";
import { conversationKeyFor } from "../../state/stores/conversation-key";
import { useState } from "react";
import { toast } from "@ora/ui";
import { useTranslation } from "react-i18next";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@ora/ui";
import {
  IconCheck,
  IconChevronDown,
  IconShieldCheck,
  IconShieldHalf,
  IconShieldLock,
} from "@tabler/icons-react";
import type { ComponentType } from "react";
import type { ApprovalPolicy } from "../../state/stores/settings-store";
import { useSettingsStore } from "../../state/stores/settings-store";

/** The approval policies offered in the composer, ordered from most cautious to most permissive. */
const POLICIES: readonly ApprovalPolicy[] = [
  "always",
  "risky",
  "trusted",
] as const;

const POLICY_ICONS: Record<
  ApprovalPolicy,
  ComponentType<{ className?: string }>
> = {
  always: IconShieldLock,
  risky: IconShieldHalf,
  trusted: IconShieldCheck,
};

const POLICY_LABEL_KEYS: Record<ApprovalPolicy, string> = {
  always: "chat.permission.always",
  risky: "chat.permission.risky",
  trusted: "chat.permission.trusted",
};

/**
 * The composer's permission-mode picker, sitting at the footer's left edge. It mirrors the
 * `approvalPolicy` setting so switching here and in Settings stays in sync. The most permissive
 * policy ("trusted" / full access) stays visually neutral because it is a normal operating mode;
 * its explicit shield icon and label communicate the scope without presenting a false warning.
 */
export function PermissionSelector({
  disabled = false,
  managed,
}: {
  disabled?: boolean;
  managed?: boolean;
}) {
  const { t } = useTranslation();
  const approvalPolicy = useSettingsStore(
    (state) => state.settings.approvalPolicy,
  );
  const updateSettings = useSettingsStore((state) => state.updateSettings);

  if (managed) return <ManagedPermissionSelector disabled={disabled} />;
  const ActiveIcon = POLICY_ICONS[approvalPolicy];
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={disabled}
            aria-label={t("chat.permission.label")}
            className="h-7 gap-1.5 rounded-md px-2 text-xs font-normal text-muted-foreground hover:bg-muted/60 hover:text-foreground"
          />
        }
      >
        <ActiveIcon className="size-3.5 shrink-0" />
        <span className="whitespace-nowrap">
          {t(POLICY_LABEL_KEYS[approvalPolicy])}
        </span>
        <IconChevronDown
          className="size-3 shrink-0 opacity-50"
          aria-hidden="true"
        />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="top" className="w-44">
        {POLICIES.map((policy) => {
          const Icon = POLICY_ICONS[policy];
          // Only full access ("trusted") is wired up for now; the stricter
          // policies are shown but disabled so the option set stays visible.
          const selectable = policy === "trusted";
          return (
            <DropdownMenuItem
              key={policy}
              disabled={!selectable}
              className="gap-1.5 rounded-sm px-2 py-1.5 text-xs"
              onClick={() => updateSettings({ approvalPolicy: policy })}
            >
              <Icon className="size-3.5 shrink-0" />
              {t(POLICY_LABEL_KEYS[policy])}
              {policy === approvalPolicy && (
                <IconCheck className="ml-auto size-4" />
              )}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function ManagedPermissionSelector({ disabled }: { disabled: boolean }) {
  const { t } = useTranslation();
  const client = useContractsClient();
  const [busy, setBusy] = useState(false);
  const selection = useWorkspaceSelectionStore((s) => s.selection);
  const key = conversationKeyFor(selection);
  const session = useSessions().data?.find((s) => s.id === selection.sessionId);
  const managed = useManagedChats();
  const info = managed.data?.chats.find(
    (c) => c.workspaceId === session?.workspaceId,
  );
  const pending = usePendingAgentStore(
    (s) => selection.sessionId && s.switches[selection.sessionId],
  );
  const draftEnabled = useManagedPermissions((s) => s.enabled.has(key));
  // A provider can be rebuilt under the same Ora session and agent IDs.
  // Only the runtime knows whether the current binding still has a grant.
  const enabled =
    !pending &&
    (selection.sessionId
      ? managed.data?.autoAllowSessionIds.includes(selection.sessionId) === true
      : draftEnabled);
  const choose = async (value: boolean) => {
    setBusy(true);
    try {
      if (selection.sessionId) {
        if (!session || !info?.identity) throw new Error();
        await client.session.setManagedAutoAllow({
          expectedAgentRef: session.agentRef,
          expectedIdentity: info.identity,
          sessionId: selection.sessionId,
          enabled: value,
        });
        await managed.refetch();
      } else {
        useManagedPermissions.getState().set(key, value);
      }
    } catch {
      toast.error(t("errors.permission_request_not_pending"));
    } finally {
      setBusy(false);
    }
  };
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 min-w-0 gap-1 text-xs text-muted-foreground"
            disabled={disabled || busy || !!pending}
            aria-label={t("chat.permission.label")}
          />
        }
      >
        <IconShieldLock className="size-3.5" />
        <span className="truncate">
          {t(enabled ? "chat.managed.auto" : "chat.permission.always")}
        </span>
        <IconChevronDown className="size-3" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="top">
        {[false, true].map((value) => (
          <DropdownMenuItem
            key={String(value)}
            onClick={() => void choose(value)}
          >
            {t(value ? "chat.managed.auto" : "chat.permission.always")}
            {value === enabled && <IconCheck className="ml-auto size-4" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
