import { useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useQueryClient } from "@tanstack/react-query";
import type {
  NativeHarnessDescriptor,
  NativeSessionSummary,
} from "@ora/contracts";
import {
  Button,
  Input,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Spinner,
  Switch,
  cn,
} from "@ora/ui";
import {
  IconAdjustmentsHorizontal,
  IconCheck,
  IconFilter,
  IconFolder,
  IconGitFork,
  IconRefresh,
  IconSearch,
  IconX,
} from "@tabler/icons-react";
import { localizeContractError } from "../../i18n/contract-error";
import {
  refreshNativeSessions,
  useNativeSessions,
} from "../../state/data/native-sessions";
import { useRemoteProjectIds } from "../../state/hooks/use-remote-workspace";
import { HarnessDot } from "./harness-badge";
import {
  compactTokens,
  nativeSessionKey,
  normalizePath,
  prettyTimestamp,
  projectLabel,
  timeBucket,
  totalTokens,
  type TimeBucket,
} from "./native-session-format";
import { useNativeSessionsStore } from "./native-sessions-store";

type VirtualRow =
  | { kind: "header"; bucket: TimeBucket }
  | { kind: "session"; session: NativeSessionSummary };

const BUCKET_ORDER: readonly TimeBucket[] = [
  "today",
  "yesterday",
  "week",
  "older",
];

/** Top-of-list status notices for unreadable/unsupported agent stores and list truncation. */
function SidebarStatusNotices({
  harnesses,
  locale,
}: {
  harnesses: readonly NativeHarnessDescriptor[];
  locale: string;
}) {
  const { t } = useTranslation();
  const separator = locale === "zh-CN" ? "、" : ", ";
  const readFailedAgents = harnesses
    .filter((h) => h.status === "read_failed")
    .map((h) => h.displayName);
  const unsupportedLayoutAgents = harnesses
    .filter((h) => h.status === "unsupported_layout")
    .map((h) => h.displayName);
  const sessionCapAgents = harnesses
    .filter((h) => h.truncationReason === "session_cap")
    .map((h) => h.displayName);
  const scanBudgetAgents = harnesses
    .filter((h) => h.truncationReason === "scan_budget")
    .map((h) => h.displayName);

  if (
    readFailedAgents.length === 0 &&
    unsupportedLayoutAgents.length === 0 &&
    sessionCapAgents.length === 0 &&
    scanBudgetAgents.length === 0
  ) {
    return null;
  }

  return (
    <div className="flex flex-col gap-1">
      {readFailedAgents.length > 0 && (
        <p
          role="status"
          data-selectable
          className="rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[10.5px] leading-snug text-amber-800 dark:text-amber-200"
        >
          {t("nativeSessions.storeReadFailed", {
            agents: readFailedAgents.join(separator),
          })}
        </p>
      )}
      {unsupportedLayoutAgents.length > 0 && (
        <p
          role="status"
          data-selectable
          className="rounded-md border border-border/60 bg-muted/30 px-2 py-1 text-[10.5px] leading-snug text-muted-foreground"
        >
          {t("nativeSessions.storeUnsupportedLayout", {
            agents: unsupportedLayoutAgents.join(separator),
          })}
        </p>
      )}
      {sessionCapAgents.length > 0 && (
        <p
          role="status"
          data-selectable
          className="rounded-md border border-border/60 bg-muted/30 px-2 py-1 text-[10.5px] leading-snug text-muted-foreground"
        >
          {t("nativeSessions.listTruncatedSessionCap", {
            agents: sessionCapAgents.join(separator),
          })}
        </p>
      )}
      {scanBudgetAgents.length > 0 && (
        <p
          role="status"
          data-selectable
          className="rounded-md border border-border/60 bg-muted/30 px-2 py-1 text-[10.5px] leading-snug text-muted-foreground"
        >
          {t("nativeSessions.listTruncatedScanBudget", {
            agents: scanBudgetAgents.join(separator),
          })}
        </p>
      )}
    </div>
  );
}

