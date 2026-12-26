import { useTranslation } from "react-i18next";
import {
  Grid2x2CheckIcon,
  HandIcon,
  MousePointer2Icon,
  StickyNotePlusIcon,
  VariableIcon,
} from "./canvas-tool-icons";
import { Button } from "@ora/ui";

export type CanvasInteractionMode = "pointer" | "hand";

interface WorkflowCanvasToolsProps {
  mode: CanvasInteractionMode;
  readOnly: boolean;
  onModeChange: (mode: CanvasInteractionMode) => void;
  onConfigureGlobalVariables: () => void;
  onAddAnnotation: () => void;
  onOrganize: () => void;
}

/** Renders creation, interaction-mode, and layout tools beside the canvas. */
export function WorkflowCanvasTools({
  mode,
  readOnly,
  onModeChange,
  onConfigureGlobalVariables,
  onAddAnnotation,
  onOrganize,
}: WorkflowCanvasToolsProps) {
  const { t } = useTranslation();
  return (
    <div
      data-workflow-tools
      className="pointer-events-auto absolute left-3 top-1/2 z-30 flex -translate-y-1/2 flex-col items-center gap-0.5 rounded-[var(--wf-radius-card)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)]/95 p-1 shadow-[var(--wf-shadow-floating)] backdrop-blur-md"
      aria-label={t("settings.workflow.canvasTools")}
      aria-orientation="vertical"
      role="toolbar"
    >
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.globalVariables")}
        title={t("settings.workflow.globalVariables")}
        disabled={readOnly}
        onClick={onConfigureGlobalVariables}
      >
        <VariableIcon />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.addAnnotation")}
        title={t("settings.workflow.addAnnotation")}
        disabled={readOnly}
        onClick={onAddAnnotation}
      >
        <StickyNotePlusIcon />
      </Button>
      <span className="my-1 h-px w-5 bg-border/70" aria-hidden="true" />
      <Button
        variant={mode === "pointer" ? "secondary" : "ghost"}
        size="icon-sm"
        className={
          mode === "pointer"
            ? "size-8 rounded-[var(--wf-radius-control)] bg-[var(--wf-accent-soft)] text-[color:var(--wf-accent)] hover:bg-[var(--wf-accent-soft)]"
            : "size-8 rounded-[var(--wf-radius-control)]"
        }
        aria-label={t("settings.workflow.pointerMode")}
        aria-pressed={mode === "pointer"}
        title={t("settings.workflow.pointerMode")}
        onClick={() => onModeChange("pointer")}
      >
        <MousePointer2Icon />
      </Button>
      <Button
        variant={mode === "hand" ? "secondary" : "ghost"}
        size="icon-sm"
        className={
          mode === "hand"
            ? "size-8 rounded-[var(--wf-radius-control)] bg-[var(--wf-accent-soft)] text-[color:var(--wf-accent)] hover:bg-[var(--wf-accent-soft)]"
            : "size-8 rounded-[var(--wf-radius-control)]"
        }
        aria-label={t("settings.workflow.handMode")}
        aria-pressed={mode === "hand"}
        title={t("settings.workflow.handMode")}
        onClick={() => onModeChange("hand")}
      >
        <HandIcon />
      </Button>
      <span className="my-1 h-px w-5 bg-border/70" aria-hidden="true" />
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-8 rounded-[var(--wf-radius-control)]"
        aria-label={t("settings.workflow.organizeNodes")}
        title={t("settings.workflow.organizeNodes")}
        disabled={readOnly}
        onClick={onOrganize}
      >
        <Grid2x2CheckIcon />
      </Button>
    </div>
  );
}
