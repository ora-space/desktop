import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useReactFlow } from "@xyflow/react";
import { useTranslation } from "react-i18next";
import { Popover, PopoverContent, PopoverTrigger } from "@ora/ui";
import { readStages, stageColor } from "./workflow-stages";
import { StageDot } from "./workflow-stage-controls";

import { type Mark, StageContext, useStageMap } from "./workflow-stage-context";
export function StageProvider({
  raw,
  nodes,
  children,
}: {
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
    <StageContext.Provider value={{ marks, layout, active, select: setFocus }}>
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
  return (
    <span
      title={title}
      className={
        (inline ? "" : "absolute -top-5 left-1 z-10 ") +
        "inline-flex max-w-full items-center gap-1 rounded-md border bg-background px-1.5 text-[11px] font-medium shadow-sm"
      }
      style={{
        borderColor: stageColor(mark.stage.color),
        outline:
          ctx?.active === mark.stage.id
            ? "2px solid " + stageColor(mark.stage.color)
            : undefined,
      }}
    >
      <StageDot stage={mark.stage} />
      {mark.index}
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
  const { layout, active, select } = ctx;
  function focus(id?: string) {
    const next = !details && id === active ? undefined : id;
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
      className="pointer-events-auto flex min-w-0 max-w-[min(100%,56rem)] items-center gap-1 overflow-x-auto [scrollbar-color:var(--muted-foreground)_transparent] [scrollbar-width:thin] dark:scheme-dark rounded-lg border bg-background/95 p-1 text-xs shadow-sm"
    >
      <button
        type="button"
        aria-expanded={!collapsed}
        aria-label={t("settings.workflow.stageNav")}
        className="shrink-0 whitespace-nowrap px-1"
        onClick={() => setCollapsed(!collapsed)}
      >
        {collapsed ? "▸" : "▾"} {t("settings.workflow.stageNav")}
      </button>
      {!collapsed && (
        <>
          <button
            type="button"
            className="shrink-0 rounded px-2 py-1 hover:bg-muted aria-pressed:bg-muted"
            aria-pressed={!active}
            onClick={() => focus()}
          >
            {t("settings.workflow.stageAll")}
          </button>
          {layout.stages.map((s, i) => {
            const stageButton = (
              <button
                type="button"
                title={s.name}
                className="flex max-w-48 items-center gap-1 rounded px-2 py-1 hover:bg-muted aria-pressed:bg-accent aria-pressed:ring-1"
                aria-pressed={active === s.id}
                onClick={() => focus(s.id)}
              >
                <StageDot stage={s} />
                {i + 1}
                <span className="truncate">{s.name}</span>
                {summary?.(s.id)}
              </button>
            );
            return (
              <div key={s.id} className="flex shrink-0 items-center gap-1">
                {details ? (
                  <Popover>
                    <PopoverTrigger render={stageButton} />
                    <PopoverContent
                      aria-label={s.name}
                      align="start"
                      className="max-h-80 w-[min(30rem,calc(100vw-2rem))] overflow-auto p-2"
                    >
                      {details(s.id)}
                    </PopoverContent>
                  </Popover>
                ) : (
                  stageButton
                )}
              </div>
            );
          })}
        </>
      )}
    </nav>
  );
}