/** Dynamic multi-select popover over every harness reported by the backend. */
function AgentFilterPopover({
  harnesses,
  selectedHarnesses,
  onToggle,
  onClear,
}: {
  harnesses: readonly NativeHarnessDescriptor[];
  selectedHarnesses: readonly string[];
  onToggle: (id: string) => void;
  onClear: () => void;
}) {
  const { t } = useTranslation();
  const available = harnesses.filter(
    (h) => h.status === "available" || h.sessionCount > 0,
  );
  const unavailable = harnesses.filter(
    (h) => h.status !== "available" && h.sessionCount === 0,
  );
  const activeCount = selectedHarnesses.length;

  return (
    <Popover>
      <PopoverTrigger
        render={
          <Button
            type="button"
            variant={activeCount > 0 ? "secondary" : "ghost"}
            size="sm"
            className="h-7 gap-1 px-2 text-[11px] font-medium"
          />
        }
      >
        <IconFilter className="size-3.5 text-muted-foreground" />
        <span>
          {activeCount > 0
            ? t("nativeSessions.filter.agentsSelected", { count: activeCount })
            : t("nativeSessions.filter.agents")}
        </span>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-60 gap-1 p-1.5">
        <button
          type="button"
          onClick={onClear}
          className={cn(
            "flex w-full items-center justify-between rounded-md px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent",
            activeCount === 0 && "bg-accent/60 font-medium",
          )}
        >
          <span>{t("nativeSessions.filter.allAgents")}</span>
          {activeCount === 0 && <IconCheck className="size-3.5" />}
        </button>
        {available.map((harness) => {
          const checked = selectedHarnesses.includes(harness.id);
          return (
            <button
              key={harness.id}
              type="button"
              onClick={() => onToggle(harness.id)}
              className={cn(
                "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent",
                checked && "bg-accent/60 font-medium",
              )}
            >
              <HarnessDot harnessId={harness.id} title={harness.displayName} />
              <span className="min-w-0 flex-1 truncate">
                {harness.displayName}
              </span>
              <span className="font-mono text-[10px] text-muted-foreground">
                {harness.sessionCount}
              </span>
              <span className="flex size-3.5 items-center justify-center">
                {checked && <IconCheck className="size-3.5" />}
              </span>
            </button>
          );
        })}
        {unavailable.length > 0 && (
          <>
            <div className="my-1 border-t border-border" />
            <div className="px-2 py-0.5 text-[10px] font-medium text-muted-foreground">
              {t("nativeSessions.filter.unavailableAgents")}
            </div>
            {unavailable.map((harness) => {
              const reasonKey =
                harness.status === "unsupported_layout" ||
                harness.status === "read_failed"
                  ? harness.status
                  : "not_installed";
              return (
                <div
                  key={harness.id}
                  className="flex items-center gap-2 px-2 py-1 text-[11px] text-muted-foreground/80"
                >
                  <HarnessDot
                    harnessId={harness.id}
                    className="opacity-40"
                    title={harness.displayName}
                  />
                  <span className="min-w-0 flex-1 truncate">
                    {harness.displayName}
                  </span>
                  <span className="text-[10px]">
                    {t(`nativeSessions.unavailable.${reasonKey}`)}
                  </span>
                </div>
              );
            })}
          </>
        )}
      </PopoverContent>
    </Popover>
  );
}

/** Popover listing projects observed across local sessions, sorted by session count. */
function ProjectFilterPopover({
  projects,
  selectedProject,
  onSelect,
}: {
  projects: ReadonlyArray<{ path: string; label: string; count: number }>;
  selectedProject: string | null;
  onSelect: (path: string | null) => void;
}) {
  const { t } = useTranslation();
  const activeLabel =
    selectedProject !== null ? projectLabel(selectedProject) : null;

  return (
    <Popover>
      <PopoverTrigger
        render={
          <Button
            type="button"
            variant={selectedProject !== null ? "secondary" : "ghost"}
            size="sm"
            className="h-7 max-w-[130px] gap-1 px-2 text-[11px] font-medium"
          />
        }
      >
        <IconFolder className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="truncate">
          {activeLabel ?? t("nativeSessions.filter.project")}
        </span>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-64 gap-1 p-1.5">
        <button
          type="button"
          onClick={() => onSelect(null)}
          className={cn(
            "flex w-full items-center justify-between rounded-md px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent",
            selectedProject === null && "bg-accent/60 font-medium",
          )}
        >
          <span>{t("nativeSessions.filter.allProjects")}</span>
          {selectedProject === null && <IconCheck className="size-3.5" />}
        </button>
        <div className="max-h-64 overflow-y-auto">
          {projects.map((project) => {
            const active = selectedProject === project.path;
            return (
              <button
                key={project.path}
                type="button"
                title={project.path}
                onClick={() => onSelect(active ? null : project.path)}
                className={cn(
                  "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent",
                  active && "bg-accent/60 font-medium",
                )}
              >
                <span className="min-w-0 flex-1 truncate">{project.label}</span>
                <span className="font-mono text-[10px] text-muted-foreground">
                  {project.count}
                </span>
              </button>
            );
          })}
        </div>
      </PopoverContent>
    </Popover>
  );
}

