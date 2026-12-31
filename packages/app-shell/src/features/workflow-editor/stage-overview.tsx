import { useState, useEffect, useId, type ReactNode } from "react";
import {
  Background,
  BaseEdge,
  type EdgeProps,
  Controls,
  useReactFlow,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  ReactFlowProvider,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { useTranslation } from "react-i18next";
import { stageColor } from "./workflow-stages";
import { branchName } from "./stage-overview-layout";
import type { StageFold, Overview } from "./use-stage-fold";
type CardData = {
  title: string;
  color: string;
  frame: boolean;
  summary: boolean;
  sub: string;
  action: () => void;
  status?: ReactNode;
  selected: boolean;
  focus: boolean;
};
type CardNode = Node<CardData, "stageCard">;
function Card({ data }: NodeProps<CardNode>) {
  const description = useId();
  const { title, color, frame, summary, sub, action, status, selected, focus } =
    data;
  const tint = "color-mix(in oklab, " + color + " 19%, var(--wf-surface-card))";
  return (
    <div
      className="relative h-full w-full rounded-xl border-2 text-foreground shadow-sm"
      style={{
        pointerEvents: "auto",
        borderColor: color,
        background: frame ? "var(--wf-surface-inset)" : tint,
        boxShadow: summary
          ? "0 5px 0 -1px " + color + ",0 10px 0 -2px " + tint
          : selected
            ? "0 0 0 3px var(--wf-accent)"
            : undefined,
      }}
    >
      <Handle type="target" position={Position.Left} isConnectable={false} />
      <button
        type="button"
        className="nodrag nopan flex w-full cursor-pointer flex-col gap-1 rounded-lg p-3 text-left hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring"
        title={title}
        onClick={action}
        style={
          !frame && !status
            ? { height: "100%", justifyContent: "center" }
            : undefined
        }
        aria-describedby={status ? description : undefined}
        autoFocus={focus}
        aria-expanded={summary ? false : undefined}
      >
        <span className="flex w-full items-center gap-2">
          <span
            className="size-3 shrink-0 rounded-full"
            style={{ background: color }}
          />
          <strong className="truncate text-[15px]">{title}</strong>
          {summary && (
            <span aria-hidden className="ml-auto">
              ▸
            </span>
          )}
        </span>
        <span className="w-full truncate text-xs text-muted-foreground">
          {sub}
        </span>
      </button>
      {status && (
        <div
          id={description}
          className={
            "nodrag nopan nowheel flex flex-wrap gap-1 overflow-auto px-2 text-xs " +
            (frame ? "max-h-12" : "max-h-20")
          }
        >
          {status}
        </div>
      )}
      <Handle type="source" position={Position.Right} isConnectable={false} />
    </div>
  );
}
const types = { stageCard: Card };
type OverviewEdge = Edge<{ text: string; rail?: number }>;
function ExitEdge({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  markerEnd,
  style,
  label,
  labelStyle,
  labelBgStyle,
  data,
}: EdgeProps<OverviewEdge>) {
  const rail = data!.rail!;
  const x = sourceX + 28;
  const end = targetX - 26;
  const d = rail > sourceY ? 1 : -1;
  const t = targetY > rail ? 1 : -1;
  const radius = Math.min(
    9,
    Math.abs(rail - sourceY) / 2,
    Math.abs(targetY - rail) / 2,
  );
  const path = [
    "M",
    sourceX,
    sourceY,
    "H",
    x - radius,
    "Q",
    x,
    sourceY,
    x,
    sourceY + d * radius,
    "V",
    rail - d * radius,
    "Q",
    x,
    rail,
    x + radius,
    rail,
    "H",
    end - radius,
    "Q",
    end,
    rail,
    end,
    rail + t * radius,
    "V",
    targetY - t * radius,
    "Q",
    end,
    targetY,
    end + radius,
    targetY,
    "H",
    targetX,
  ].join(" ");
  return (
    <BaseEdge
      id={id}
      path={path}
      markerEnd={markerEnd}
      style={style}
      label={label}
      labelStyle={labelStyle}
      labelBgStyle={labelBgStyle}
      labelX={x}
      labelY={(sourceY + rail) / 2}
    />
  );
}
const edgeTypes = { stageExit: ExitEdge };

function Locate({
  ids,
  complete,
}: {
  ids: readonly string[];
  complete?: () => void;
}) {
  const { fitView } = useReactFlow();
  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      void fitView({
        nodes: ids.map((id) => ({ id })),
        maxZoom: 1,
        padding: 0.2,
      });
      complete?.();
    });
    return () => cancelAnimationFrame(frame);
  }, [ids, complete, fitView]);
  return null;
}

