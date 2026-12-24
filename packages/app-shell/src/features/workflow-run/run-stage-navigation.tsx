import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { GraphWorkflowRun, NodeRunRound } from "@ora/workflow-runtime";
import { StageNavigation } from "../workflow-editor/workflow-stage-navigation";
import { runStatusTone } from "./run-status-style";
import { stageProgress } from "./stage-progress";

export function RunStageNavigation({
  run,
  onFocus,
}: {
  run: GraphWorkflowRun;
  onFocus: (id: string, round?: NodeRunRound) => void;
}) {
  const { t } = useTranslation();
  const groups = useMemo(() => stageProgress(run), [run]);
  return (
    <StageNavigation
      summary={(id) => {
        const group = groups.get(id)?.[0];
        return group?.ratio ? (
          <b className="shrink-0 tabular-nums">
            {group.success}/{group.total}
          </b>
        ) : null;
      }}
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
              className="flex min-w-0 flex-wrap items-center gap-2 border-b p-2 text-xs last:border-0 [&>span]:break-words"
            >
              {p.owner && (
                <span>
                  {
                    run.definitionSnapshot.nodes.find((n) => n.id === p.owner)
                      ?.data.title
                  }{" "}
                  · {t("workflowRun.stage." + p.kind)} {p.index ?? "–"}
                </span>
              )}
              {g.ratio && (
                <b>
                  {g.success}/{g.total}
                </b>
              )}
              {g.total > 0 && (
                <span>
                  {t("workflowRun.stage.settled")} {g.settled}
                </span>
              )}
              {g.uncertain && <span>{t("workflowRun.stage.unknown")}</span>}
              {p.terminal && counts.has("idle") && (
                <span>{t(runStatusTone(p.terminal).labelKey)}</span>
              )}
              {[...counts].map(([status, members]) => {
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
                    className="flex w-full flex-wrap items-center gap-1"
                  >
                    <span aria-hidden="true" className={"size-2 " + tone.dot} />
                    {label} {members.length}
                    {members.map((m) => (
                      <button
                        type="button"
                        key={m.id}
                        className="max-w-full truncate rounded border px-2 py-1 hover:bg-muted"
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