/** Compact two-line borderless row inside the virtualized sidebar list. */
function SessionRow({
  session,
  harnessDisplayName,
  selected,
  onSelect,
}: {
  session: NativeSessionSummary;
  harnessDisplayName: string;
  selected: boolean;
  onSelect: () => void;
}) {
  const { t, i18n } = useTranslation();
  const title =
    session.title?.trim() ||
    session.firstPrompt?.trim() ||
    t("nativeSessions.untitled");
  const tokens = totalTokens(session.usage);
  const when = prettyTimestamp(
    session.updatedAt ?? session.createdAt,
    i18n.language,
  );

  return (
    <button
      type="button"
      onClick={onSelect}
      aria-current={selected ? "true" : undefined}
      className={cn(
        "flex h-[54px] w-full flex-col justify-center gap-1 rounded-lg px-2.5 text-left transition-colors",
        selected
          ? "bg-accent text-accent-foreground"
          : "text-sidebar-foreground hover:bg-accent/50",
      )}
    >
      <div className="flex items-center gap-1.5">
        <HarnessDot harnessId={session.harness} title={harnessDisplayName} />
        <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium leading-tight">
          {title}
        </span>
        {when && (
          <span className="shrink-0 text-[10.5px] text-muted-foreground">
            {when}
          </span>
        )}
      </div>
      <div className="flex items-center gap-1.5 pl-3.5 text-[11px] text-muted-foreground">
        {session.origin === "ora" && (
          <span className="shrink-0 rounded bg-muted px-1 py-px text-[9.5px] font-medium text-foreground/75">
            {t("nativeSessions.originOra")}
          </span>
        )}
        <span className="min-w-0 flex-1 truncate" title={session.cwd}>
          {projectLabel(session.cwd)}
        </span>
        {session.subagentCount > 0 && (
          <span
            className="inline-flex shrink-0 items-center gap-0.5 text-[10px]"
            title={t("nativeSessions.subagents", {
              count: session.subagentCount,
            })}
          >
            <IconGitFork className="size-3" />
            {session.subagentCount}
          </span>
        )}
        {tokens > 0 && (
          <span
            className="shrink-0 font-mono text-[10px]"
            title={
              session.statsTruncated
                ? t("nativeSessions.statsLowerBound")
                : undefined
            }
          >
            {session.statsTruncated ? "≥" : ""}
            {compactTokens(tokens)}
          </span>
        )}
      </div>
    </button>
  );
}

/**
 * Virtualized sidebar list for all native agent sessions, mounted directly inside
 * the workspace sidebar so the main pane stays full-width for reading transcripts.
 */
