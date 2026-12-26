import { useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  assignStage,
  removeStage,
  nextStageColor,
  stageColor,
  stageColors,
  type Stage,
} from "./workflow-stages";

import { StageEditContext } from "./workflow-stage-context";
export function StageDot({ stage }: { stage: Stage }) {
  return (
    <span
      aria-hidden="true"
      className="inline-block size-2.5 shrink-0 rounded-full ring-1 ring-foreground/15"
      style={{ backgroundColor: stageColor(stage.color) }}
    />
  );
}

const control =
  "rounded border bg-background px-2 py-1 text-xs hover:bg-muted disabled:opacity-40";
export function StageControls() {
  const context = useContext(StageEditContext);
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [editing, setEditing] = useState<string>();
  const [draftColor, setDraftColor] = useState<string>();
  if (!context) return null;
  const {
    projection: { layout, invalid, warnings },
    ids,
    change,
  } = context;
  const { stages, byNode } = layout;
  if (invalid)
    return (
      <div className="text-xs text-destructive">
        {t("settings.workflow.stageInvalid")} · {warnings.join(", ")}{" "}
        <button type="button" className={control} onClick={() => change()}>
          {t("settings.workflow.stageClear")}
        </button>
      </div>
    );
  const values = new Set(
    ids.map((id) => (Object.hasOwn(byNode, id) ? byNode[id] : "")),
  );
  const current = stages.find((s) => s.id === byNode[ids[0]!]);
  const target = stages.find((s) => s.id === editing);
  const selectedColor = target?.color ?? draftColor ?? nextStageColor(stages);
  const mixed = values.size > 1;
  function start(stage?: Stage) {
    setOpen(true);
    setEditing(stage?.id);
    setDraftColor(undefined);
    setName(stage?.name ?? "");
  }
  function save() {
    const label = name.trim();
    if (!label) return;
    if (target)
      change({
        ...layout,
        stages: stages.map((s) => (s === target ? { ...s, name: label } : s)),
      });
    else {
      const stage = {
        id: crypto.randomUUID(),
        name: label,
        color: selectedColor,
      };
      change(
        assignStage({ ...layout, stages: [...stages, stage] }, ids, stage.id),
      );
    }
    setOpen(false);
  }
  function move(index: number, delta: number) {
    const ordered = [...stages];
    ordered.splice(index + delta, 0, ...ordered.splice(index, 1));
    change({ ...layout, stages: ordered });
  }
  return (
    <div className="mt-2 space-y-2 text-xs">
      <div className="flex items-center gap-2">
        <span className="shrink-0 text-muted-foreground">
          {t("settings.workflow.stage")}
        </span>
        {!mixed && current && <StageDot stage={current} />}
        <select
          aria-label={t("settings.workflow.stage")}
          className="min-w-0 flex-1 truncate rounded border bg-background p-1"
          value={mixed ? "mixed" : current ? "s:" + current.id : ""}
          onChange={(ev) => {
            const v = ev.target.value;
            if (v === "new") start();
            else change(assignStage(layout, ids, v.slice(2)));
          }}
        >
          {mixed && (
            <option disabled value="mixed">
              {t("settings.workflow.stageMixed")}
            </option>
          )}
          <option value="">{t("settings.workflow.stageNone")}</option>
          {stages.map((s, i) => (
            <option key={s.id} value={"s:" + s.id}>
              {i + 1} · {s.name}
            </option>
          ))}
          <option value="new">+ {t("settings.workflow.stageNew")}</option>
        </select>
        <button
          type="button"
          className={control}
          aria-expanded={open}
          onClick={() => (open ? setOpen(false) : start(current))}
        >
          {t("settings.workflow.stageManage")}
        </button>
      </div>
      {ids.length > 1 && (
        <span>{t("settings.workflow.stageCount", { count: ids.length })}</span>
      )}
      {warnings.length > 0 && (
        <p className="break-all text-muted-foreground">
          {t("settings.workflow.stageWarning")} · {warnings.join(", ")}
        </p>
      )}
      {open && (
        <div className="max-h-64 space-y-2 overflow-auto rounded-md border bg-muted/30 p-2">
          <div className="flex gap-1">
            <input
              autoFocus
              className="min-w-0 flex-1 rounded border bg-background px-2"
              aria-label={t("settings.workflow.stageName")}
              placeholder={t("settings.workflow.stageName")}
              value={name}
              onChange={(ev) => setName(ev.target.value)}
              onKeyDown={(ev) => {
                if (ev.key === "Enter" && !ev.nativeEvent.isComposing) {
                  ev.preventDefault();
                  save();
                }
              }}
            />
            <button
              type="button"
              disabled={!name.trim()}
              className={control}
              onClick={save}
            >
              {target
                ? t("settings.workflow.stageEdit")
                : t("settings.workflow.stageNew")}
            </button>
          </div>
          <div className="grid grid-cols-8 gap-1">
            {Object.entries(stageColors).map(([key, color]) => {
              const reuse = stages.some((s) => s !== target && s.color === key);
              const label =
                key + (reuse ? " · " + t("settings.workflow.stageReuse") : "");
              return (
                <button
                  key={key}
                  type="button"
                  className="mx-auto size-5 rounded-full border border-background aria-pressed:ring-2 aria-pressed:ring-foreground"
                  aria-pressed={key === selectedColor}
                  title={label}
                  aria-label={label}
                  style={{ backgroundColor: color }}
                  onClick={() =>
                    !target
                      ? setDraftColor(key)
                      : change({
                          ...layout,
                          stages: stages.map((s) =>
                            s === target ? { ...s, color: key } : s,
                          ),
                        })
                  }
                />
              );
            })}
          </div>
          {stages.some((s) => s !== target && s.color === selectedColor) && (
            <p
              role="status"
              className="rounded bg-yellow-50 px-2 py-1 font-semibold text-yellow-700 dark:bg-yellow-950/40 dark:text-yellow-300"
            >
              {t("settings.workflow.stageReuse")}
            </p>
          )}
          {stages.map((s, i) => (
            <div key={s.id} className="flex items-center gap-1">
              <StageDot stage={s} />
              <button
                type="button"
                className="min-w-0 flex-1 truncate text-left hover:underline"
                title={s.name}
                onClick={() => start(s)}
              >
                {i + 1} · {s.name}
              </button>
              <button
                type="button"
                className={control}
                disabled={!i}
                aria-label={t("settings.workflow.stageUp") + " " + s.name}
                onClick={() => move(i, -1)}
              >
                ↑
              </button>
              <button
                type="button"
                className={control}
                disabled={i === stages.length - 1}
                aria-label={t("settings.workflow.stageDown") + " " + s.name}
                onClick={() => move(i, 1)}
              >
                ↓
              </button>
              <button
                type="button"
                className={control}
                aria-label={t("settings.workflow.stageDelete") + " " + s.name}
                onClick={() => {
                  change(removeStage(layout, s.id));
                  if (target === s) start();
                }}
              >
                ×
              </button>
            </div>
          ))}
          {target && (
            <button type="button" className={control} onClick={() => start()}>
              + {t("settings.workflow.stageNew")}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
