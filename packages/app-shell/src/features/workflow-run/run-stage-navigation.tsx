import {
  IconAlertTriangle,
  IconClockPause,
  IconPlayerPlayFilled,
  IconX,
} from "@tabler/icons-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { GraphWorkflowRun, NodeRunRound } from "@ora/workflow-runtime";
import { StageNavigation } from "../workflow-editor/workflow-stage-navigation";
import { runStatusTone } from "./run-status-style";
import { stageProgress, type ProgressGroup } from "./stage-progress";

const signals = [
  ["awaiting_input", IconClockPause],
  ["task_blocked", IconAlertTriangle],
  ["failed", IconX],
  ["running", IconPlayerPlayFilled],
] as const;

function StageSummary({ groups }: { groups: ProgressGroup[] }) {
  const { t } = useTranslation();
  const statuses = new Set(
    groups.flatMap((group) => group.members.map((member) => member.status)),
  );
  const first = groups[0];
  return (
    <>
      {first?.ratio && (
        <b className="shrink-0 tabular-nums">
          {first.success}/{first.total}
        </b>
      )}
      {signals.map(([status, Icon]) => {
        if (!statuses.has(status)) return null;
        const tone = runStatusTone(status);
        const label = t(tone.labelKey);
        return (
          <span
            key={status}
            role="img"
            aria-label={label}
            title={label}
            className={`inline-flex size-3.5 shrink-0 items-center justify-center rounded-[2px] border ${tone.badge}`}
          >
            <Icon aria-hidden size={11} stroke={2.5} />
          </span>
        );
      })}
    </>
  );
}

export function RunStageNavigation({
  run,
  onFocus,
}: {
  run: GraphWorkflowRun;
  onFocus: (id: string, round?: NodeRunRound) => void;
}) {
  const { t } = useTranslation();
  const groups = useMemo(() => stageProgress(run), [run]);
  const focusableIds = useMemo(
    () => new Set(run.definitionSnapshot.nodes.map((node) => node.id)),
    [run.definitionSnapshot.nodes],
  );
  return (
    <StageNavigation
      focusableIds={focusableIds}
      summary={(id) => <StageSummary groups={groups.get(id) ?? []} />}
      details={(id) =>
        groups.get(id)?.map((g) => {
          const p = g.position;
          const counts = new Map<
            (typeof g.members)[number]["status"],
            typeof g.members
          >();
          for (const member of g.members) {
            const list = counts.get(member.status) ?? [];
            list.push(member);
            counts.set(member.status, list);
          }
          return (
            <div
              key={JSON.stringify([p.owner, p.key])}
              className="flex min-w-0 flex-wrap items-center gap-2 border-b border-border/60 p-2.5 text-xs last:border-0 [&>span]:break-words"
            >
              {p.owner && (
                <span className="font-medium text-foreground">
                  {
                    run.definitionSnapshot.nodes.find((n) => n.id === p.owner)
                      ?.data.title
                  }{" "}
                  · {t("workflowRun.stage." + p.kind)} {p.index ?? "–"}
                </span>
              )}
              {g.ratio && (
                <b className="tabular-nums">
                  {g.success}/{g.total}
                </b>
              )}
              {g.total > 0 && (
                <span className="tabular-nums text-muted-foreground">
                  {t("workflowRun.stage.settled")} {g.settled}
                </span>
              )}
              {g.uncertain && (
                <span className="text-muted-foreground">
                  {t("workflowRun.stage.unknown")}
                </span>
              )}
              {p.terminal && counts.has("idle") && (
                <span className="text-muted-foreground">
                  {t(runStatusTone(p.terminal).labelKey)}
                </span>
              )}
              {[...counts]
                .filter(
                  ([status]) =>
                    status !== "idle" || (!p.terminal && !g.uncertain),
                )
                .map(([status, members]) => {
                  const tone = runStatusTone(
                    status === "skipped" ? "inactive" : status,
                  );
                  const label =
                    status === "skipped"
                      ? t("workflowRun.stage.skipped")
                      : status === "idle"
                        ? t("workflowRun.stage.unstarted")
                        : t(tone.labelKey);
                  return (
                    <span
                      key={status}
                      className="flex w-full flex-wrap items-center gap-1.5"
                    >
                      <span
                        aria-hidden="true"
                        className={"size-2 shrink-0 rounded-[2px] " + tone.dot}
                      />
                      <span className="text-muted-foreground tabular-nums">
                        {label} {members.length}
                      </span>
                      {members.map((m) => (
                        <button
                          type="button"
                          key={m.id}
                          className="max-w-full cursor-pointer truncate rounded-[var(--wf-radius-chip)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-card)] px-2 py-1 text-xs font-medium text-foreground transition-colors hover:border-[color:var(--wf-border-hover)] hover:bg-[var(--wf-surface-inset)]"
                          title={m.title}
                          aria-label={label + " · " + m.title}
                          onClick={() =>
                            onFocus(
                              m.id,
                              p.kind === "round" && p.established
                                ? { kind: "loop", roundId: p.key }
                                : p.kind === "item" && p.index !== undefined
                                  ? { kind: "iteration", iteration: p.index }
                                  : undefined,
                            )
                          }
                        >
                          {m.title}
                        </button>
                      ))}
                    </span>
                  );
                })}
            </div>
          );
        }) ?? <span>{t("workflowRun.stage.empty")}</span>
      }
    />
  );
}