export function NativeSessionsSidebar() {
  const { t, i18n } = useTranslation();
  const queryClient = useQueryClient();
  const sessionsQuery = useNativeSessions();
  const hasRemoteProjects = useRemoteProjectIds().size > 0;
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const selectedKey = useNativeSessionsStore((s) => s.selectedKey);
  const setSelectedKey = useNativeSessionsStore((s) => s.setSelectedKey);
  const selectedHarnesses = useNativeSessionsStore((s) => s.selectedHarnesses);
  const toggleHarness = useNativeSessionsStore((s) => s.toggleHarness);
  const clearHarnesses = useNativeSessionsStore((s) => s.clearHarnesses);
  const selectedProject = useNativeSessionsStore((s) => s.selectedProject);
  const setSelectedProject = useNativeSessionsStore(
    (s) => s.setSelectedProject,
  );
  const searchQuery = useNativeSessionsStore((s) => s.searchQuery);
  const setSearchQuery = useNativeSessionsStore((s) => s.setSearchQuery);
  const showEmpty = useNativeSessionsStore((s) => s.showEmpty);
  const setShowEmpty = useNativeSessionsStore((s) => s.setShowEmpty);
  const resetFilters = useNativeSessionsStore((s) => s.resetFilters);

  const allSessions = useMemo(
    () => sessionsQuery.data?.sessions ?? [],
    [sessionsQuery.data],
  );
  const harnesses = useMemo(
    () => sessionsQuery.data?.harnesses ?? [],
    [sessionsQuery.data],
  );
  const harnessNames = useMemo(
    () => new Map(harnesses.map((h) => [h.id, h.displayName])),
    [harnesses],
  );

  const hiddenEmptyCount = useMemo(
    () =>
      allSessions.filter(
        (s) =>
          s.messageCount === 0 && !s.firstPrompt && totalTokens(s.usage) === 0,
      ).length,
    [allSessions],
  );

  const projects = useMemo(() => {
    const counts = new Map<string, number>();
    for (const session of allSessions) {
      if (!showEmpty && session.messageCount === 0 && !session.firstPrompt) {
        continue;
      }
      const norm = normalizePath(session.cwd);
      if (!norm) continue;
      counts.set(norm, (counts.get(norm) ?? 0) + 1);
    }
    return [...counts.entries()]
      .map(([path, count]) => ({ path, label: projectLabel(path), count }))
      .sort((a, b) => b.count - a.count);
  }, [allSessions, showEmpty]);

  const needle = searchQuery.trim().toLowerCase();
  const filtered = useMemo(() => {
    return allSessions.filter((session) => {
      if (
        !showEmpty &&
        session.messageCount === 0 &&
        !session.firstPrompt &&
        totalTokens(session.usage) === 0
      ) {
        return false;
      }
      if (
        selectedHarnesses.length > 0 &&
        !selectedHarnesses.includes(session.harness)
      ) {
        return false;
      }
      if (
        selectedProject !== null &&
        normalizePath(session.cwd) !== selectedProject
      ) {
        return false;
      }
      if (!needle) return true;
      return (
        (session.title ?? "").toLowerCase().includes(needle) ||
        (session.firstPrompt ?? "").toLowerCase().includes(needle) ||
        session.cwd.toLowerCase().includes(needle) ||
        session.nativeSessionId.toLowerCase().includes(needle)
      );
    });
  }, [allSessions, showEmpty, selectedHarnesses, selectedProject, needle]);

  const rows = useMemo<VirtualRow[]>(() => {
    const groups = new Map<TimeBucket, NativeSessionSummary[]>();
    const now = new Date();
    for (const session of filtered) {
      const bucket = timeBucket(session.updatedAt ?? session.createdAt, now);
      const bucketList = groups.get(bucket);
      if (bucketList) bucketList.push(session);
      else groups.set(bucket, [session]);
    }
    const flat: VirtualRow[] = [];
    for (const bucket of BUCKET_ORDER) {
      const items = groups.get(bucket);
      if (!items || items.length === 0) continue;
      flat.push({ kind: "header", bucket });
      for (const session of items) {
        flat.push({ kind: "session", session });
      }
    }
    return flat;
  }, [filtered]);

  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: (index) => (rows[index]?.kind === "header" ? 28 : 56),
    overscan: 10,
    // Allows headless test environments without layout geometry to still mount initial rows.
    initialRect: { width: 300, height: 640 },
  });

  const hasActiveFilters =
    selectedHarnesses.length > 0 ||
    selectedProject !== null ||
    needle.length > 0;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-col gap-1.5 px-2.5 pb-2">
        <div className="flex items-center gap-1">
          <div className="relative min-w-0 flex-1">
            <IconSearch className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={searchQuery}
              onChange={(event) => setSearchQuery(event.target.value)}
              placeholder={t("nativeSessions.search")}
              aria-label={t("nativeSessions.search")}
              className="h-8 bg-background/70 pl-8 pr-7 text-xs"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label={t("sidebar.clearSearch")}
                className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
              >
                <IconX className="size-3.5" />
              </button>
            )}
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="size-8 shrink-0"
            aria-label={t("nativeSessions.refresh")}
            title={t("nativeSessions.refresh")}
            disabled={sessionsQuery.isFetching}
            onClick={() =>
              // Refreshing invalidates the list, resets transcripts to page 1 so stale
              // offsets are never replayed, and clears cached resume commands across shells.
              refreshNativeSessions(queryClient)
            }
          >
            <IconRefresh
              className={cn(
                "size-3.5",
                sessionsQuery.isFetching && "animate-spin",
              )}
            />
          </Button>
        </div>

        <div className="flex items-center gap-1">
          <AgentFilterPopover
            harnesses={harnesses}
            selectedHarnesses={selectedHarnesses}
            onToggle={toggleHarness}
            onClear={clearHarnesses}
          />
          <ProjectFilterPopover
            projects={projects}
            selectedProject={selectedProject}
            onSelect={setSelectedProject}
          />
          <div className="flex-1" />
          <Popover>
            <PopoverTrigger
              render={
                <Button
                  type="button"
                  variant={showEmpty ? "secondary" : "ghost"}
                  size="icon"
                  className="size-7 shrink-0"
                  aria-label={t("nativeSessions.filter.more")}
                  title={t("nativeSessions.filter.more")}
                />
              }
            >
              <IconAdjustmentsHorizontal className="size-3.5 text-muted-foreground" />
            </PopoverTrigger>
            <PopoverContent align="end" className="w-56 gap-2 p-2.5">
              <label className="flex cursor-pointer items-center justify-between gap-2 text-xs">
                <span>{t("nativeSessions.filter.showEmpty")}</span>
                <Switch checked={showEmpty} onCheckedChange={setShowEmpty} />
              </label>
              {!showEmpty && hiddenEmptyCount > 0 && (
                <p className="text-[11px] text-muted-foreground">
                  {t("nativeSessions.filter.hiddenEmpty", {
                    count: hiddenEmptyCount,
                  })}
                </p>
              )}
            </PopoverContent>
          </Popover>
        </div>

        <div className="flex items-center justify-between px-0.5 text-[10.5px] text-muted-foreground">
          <span>{t("nativeSessions.count", { count: filtered.length })}</span>
          {hasActiveFilters && (
            <button
              type="button"
              onClick={resetFilters}
              className="text-foreground/80 underline-offset-2 hover:underline"
            >
              {t("nativeSessions.filter.clear")}
            </button>
          )}
        </div>

        {hasRemoteProjects && (
          <p className="px-1 text-[10.5px] leading-snug text-muted-foreground">
            {t("nativeSessions.thisComputerOnly")}
          </p>
        )}
        <SidebarStatusNotices harnesses={harnesses} locale={i18n.language} />
      </div>

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
        {sessionsQuery.isPending && (
          <div className="flex items-center justify-center gap-2 py-8 text-xs text-muted-foreground">
            <Spinner className="size-3.5" />
            {t("nativeSessions.loading")}
          </div>
        )}
        {sessionsQuery.error && (
          <p data-selectable className="px-2 py-3 text-xs text-destructive">
            {t("nativeSessions.loadFailed", {
              reason: localizeContractError(sessionsQuery.error, t),
            })}
          </p>
        )}
        {!sessionsQuery.isPending &&
          !sessionsQuery.error &&
          rows.length === 0 && (
            <p className="px-2 py-8 text-center text-xs text-muted-foreground">
              {hasActiveFilters
                ? t("nativeSessions.emptyFiltered")
                : t("nativeSessions.empty")}
            </p>
          )}
        {rows.length > 0 && (
          <div
            style={{
              height: `${virtualizer.getTotalSize()}px`,
              position: "relative",
              width: "100%",
            }}
          >
            {virtualizer.getVirtualItems().map((item) => {
              const row = rows[item.index];
              if (!row) return null;
              return (
                <div
                  key={
                    row.kind === "header"
                      ? `header:${row.bucket}`
                      : nativeSessionKey(row.session)
                  }
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    transform: `translateY(${item.start}px)`,
                  }}
                >
                  {row.kind === "header" ? (
                    <div className="px-2.5 pt-2 pb-1 text-[10.5px] font-medium text-muted-foreground">
                      {t(`nativeSessions.bucket.${row.bucket}`)}
                    </div>
                  ) : (
                    <SessionRow
                      session={row.session}
                      harnessDisplayName={
                        harnessNames.get(row.session.harness) ??
                        row.session.harness
                      }
                      selected={nativeSessionKey(row.session) === selectedKey}
                      onSelect={() =>
                        setSelectedKey(nativeSessionKey(row.session))
                      }
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
