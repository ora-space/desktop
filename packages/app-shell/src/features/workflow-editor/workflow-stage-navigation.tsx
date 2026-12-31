import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useReactFlow } from "@xyflow/react";
import { useTranslation } from "react-i18next";
import { IconChevronDown, IconChevronRight } from "@tabler/icons-react";
import { Popover, PopoverContent, PopoverTrigger, cn } from "@ora/ui";
import { readStages, stageColor } from "./workflow-stages";
import { StageDot } from "./workflow-stage-controls";

import { type Mark, StageContext, useStageMap } from "./workflow-stage-context";
export function StageProvider({
  raw,
  nodes,
  fold,
  children,
}: {
  fold?: import("./use-stage-fold").StageFold;
  raw: unknown;
  nodes: readonly { id: string }[];
  children: ReactNode;
}) {
  const [focus, setFocus] = useState<string>();
  const { layout, marks } = useMemo(() => {
    const { layout } = readStages(raw, nodes);
    const index = new Map(
      layout.stages.map((stage, i) => [stage.id, { stage, index: i + 1 }]),
    );
    const marks = new Map<string, Mark>();
    for (const [node, id] of Object.entries(layout.byNode))
      marks.set(node, index.get(id)!);
    return { layout, marks };
  }, [raw, nodes]);
  const active = layout.stages.some((s) => s.id === focus) ? focus : undefined;
  return (
    <StageContext.Provider
      value={{ marks, layout, active, select: setFocus, fold }}
    >
      {children}
    </StageContext.Provider>
  );
}

export function StageBadge({
  id,
  inline = false,
}: {
  id: string;
  inline?: boolean;
}) {
  const ctx = useStageMap();
  const mark = ctx?.marks.get(id);
  if (!mark) return null;
  const title = mark.index + " · " + mark.stage.name;
  const color = stageColor(mark.stage.color);
  const isActive = ctx?.active === mark.stage.id;
  return (
    <span
      title={title}
      className={cn(
        !inline && "absolute -top-6 left-0 z-10",
        "inline-flex h-5 max-w-full items-center gap-1.5 rounded-full border bg-[var(--wf-surface-floating)] px-2 text-[11px] leading-normal font-medium shadow-xs",
      )}
      style={{
        borderColor: color,
        boxShadow: isActive ? `0 0 0 2px ${color}` : undefined,
      }}
    >
      <StageDot stage={mark.stage} />
      <span className="tabular-nums">{mark.index}</span>
      <span className="truncate">{mark.stage.name}</span>
    </span>
  );
}