/** An independent, read-only store. Never attach the editor's change handlers
 * or its serialization ref to this disposable view. */
export function StageOverview({
  view,
  fold,
  children,
  onSelect,
  status,
  unused,
  locate,
  onLocated,
  editor = false,
  fitKey = 0,
  reserve = false,
}: {
  locate?: readonly string[];
  onLocated?: () => void;
  view: Overview;
  fold: StageFold;
  children: ReactNode;
  onSelect: (id: string) => void;
  status?: (ids: string[], stage?: string) => ReactNode;
  unused?: ReadonlySet<string>;
  editor?: boolean;
  fitKey?: number;
  reserve?: boolean;
}) {
  const { t } = useTranslation();
  const [selectedLink, setSelectedLink] = useState<{
    source: string;
    target: string;
  }>();
  const { expanded, origin, closed } =
    fold.mode.kind === "overview"
      ? fold.mode
      : { expanded: undefined, origin: undefined, closed: undefined };
  const returnTarget = closed
    ? (view.boxes.find(
        (box) =>
          box.stageId === closed &&
          origin !== undefined &&
          box.members.includes(origin),
      ) ??
      view.boxes.find((box) => box.stageId === closed) ??
      view.owners.get(
        [...view.stageById].find(([, stage]) => stage === closed)?.[0] ?? "",
      ))
    : undefined;
  const cards: CardNode[] = view.boxes.map((box) => {
    const node = view.nodes.get(box.id)!;
    const stageId = box.stageId ?? view.stageById.get(box.id);
    const index = view.layout.stages.findIndex((s) => s.id === stageId);
    const stage = view.layout.stages[index];
    const count = box.members.filter((id) => unused?.has(id)).length;
    const label = stage ? index + 1 + " · " + stage.name : "";
    const title = box.stageId
      ? label + (box.part ? " · " + box.part : "")
      : node.data.title;
    const sub = box.stageId
      ? t("settings.workflow.foldCount", { count: box.members.length }) +
        (count ? " · " + t("settings.workflow.foldUnused", { count }) : "")
      : label || node.data.kind;
    return {
      id: box.id,
      type: "stageCard",
      position: { x: box.x, y: box.y },
      width: box.width,
      height: box.height,
      zIndex: box.frame ? 0 : 2,
      data: {
        title,
        sub,
        frame: box.frame,
        summary: !!box.stageId,
        selected: !box.stageId && !!node.selected,
        focus: box === returnTarget,
        color: stage ? stageColor(stage.color) : "var(--wf-border-subtle)",
        action: () => {
          if (box.stageId) {
            fold.change({
              kind: "overview",
              expanded: box.stageId,
              origin: box.id,
            });
          } else onSelect(box.id);
        },
        status: status?.(box.members, stageId),
      },
    };
  });
  const edges = view.links.map<OverviewEdge>(
    ({ source, target, originals, rail }, i) => {
      const labels = originals.map((e) =>
        branchName(view.nodes.get(e.source)!.data, e),
      );
      const text = originals
        .map((e, index) => {
          const from = view.nodes.get(e.source)!.data;
          return [
            from.title + " (" + e.source + ")",
            labels[index],
            e.sourceHandle && e.sourceHandle !== labels[index]
              ? "(" + e.sourceHandle + ")"
              : undefined,
            "→",
            view.nodes.get(e.target)!.data.title + " (" + e.target + ")",
            e.targetHandle,
          ]
            .filter(Boolean)
            .join(" ");
        })
        .join("\n");
      return {
        id: String(i),
        zIndex: 1,
        source,
        target,
        type: rail === undefined ? "smoothstep" : "stageExit",
        markerEnd: { type: MarkerType.ArrowClosed },
        label:
          originals.length > 1
            ? [
                new Set(labels).size === 1 ? labels[0] : undefined,
                "× " + originals.length,
              ]
                .filter(Boolean)
                .join(" ")
            : labels[0],
        ariaLabel: text,
        domAttributes: {
          onKeyDown: (event) => {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              setSelectedLink({ source, target });
            }
          },
        },
        data: { text, rail },
        style: {
          pointerEvents: "auto",
          cursor: "pointer",
          stroke: "var(--muted-foreground)",
          strokeWidth: 2,
        },
        labelStyle: { fill: "var(--foreground)" },
        labelBgStyle: { fill: "var(--wf-surface-floating)" },
      };
    },
  );
  const detail = edges.find(
    (e) =>
      e.source === selectedLink?.source && e.target === selectedLink?.target,
  )?.data?.text;
  return (
    <div
      className="absolute inset-0 z-30 bg-[var(--wf-surface-canvas)]"
      data-stage-overview=""
    >
      <ReactFlowProvider key={JSON.stringify([expanded, fitKey])}>
        <ReactFlow
          nodes={cards}
          edges={edges}
          nodeTypes={types}
          edgeTypes={edgeTypes}
          style={
            {
              "--xy-controls-button-background-color":
                "var(--wf-surface-floating)",
              "--xy-controls-button-background-color-hover": "var(--muted)",
              "--xy-controls-button-color": "var(--foreground)",
              "--xy-controls-button-color-hover": "var(--foreground)",
              "--xy-controls-button-border-color": "var(--wf-border-subtle)",
            } as React.CSSProperties
          }
          defaultViewport={fold.saved()}
          fitView={!fold.saved()}
          fitViewOptions={{ padding: 0.22, maxZoom: 1 }}
          onMoveEnd={(_, v) => fold.remember(v)}
          onEdgeClick={(_, edge) =>
            setSelectedLink({ source: edge.source, target: edge.target })
          }
          onPaneClick={() => setSelectedLink(undefined)}
          nodesDraggable={false}
          nodesConnectable={false}
          edgesReconnectable={false}
          elementsSelectable={false}
          deleteKeyCode={null}
          minZoom={0.04}
          maxZoom={2}
          proOptions={{ hideAttribution: true }}
        >
          {locate && <Locate ids={locate} complete={onLocated} />}
          <Background />
          <Controls showInteractive={false} />
          {editor && (
            <MiniMap
              bgColor="var(--wf-surface-floating)"
              maskColor="color-mix(in oklab, var(--muted-foreground) 24%, transparent)"
              className="overflow-hidden rounded-lg border border-[var(--wf-border-subtle)]"
              pannable
              zoomable
              nodeColor={(node) => String(node.data.color)}
            />
          )}
        </ReactFlow>
        <div
          className={
            "pointer-events-none absolute inset-x-3 top-3 z-40 " +
            (reserve ? "pr-44" : "")
          }
        >
          {children}
        </div>
      </ReactFlowProvider>
      {detail && (
        <button
          type="button"
          onClick={() => setSelectedLink(undefined)}
          className="absolute bottom-12 left-14 z-40 max-h-48 max-w-[75%] overflow-auto whitespace-pre-wrap rounded-lg border bg-popover p-3 text-left text-xs text-popover-foreground shadow-lg"
        >
          {detail} ×
        </button>
      )}
      {editor && (
        <p className="pointer-events-none absolute bottom-2 left-14 max-w-[55%] rounded bg-background/90 px-2 py-1 text-xs text-muted-foreground">
          {t("settings.workflow.foldHint")}
        </p>
      )}
    </div>
  );
}
