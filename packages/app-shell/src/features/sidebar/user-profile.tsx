import { IconChevronDown } from "@tabler/icons-react";
import { Button, cn } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { InitialsAvatar } from "../../components/initials-avatar";
import { firstCharacter } from "../../lib/avatar";
import type { SidebarAccountAction, SidebarIdentity } from "./sidebar-identity";

interface UserProfileProps {
  identity: SidebarIdentity;
  /** Renders only the avatar - used when the sidebar is collapsed. */
  compact?: boolean;
  /** Opens the settings dialog; account sign-out is not implemented yet. */
  onOpenSettings: () => void;
  /** Runs the identity's action (sign in, open the Cloud settings, cancel the sign-in). */
  onAction?: (action: SidebarAccountAction) => void;
  /** The action is in flight; its button is disabled. */
  actionPending?: boolean;
}

/**
 * The sidebar footer account chip. Clicking it opens the settings dialog.
 * Expanded it shows the initials avatar, the name and a second line (the Ora
 * server or a Cloud status, or the Git email without a host); while Desktop is
 * not signed in to Ora a compact button beside it invites the sign-in.
 * Collapsed it shows the avatar, marked with a dot while not signed in.
 */
export function UserProfile({
  identity,
  compact = false,
  onOpenSettings,
  onAction,
  actionPending = false,
}: UserProfileProps) {
  const { t } = useTranslation();
  const accountLabel = t("account.label", { name: identity.name });
  const { action } = identity;
  // The account avatar is the first character of the name (login ADR, D5).
  const avatar = firstCharacter(identity.name);
  const invitesSignIn = action !== null && action.kind !== "cancel";

  if (compact) {
    return (
      <Button
        variant="ghost"
        size="icon"
        aria-label={
          invitesSignIn ? `${accountLabel} · ${identity.detail}` : accountLabel
        }
        onClick={onOpenSettings}
        className="relative rounded-full"
      >
        <InitialsAvatar name={identity.name} initials={avatar} size="sm" />
        {invitesSignIn && (
          <span
            aria-hidden
            className="absolute right-0.5 top-0.5 size-2 rounded-full bg-primary ring-2 ring-sidebar"
          />
        )}
      </Button>
    );
  }

  return (
    <div className="flex items-center gap-1">
      <Button
        variant="ghost"
        size="sm"
        aria-label={accountLabel}
        onClick={onOpenSettings}
        className="h-auto min-w-0 flex-1 justify-start gap-2.5 px-2 py-2"
      >
        <InitialsAvatar name={identity.name} initials={avatar} size="default" />
        <span className="flex min-w-0 flex-1 flex-col text-left">
          <span className="truncate text-[15px] font-semibold text-foreground">
            {identity.name}
          </span>
          {/* Always render the second row so the profile keeps its two-line layout even
              when no email is configured; a non-breaking space preserves the line box. */}
          <span
            className={cn(
              "truncate text-[13px]",
              identity.warning ? "text-destructive" : "text-muted-foreground",
            )}
          >
            {identity.detail || "\u00a0"}
          </span>
        </span>
        {action === null && (
          <IconChevronDown className="size-[18px] shrink-0 text-muted-foreground" />
        )}
      </Button>
      {action !== null && (
        <Button
          variant={action.kind === "cancel" ? "ghost" : "default"}
          size="sm"
          disabled={actionPending}
          onClick={() => onAction?.(action)}
          className="shrink-0 rounded-full px-3"
        >
          {action.label}
        </Button>
      )}
    </div>
  );
}
