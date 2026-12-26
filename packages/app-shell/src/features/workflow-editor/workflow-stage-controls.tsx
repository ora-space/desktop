import { useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  IconArrowDown,
  IconArrowUp,
  IconPlus,
  IconX,
} from "@tabler/icons-react";
import { Button, Input, NativeSelect, NativeSelectOption } from "@ora/ui";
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
      <div className="mt-2 flex flex-wrap items-center gap-2 rounded-[var(--wf-radius-control)] border border-destructive/30 bg-destructive/5 px-2.5 py-2 text-[11.5px] text-destructive">
        <span className="min-w-0 flex-1">
          {t("settings.workflow.stageInvalid")} · {warnings.join(", ")}
        </span>
        <Button
          type="button"
          variant="outline"
          size="xs"
          onClick={() => change()}
        >
          {t("settings.workflow.stageClear")}
        </Button>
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
    <div className="mt-2.5 space-y-2 text-[12px]">
      <div className="flex items-center gap-2">
        <span className="shrink-0 text-[11.5px] font-medium text-muted-foreground">
          {t("settings.workflow.stage")}
        </span>
        {!mixed && current && <StageDot stage={current} />}
        <NativeSelect
          size="sm"
          aria-label={t("settings.workflow.stage")}
          className="min-w-0 flex-1"
          value={mixed ? "mixed" : current ? "s:" + current.id : ""}
          onChange={(ev) => {
            const v = ev.target.value;
            if (v === "new") start();
            else change(assignStage(layout, ids, v.slice(2)));
          }}
        >
          {mixed && (
            <NativeSelectOption disabled value="mixed">
              {t("settings.workflow.stageMixed")}
            </NativeSelectOption>
          )}
          <NativeSelectOption value="">
            {t("settings.workflow.stageNone")}
          </NativeSelectOption>
          {stages.map((s, i) => (
            <NativeSelectOption key={s.id} value={"s:" + s.id}>
              {i + 1} · {s.name}
            </NativeSelectOption>
          ))}
          <NativeSelectOption value="new">
            + {t("settings.workflow.stageNew")}
          </NativeSelectOption>
        </NativeSelect>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="h-7 shrink-0 px-2.5 text-[12px]"
          aria-expanded={open}
          onClick={() => (open ? setOpen(false) : start(current))}
        >
          {t("settings.workflow.stageManage")}
        </Button>
      </div>
      {ids.length > 1 && (
        <span className="block text-[11.5px] text-muted-foreground">
          {t("settings.workflow.stageCount", { count: ids.length })}
        </span>
      )}
      {warnings.length > 0 && (
        <p className="break-all text-[11.5px] text-muted-foreground">
          {t("settings.workflow.stageWarning")} · {warnings.join(", ")}
        </p>
      )}
      {open && (
        <div className="max-h-64 space-y-2.5 overflow-auto rounded-[var(--wf-radius-control)] border border-[var(--wf-border-subtle)] bg-[var(--wf-surface-inset)] p-2.5">
          <div className="flex items-center gap-1.5">
            <Input
              autoFocus
              className="h-7 min-w-0 flex-1 bg-background text-[12px]"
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
            <Button
              type="button"
              variant="default"
              size="sm"
              className="h-7 shrink-0 px-2.5 text-[12px]"
              disabled={!name.trim()}
              onClick={save}
            >
              {target
                ? t("settings.workflow.stageEdit")
                : t("settings.workflow.stageNew")}
            </Button>
          </div>
          <div className="grid grid-cols-8 gap-1.5 py-0.5">
            {Object.entries(stageColors).map(([key, color]) => {
              const reuse = stages.some((s) => s !== target && s.color === key);
              const label =
                key + (reuse ? " · " + t("settings.workflow.stageReuse") : "");
              return (
                <button
                  key={key}
                  type="button"
                  className="mx-auto size-5 rounded-full border border-background transition-transform hover:scale-110 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring aria-pressed:ring-2 aria-pressed:ring-foreground aria-pressed:ring-offset-1 aria-pressed:ring-offset-background"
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
              className="rounded-[var(--wf-radius-chip)] bg-amber-500/12 px-2.5 py-1.5 text-[11.5px] font-medium text-amber-800 dark:text-amber-300"
            >
              {t("settings.workflow.stageReuse")}
            </p>
          )}
          {stages.length > 0 && (
            <div className="space-y-1">
              {stages.map((s, i) => (
                <div
                  key={s.id}
                  className="flex items-center gap-1.5 rounded-[var(--wf-radius-chip)] px-1.5 py-1 hover:bg-background/70"
                >
                  <StageDot stage={s} />
                  <button
                    type="button"
                    className="min-w-0 flex-1 truncate text-left text-[12px] text-foreground hover:underline"
                    title={s.name}
                    onClick={() => start(s)}
                  >
                    {i + 1} · {s.name}
                  </button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    disabled={!i}
                    aria-label={t("settings.workflow.stageUp") + " " + s.name}
                    onClick={() => move(i, -1)}
                  >
                    <IconArrowUp className="size-3.5" />
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    disabled={i === stages.length - 1}
                    aria-label={t("settings.workflow.stageDown") + " " + s.name}
                    onClick={() => move(i, 1)}
                  >
                    <IconArrowDown className="size-3.5" />
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                    aria-label={
                      t("settings.workflow.stageDelete") + " " + s.name
                    }
                    onClick={() => {
                      change(removeStage(layout, s.id));
                      if (target === s) start();
                    }}
                  >
                    <IconX className="size-3.5" />
                  </Button>
                </div>
              ))}
            </div>
          )}
          {target && (
            <Button
              type="button"
              variant="outline"
              size="xs"
              className="gap-1"
              onClick={() => start()}
            >
              <IconPlus className="size-3" />
              {t("settings.workflow.stageNew")}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}
