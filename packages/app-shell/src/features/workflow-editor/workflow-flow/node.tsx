import { StageBadge } from "../workflow-stage-navigation";
import { useStageSurfaceColor } from "../workflow-stage-context";
import { Fragment, memo, useEffect, useState } from "react";
import {
  Handle,
  Position,
  useReactFlow,
  useUpdateNodeInternals,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { useTranslation } from "react-i18next";
import { IconTrash } from "@tabler/icons-react";
import { cn } from "@ora/ui";
import {
  createMockWorkflowCapabilities,
  createMockWorkflowNodeType,
  isWorkflowConditionComparisonComplete,
  resolveConditionCases,
  WORKFLOW_NODE_ANCHOR_Y,
  WORKFLOW_NODE_WIDTH,
  type WorkflowNodeData,
} from "@ora/workflow-mock";
import {
  AgentExecutionModeMark,
  WorkflowNodeCardShell,
  useWorkflowNodeUnused,
  WorkflowUnusedBadge,
} from "../../workflow-node-chrome";
import { useWorkflowConnectionState } from "./use-connection-state";
import { WorkflowNodeParameterSummary } from "./node-parameter-summary";
import { IterationInsertMenu } from "./iteration-actions";
import { useWorkflowIterationActions } from "./iteration-actions-context";
import { IterationNodeFrame } from "./iteration-node";
import { LoopNodeFrame } from "./loop-node";
import type { WorkflowContainerInsertion } from "../workflow-container-insertion";

const CONDITION_NODE_WIDTH = 320;
const CONDITION_FIRST_HANDLE_Y = 82;
const CONDITION_EMPTY_CASE_HEIGHT = 32;
const CONDITION_RULE_HEIGHT = 46;
const CONDITION_UNSET_RULE_HEIGHT = 30;
const CONDITION_LOGIC_CONNECTOR_HEIGHT = 20;

/** Renders one workflow card with left/right handles styled for the definition editor. */
export const WorkflowFlowNodeView = memo(function WorkflowFlowNodeView({
  id,
  data,
  deletable,
  selected,
  draggable,
  width,
  height,
  parentId,
  positionAbsoluteX,
  positionAbsoluteY,
}: NodeProps<Node<WorkflowNodeData, "workflow">>) {
  const { i18n, t } = useTranslation();
  const unused = useWorkflowNodeUnused(id);
  const stageSurfaceColor = useStageSurfaceColor(id);
  const { deleteElements } = useReactFlow<Node<WorkflowNodeData, "workflow">>();
  const {
    connectionCandidateEndpoint,
    connectionCandidateNodeId,
    connectionCandidateHandleId,
  } = useWorkflowConnectionState();
  const locale =
    i18n.resolvedLanguage === "en-US" ? ("en-US" as const) : ("zh-CN" as const);
  const nodeKindLabel = createMockWorkflowNodeType(data.kind, locale).label;
  const isConnectionCandidate = connectionCandidateNodeId === id;
  const isInputCandidate =
    isConnectionCandidate && connectionCandidateEndpoint === "target";
  // When the candidate provides the source end, only the output port closest to
  // the pointer is a candidate, so a condition card highlights, previews and
  // commits one branch instead of every port while committing none.
  const isOutputCandidate =
    isConnectionCandidate && connectionCandidateEndpoint === "source";
  const isCandidateOutputHandle = (handleId?: string): boolean =>
    isOutputCandidate &&
    (connectionCandidateHandleId ?? null) === (handleId ?? null);
  const conditionCases =
    data.kind === "condition" ? resolveConditionCases(data) : [];
  const iterationActions = useWorkflowIterationActions();
  const failureRoute = data.failureStrategy === "failBranch";
  const updateNodeInternals = useUpdateNodeInternals();
  useEffect(() => {
    if (data.kind === "agent" || data.kind === "script") {
      updateNodeInternals(id);
    }
  }, [data.kind, failureRoute, id, updateNodeInternals]);

  if (data.kind === "iteration") {
    return (
      <>
        <StageBadge id={id} />
        <IterationNodeFrame
          id={id}
          data={data}
          selected={selected}
          deletable={deletable}
          isInputCandidate={isInputCandidate}
          isOutputCandidate={isOutputCandidate}
          positionAbsoluteX={positionAbsoluteX}
          positionAbsoluteY={positionAbsoluteY}
          nodeKindLabel={nodeKindLabel}
          stageSurfaceColor={stageSurfaceColor}
        />
      </>
    );
  }

  if (data.kind === "loop") {
    return (
      <>
        <StageBadge id={id} />
        <LoopNodeFrame
          id={id}
          data={data}
          selected={selected}
          deletable={deletable}
          draggable={draggable}
          width={width}
          height={height}
          isInputCandidate={isInputCandidate}
          isOutputCandidate={isOutputCandidate}
          positionAbsoluteX={positionAbsoluteX}
          positionAbsoluteY={positionAbsoluteY}
          nodeKindLabel={nodeKindLabel}
          stageSurfaceColor={stageSurfaceColor}
        />
      </>
    );
  }

  return (
    <>
      <StageBadge id={id} />
      {selected && deletable && (
        <div className="nodrag nopan absolute -top-9 right-0 z-20 flex items-center gap-0.5 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)] p-0.5 shadow-[var(--wf-shadow-floating)]">
          <button
            type="button"
            className="flex size-7 shrink-0 items-center justify-center rounded-[var(--wf-radius-chip)] text-muted-foreground outline-none transition-colors hover:bg-destructive/10 hover:text-destructive focus-visible:ring-2 focus-visible:ring-[color:var(--wf-accent)]"
            aria-label={t("settings.workflow.deleteNamed", {
              name: data.title,
            })}
            title={t("settings.workflow.deleteNamed", {
              name: data.title,
            })}
            onClick={() => {
              void deleteElements({ nodes: [{ id }] });
            }}
          >
            <IconTrash className="size-3.5" />
          </button>
        </div>
      )}
      <WorkflowNodeCardShell
        data-workflow-node=""
        data-workflow-node-id={id}
        data-x={String(Math.round(positionAbsoluteX))}
        data-y={String(Math.round(positionAbsoluteY))}
        kind={data.kind}
        title={data.title}
        description={data.description}
        kindLabel={nodeKindLabel}
        density="editor"
        headerAccessory={unused ? <WorkflowUnusedBadge /> : undefined}
        selected={selected}
        width={
          data.kind === "condition" ? CONDITION_NODE_WIDTH : WORKFLOW_NODE_WIDTH
        }
        titleAccessory={
          data.kind === "agent" ? (
            <AgentExecutionModeMark
              interactive={data.agentConfig?.interactive === true}
            />
          ) : undefined
        }
        ariaLabel={`${t("settings.workflow.nodeSuffix", { type: nodeKindLabel })}: ${data.title}`}
        frameClassName={cn(
          unused && "opacity-60",
          parentId !== undefined && "group/iteration-member",
          isConnectionCandidate &&
            "border-[color:var(--wf-accent)] shadow-[var(--wf-shadow-card-hover)] ring-2 ring-[color:var(--wf-accent-ring)]",
        )}
        stageSurface={
          stageSurfaceColor
            ? {
                color: stageSurfaceColor,
                tone: "editor",
              }
            : undefined
        }
        details={
          data.kind === "condition" ? (
            <ConditionNodeDetails data={data} locale={locale} />
          ) : (
            <WorkflowNodeParameterSummary data={data} />
          )
        }
        detailsClassName={data.kind === "condition" ? "space-y-2" : undefined}
        footer={
          failureRoute ? (
            <span className="ml-auto inline-flex items-center gap-1.5 rounded-[var(--wf-radius-chip)] border border-amber-500/25 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-700 dark:border-amber-400/25 dark:bg-amber-500/15 dark:text-amber-300">
              <span
                className="size-1.5 rounded-full bg-amber-500"
                aria-hidden="true"
              />
              {t("settings.workflow.failurePort")}
            </span>
          ) : undefined
        }
        targetHandle={
          <Handle
            type="target"
            position={Position.Left}
            data-workflow-input={id}
            aria-label={t("settings.workflow.connectTo", { name: data.title })}
            className={cn(
              "workflow-port workflow-port-input !size-2.5 !border-0 !bg-transparent",
              isInputCandidate && "workflow-port-candidate",
            )}
            style={{ top: WORKFLOW_NODE_ANCHOR_Y }}
          />
        }
        sourceHandle={
          data.kind === "loopExit" ? null : data.kind === "condition" ? (
            <>
              {conditionCases.map((conditionCase, index) => (
                <ContainerOutputPort
                  key={conditionCase.id}
                  nodeId={id}
                  handleId={conditionCase.id}
                  top={conditionHandleTop(conditionCases, index)}
                  connectLabel={`${t("settings.workflow.connectFrom", { name: data.title })} · ${conditionCase.id}`}
                  plusLabel={t("settings.workflow.iteration.appendBranch", {
                    branch: conditionCase.id,
                  })}
                  insertion={iterationActions.outputInsertion(
                    id,
                    conditionCase.id,
                  )}
                  isOutputCandidate={isCandidateOutputHandle(conditionCase.id)}
                />
              ))}
              <ContainerOutputPort
                nodeId={id}
                handleId="else"
                top={conditionHandleTop(conditionCases, conditionCases.length)}
                connectLabel={`${t("settings.workflow.connectFrom", { name: data.title })} · else`}
                plusLabel={t("settings.workflow.iteration.appendBranch", {
                  branch: "ELSE",
                })}
                insertion={iterationActions.outputInsertion(id, "else")}
                isOutputCandidate={isCandidateOutputHandle("else")}
              />
            </>
          ) : (
            <>
              <ContainerOutputPort
                nodeId={id}
                top={WORKFLOW_NODE_ANCHOR_Y}
                connectLabel={t("settings.workflow.connectFrom", {
                  name: data.title,
                })}
                plusLabel={t("settings.workflow.iteration.appendOutput", {
                  name: data.title,
                })}
                insertion={
                  parentId !== undefined
                    ? iterationActions.outputInsertion(id)
                    : null
                }
                isOutputCandidate={isCandidateOutputHandle()}
              />
              {failureRoute && (
                <ContainerOutputPort
                  nodeId={id}
                  handleId="fail"
                  top="calc(100% - 19px)"
                  connectLabel={t("settings.workflow.failurePort")}
                  plusLabel={t("settings.workflow.failurePort")}
                  insertion={
                    parentId !== undefined
                      ? iterationActions.outputInsertion(id, "fail")
                      : null
                  }
                  isOutputCandidate={isCandidateOutputHandle("fail")}
                />
              )}
            </>
          )
        }
      />
    </>
  );
});

/** Renders Dify-style IF / ELIF / ELSE rows whose labels align with branch handles. */
function ConditionNodeDetails({
  data,
  locale,
}: {
  data: WorkflowNodeData;
  locale: "zh-CN" | "en-US";
}) {
  const { t } = useTranslation();
  const cases = resolveConditionCases(data);
  const operators = createMockWorkflowCapabilities(locale).conditionOperators;
  return (
    <div className="space-y-2">
      {cases.map((conditionCase, caseIndex) =>
        conditionCase.conditions.length === 0 ? (
          <div
            key={conditionCase.id}
            className="flex h-6 items-center justify-end"
          >
            <span className="rounded-[var(--wf-radius-chip)] border border-amber-500/25 bg-amber-500/12 px-1.5 py-0.5 text-[11px] leading-none font-semibold text-amber-700 dark:border-amber-400/25 dark:bg-amber-500/15 dark:text-amber-300">
              {caseIndex === 0 ? "IF" : "ELIF"}
            </span>
          </div>
        ) : (
          <div key={conditionCase.id} className="space-y-1">
            <div className="flex h-5 items-center justify-between">
              <span className="text-[11px] leading-none font-medium tracking-[0.02em] text-muted-foreground">
                CASE {caseIndex + 1}
              </span>
              <span className="rounded-[var(--wf-radius-chip)] border border-amber-500/25 bg-amber-500/12 px-1.5 py-0.5 text-[11px] leading-none font-semibold text-amber-700 dark:border-amber-400/25 dark:bg-amber-500/15 dark:text-amber-300">
                {caseIndex === 0 ? "IF" : "ELIF"}
              </span>
            </div>
            <div>
              {conditionCase.conditions.map((comparison, comparisonIndex) => (
                <Fragment key={comparisonIndex}>
                  {comparisonIndex > 0 && (
                    <div className="my-0.5 flex h-4 items-center justify-end pr-1">
                      <span className="rounded-[var(--wf-radius-chip)] border border-amber-500/20 bg-amber-500/10 px-1.5 py-px text-[11px] leading-none font-semibold text-amber-700 dark:border-amber-400/25 dark:text-amber-300">
                        {(conditionCase.logic ?? "and").toUpperCase()}
                      </span>
                    </div>
                  )}
                  <div className="min-w-0 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-2.5 py-1.5 text-[11.5px] leading-4">
                    {isWorkflowConditionComparisonComplete(comparison) ? (
                      <>
                        <div className="flex min-w-0 items-center gap-1 font-medium">
                          <span className="truncate text-muted-foreground">
                            {comparison.variableSelector[0]}
                          </span>
                          <span className="text-muted-foreground/60">/</span>
                          <span className="truncate font-mono text-[11px] text-amber-700 dark:text-amber-300">
                            {comparison.variableSelector.slice(1).join(".")}
                          </span>
                        </div>
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span className="shrink-0 font-semibold text-foreground">
                            {operators.find(
                              (operator) =>
                                operator.value === comparison.operator,
                            )?.label ?? comparison.operator}
                          </span>
                          <span className="truncate text-muted-foreground">
                            {conditionValueLabel(comparison.value)}
                          </span>
                        </div>
                      </>
                    ) : (
                      <span className="font-medium text-muted-foreground">
                        {t("settings.workflow.condition.unset")}
                      </span>
                    )}
                  </div>
                </Fragment>
              ))}
            </div>
          </div>
        ),
      )}
      <div className="flex h-6 items-center justify-end">
        <span className="rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] px-1.5 py-0.5 text-[11px] leading-none font-semibold text-muted-foreground">
          ELSE
        </span>
      </div>
    </div>
  );
}

/** One source port paired with its Dify-style append affordance. The plus badge is
 * decorative (pointer-events-none) and centered on the port; clicking the port opens
 * the node picker, while dragging from the port still starts a connection. */
function ContainerOutputPort({
  nodeId,
  handleId,
  top,
  connectLabel,
  plusLabel,
  insertion,
  isOutputCandidate,
}: {
  nodeId: string;
  handleId?: string;
  top: number | string;
  connectLabel: string;
  plusLabel: string;
  insertion: WorkflowContainerInsertion | null;
  isOutputCandidate: boolean;
}) {
  const { readOnly } = useWorkflowIterationActions();
  const [open, setOpen] = useState(false);
  const offersInsert = insertion !== null && !readOnly;
  const [hovered, setHovered] = useState(false);
  const isLoopPort = insertion?.type === "loop-output";
  return (
    <>
      <Handle
        id={handleId}
        type="source"
        position={Position.Right}
        data-workflow-output={nodeId}
        aria-label={connectLabel}
        className={cn(
          "workflow-port workflow-port-output !size-2.5 !border-0 !bg-transparent",
          isOutputCandidate && "workflow-port-candidate",
        )}
        style={{ top }}
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onClick={offersInsert ? () => setOpen((open) => !open) : undefined}
      />
      {insertion !== null && (
        <IterationInsertMenu
          insertion={insertion}
          label={plusLabel}
          side="right"
          open={open}
          onOpenChange={setOpen}
          style={{ top }}
          className={cn(
            "pointer-events-none absolute -right-3 z-10 -translate-y-1/2 opacity-0 transition-opacity duration-150 focus-visible:opacity-100 data-popup-open:opacity-100",
            isLoopPort
              ? hovered && "opacity-100"
              : "group-hover/iteration-member:opacity-100",
          )}
        />
      )}
    </>
  );
}

function conditionHandleTop(
  cases: ReturnType<typeof resolveConditionCases>,
  branchIndex: number,
): number {
  return cases
    .slice(0, branchIndex)
    .reduce(
      (top, conditionCase) =>
        top +
        (conditionCase.conditions.length === 0
          ? CONDITION_EMPTY_CASE_HEIGHT
          : CONDITION_EMPTY_CASE_HEIGHT +
            conditionCase.conditions.reduce(
              (height, comparison) =>
                height +
                (isWorkflowConditionComparisonComplete(comparison)
                  ? CONDITION_RULE_HEIGHT
                  : CONDITION_UNSET_RULE_HEIGHT),
              0,
            ) +
            Math.max(0, conditionCase.conditions.length - 1) *
              CONDITION_LOGIC_CONNECTOR_HEIGHT),
      CONDITION_FIRST_HANDLE_Y,
    );
}

/** Formats a condition comparison value for the compact canvas card. */
function conditionValueLabel(value: unknown): string {
  if (value === undefined || value === null) {
    return "";
  }
  return typeof value === "string" ? value : JSON.stringify(value);
}
