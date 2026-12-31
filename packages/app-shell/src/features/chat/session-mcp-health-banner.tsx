import type {
  McpHealthEntry,
  Session,
  SessionMcpSelection,
} from "@ora/contracts";
import { hashKey } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Button, cn } from "@ora/ui";
import { useState } from "react";
import { IconAlertTriangle, IconX } from "@tabler/icons-react";
import { useInstalledPlugins } from "../../state/hooks/use-installed-plugins";
import { useContractErrorToast } from "../../i18n/use-contract-error-toast";
import {
  useMcpHealth,
  useProbeMcpHealth,
} from "../../state/hooks/use-mcp-health";
import { useWorkspaceRoot } from "../../state/hooks/use-workspace-cwd";
import { useUiStore } from "../../state/stores/ui-store";

/**
 * Warns, without blocking, that the Host could not reach an MCP this Session is allowed to use.
 *
 * The banner is deliberately narrower than the plugin card: it lists only members of this
 * Session's Effective MCP Set, so an MCP the Session never selected stays invisible here even
 * when the card reports it unhealthy. It also never renders `Unknown`: a probe that has not
 * settled, or a card that has no real workspace directory, is not a failure and must not look
 * like one. Prompts keep flowing — this is Host-observed health, not a delivery gate.
 */
export function SessionMcpHealthBanner({
  session,
}: {
  session: Session | undefined;
}) {
  // A Session's MCP view is bound to its workspace directory; without one the card view would
  // answer a different question, so the banner waits instead of querying with `null`. A project on a
  // server has none on this computer.
  const { root, onServer } = useWorkspaceRoot(session?.workspaceId);
  const cwd = onServer ? undefined : root;
  const health = useMcpHealth(cwd);
  const plugins = useInstalledPlugins();
  // Exclude card data, but retain workspace data across failed refreshes so the same
  // dismissed failures stay hidden until a new failure or a session switch.
  if (!cwd || session === undefined || health.data === undefined) return null;
  const inSession = selectionFilter(session.mcpSelection);
  const members = health.data.filter((entry) =>
    inSession(entry.identity.pluginId),
  );
  if (members.length === 0) return null;

  // Keep pending checks mounted when another server recovers.
  return (
    <McpFailureNotice
      key={JSON.stringify([session.id, cwd])}
      cwd={cwd}
      members={members}
      plugins={plugins.data}
    />
  );
}