export function StageNavigation({
  summary,
  details,
  focusableIds,
}: {
  focusableIds?: ReadonlySet<string>;
  summary?: (id: string) => ReactNode;
  details?: (id: string) => ReactNode;
}) {
  const { t } = useTranslation();
  const { fitView } = useReactFlow();
  const ctx = useStageMap();
  const [collapsed, setCollapsed] = useState(false);
  const pendingFit = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (pendingFit.current !== null) cancelAnimationFrame(pendingFit.current);
    },
    [],
  );
  if (!ctx?.layout.stages.length) return null;
  const { layout, active, select, fold } = ctx;
  const overview = fold?.mode.kind === "overview";
  const chosen = fold?.mode.kind === "overview" ? fold.mode.expanded : active;
  function focus(id?: string) {
    if (fold?.mode.kind === "overview") {
      fold.change({
        kind: "overview",
        ...(id && id !== chosen
          ? { expanded: id }
          : { closed: chosen, origin: fold.mode.origin }),
      });
      return;
    }
    const next = id === active ? undefined : id;
    select(next);
    const nodes = Object.entries(layout.byNode)
      .filter(
        ([key, s]) => s === next && (!focusableIds || focusableIds.has(key)),
      )
      .map(([id]) => ({ id }));
    if (pendingFit.current !== null) cancelAnimationFrame(pendingFit.current);
    if (next && !nodes.length) return;
    // Allow the canvas to apply the temporary iteration expansion before fitting.
    pendingFit.current = requestAnimationFrame(() => {
      pendingFit.current = null;
      void fitView({
        nodes: next ? nodes : undefined,
        padding: 0.25,
        duration: 200,
        maxZoom: 1,
      });
    });
  }
  return (
    <nav
      aria-label={t("settings.workflow.stageNav")}
      className="pointer-events-auto flex w-fit min-w-0 max-w-[min(100%,56rem)] items-center gap-1 overflow-x-auto [scrollbar-color:var(--muted-foreground)_transparent] [scrollbar-width:thin] dark:scheme-dark rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 text-[12px] shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
    >
      <button
        type="button"
        aria-expanded={!collapsed}
        aria-label={t("settings.workflow.stageNav")}
        className="flex h-7 shrink-0 items-center gap-1 whitespace-nowrap rounded-[var(--wf-radius-control)] px-2 font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--wf-accent)]"
        onClick={() => setCollapsed(!collapsed)}
      >
        {collapsed ? (
          <IconChevronRight className="size-3.5 shrink-0" aria-hidden="true" />
        ) : (
          <IconChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
        )}
        {t("settings.workflow.stageNav")}
      </button>
      {!collapsed && (
        <>
          {fold && (
            <button
              type="button"
              className="h-7 shrink-0 rounded px-2 font-medium text-foreground hover:bg-muted"
              onClick={() => {
                select();
                fold.change(overview ? { kind: "all" } : { kind: "overview" });
              }}
            >
              {t(
                overview
                  ? "settings.workflow.unfoldAll"
                  : "settings.workflow.foldAll",
              )}
            </button>
          )}
          {overview && chosen && (
            <button
              type="button"
              className="shrink-0 rounded px-2 hover:bg-muted"
              onClick={() => focus()}
            >
              {t("settings.workflow.foldAll")}
            </button>
          )}
          {!overview && (
            <button
              type="button"
              className="h-7 shrink-0 rounded-[var(--wf-radius-control)] px-2 font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--wf-accent)] aria-pressed:bg-[var(--wf-accent-soft)] aria-pressed:text-foreground"
              aria-pressed={!active}
              onClick={() => focus()}
            >
              {t("settings.workflow.stageAll")}
            </button>
          )}
          {layout.stages.map((s, i) => {
            const stageButton = (
              <button
                type="button"
                title={s.name}
                className="flex h-7 max-w-48 items-center gap-1.5 rounded-[var(--wf-radius-control)] px-2 font-medium transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--wf-accent)] aria-pressed:bg-[var(--wf-accent-soft)] aria-pressed:text-foreground aria-pressed:ring-1 aria-pressed:ring-[color:var(--wf-accent)]/40"
                autoFocus={overview && chosen === s.id}
                aria-pressed={chosen === s.id}
                onClick={() => focus(s.id)}
              >
                <StageDot stage={s} />
                <span className="tabular-nums">{i + 1}</span>
                <span className="truncate">{s.name}</span>
                {summary?.(s.id)}
              </button>
            );
            return (
              <div key={s.id} className="flex shrink-0 items-center gap-1">
                {stageButton}
                {details && (
                  <Popover>
                    <PopoverTrigger
                      render={
                        <button
                          type="button"
                          className="rounded px-1 hover:bg-muted"
                          title={t("settings.workflow.foldDetails")}
                          aria-label={
                            t("settings.workflow.foldDetails") + " · " + s.name
                          }
                        >
                          •••
                        </button>
                      }
                    />
                    <PopoverContent
                      aria-label={s.name}
                      align="start"
                      className="max-h-80 w-[min(30rem,calc(100vw-2rem))] overflow-auto rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] p-2 shadow-[var(--wf-shadow-floating)]"
                    >
                      {details(s.id)}
                    </PopoverContent>
                  </Popover>
                )}
              </div>
            );
          })}
        </>
      )}
    </nav>
  );
}
