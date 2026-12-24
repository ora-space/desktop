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
    <div className="pointer-events-none absolute inset-x-3 top-14 z-20 flex">
      <StageNavigation
        summary={(id, expanded) =>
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
                key={p.key}
                className="flex items-center gap-1 border-r pr-2 text-[11px]"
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
                      className="inline-flex items-center gap-1"
                    >
                      <span
                        aria-hidden="true"
                        className={"size-2 " + tone.dot}
                      />
                      {label} {members.length}
                      {expanded &&
                        members.map((m) => (
                          <button
                            type="button"
                            key={m.id}
                            className="max-w-20 truncate rounded border px-1 hover:bg-muted"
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
    </div>
  );
}