function McpFailureNotice({
  cwd,
  members,
  plugins,
}: {
  cwd: string;
  members: McpHealthEntry[];
  plugins: ReturnType<typeof useInstalledPlugins>["data"];
}) {
  const { t } = useTranslation();
  const [previous, setPrevious] = useState<McpHealthEntry[]>([]);
  const [dismissed, setDismissed] = useState<string[]>([]);
  const openPluginSettings = useUiStore((state) => state.openPluginSettings);

  // During a probe the Host reports not_probed. Keep the last confirmed failure for
  // that exact identity so a sibling's refresh cannot unmount its pending button.
  const unhealthy: McpHealthEntry[] = [];
  for (const member of members) {
    if (member.status.status === "unhealthy") {
      unhealthy.push(member);
    } else if (
      member.status.status === "unknown" &&
      member.status.reason === "not_probed"
    ) {
      const key = hashKey([member.identity]);
      const last = previous.find((entry) => hashKey([entry.identity]) === key);
      if (last) unhealthy.push(last);
    }
  }
  if (
    previous.length !== unhealthy.length ||
    unhealthy.some((entry, i) => entry !== previous[i])
  ) {
    setPrevious(unhealthy);
  }

  // Recovery retires only that dismissal. A new identity or error opens the banner again.
  const failures = unhealthy.map(({ identity, status }) =>
    hashKey([identity, status]),
  );
  const hidden = failures.every((failure) => dismissed.includes(failure));
  if (hidden) {
    if (failures.length !== dismissed.length) setDismissed(failures);
  } else if (dismissed.length) {
    setDismissed([]);
  }
  if (!unhealthy.length) return null;

  const displayName = (pluginId: string) =>
    plugins?.find((plugin) => plugin.id === pluginId)?.displayName ?? pluginId;

  // Keep each identity's mutation observer alive while dismissed. A new failure can
  // reopen the banner before a previous check settles.
  return (
    <div
      hidden={hidden}
      role="status"
      data-mcp-health-banner="unhealthy"
      className={cn(
        "mx-3 mb-2 items-start gap-2 rounded-md border border-amber-500/30 bg-amber-500/5 px-3 py-2 text-xs sm:mx-4",
        hidden ? "hidden" : "flex",
      )}
    >
      <IconAlertTriangle
        className="mt-0.5 size-4 shrink-0 text-amber-600 dark:text-amber-400"
        aria-hidden="true"
      />
      <div className="min-w-0 flex-1">
        <p className="font-medium text-amber-700 dark:text-amber-300">
          {t("chat.mcpHealth.title")}
        </p>
        {unhealthy.map((entry) => (
          <p
            key={hashKey([entry.identity])}
            data-mcp-health-code={
              entry.status.status === "unhealthy"
                ? entry.status.error_code
                : undefined
            }
            className="mt-0.5 flex flex-wrap items-center gap-x-2 break-words text-muted-foreground"
          >
            <span>{mcpUnhealthyLine(entry, displayName, t)}</span>
            <RecheckMcpButton
              pluginId={entry.identity.pluginId}
              name={displayName(entry.identity.pluginId)}
              cwd={cwd}
            />
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-5 px-1.5 text-[11px]"
              onClick={() =>
                openPluginSettings({
                  kind: "configure",
                  pluginId: entry.identity.pluginId,
                  displayName: displayName(entry.identity.pluginId),
                })
              }
            >
              {t("chat.mcpHealth.configure")}
            </Button>
          </p>
        ))}
      </div>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={t("chat.mcpHealth.dismiss")}
        onClick={() => setDismissed(failures)}
      >
        <IconX aria-hidden="true" />
      </Button>
    </div>
  );
}

/** Probe only on demand, using the Session view even for a cwd-independent member. */
function RecheckMcpButton({
  pluginId,
  name,
  cwd,
}: {
  pluginId: string;
  name: string;
  cwd: string;
}) {
  const { t } = useTranslation();
  const probe = useProbeMcpHealth(pluginId, cwd);
  const showContractError = useContractErrorToast();
  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      className="h-5 px-1.5 text-[11px]"
      disabled={probe.isPending}
      aria-busy={probe.isPending}
      aria-label={
        probe.isPending
          ? t("chat.mcpHealth.checkingServer", { name })
          : t("chat.mcpHealth.recheckServer", { name })
      }
      onClick={() =>
        probe.mutate(undefined, {
          onError: (cause) =>
            showContractError(cause, t("chat.mcpHealth.recheckFailed")),
        })
      }
    >
      {probe.isPending
        ? t("chat.mcpHealth.checking")
        : t("chat.mcpHealth.recheck")}
    </Button>
  );
}

/**
 * Decides whether one plugin may appear in this Session's MCP banner.
 *
 * Ordinary chats resolve every currently eligible MCP, while a workflow Session shows only the
 * whitelist its node froze — an unselected plugin must not surface here even when its card is
 * unhealthy.
 */
function selectionFilter(
  selection: SessionMcpSelection,
): (pluginId: string) => boolean {
  return selection.mode === "automatic"
    ? () => true
    : (pluginId) => selection.pluginIds.includes(pluginId);
}

/** Renders one unavailable member with its stable code, never with raw server output. */
function mcpUnhealthyLine(
  entry: McpHealthEntry,
  displayName: (pluginId: string) => string,
  t: ReturnType<typeof useTranslation>["t"],
): string {
  const code =
    entry.status.status === "unhealthy" ? entry.status.error_code : "";
  return t("chat.mcpHealth.member", {
    name: displayName(entry.identity.pluginId),
    code,
  });
}
