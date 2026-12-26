import {
  createContext,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { NodeResizer, type NodeProps } from "@xyflow/react";
import { IconTrash } from "@tabler/icons-react";
import { cn } from "@ora/ui";
import {
  WORKFLOW_ANNOTATION_THEMES,
  type WorkflowAnnotationData,
  type WorkflowAnnotationNode,
  type WorkflowAnnotationTheme,
} from "@ora/workflow-mock";

interface WorkflowAnnotationActions {
  readOnly: boolean;
  update: (id: string, data: Partial<WorkflowAnnotationData>) => void;
  remove: (id: string) => void;
}

const WorkflowAnnotationActionsContext =
  createContext<WorkflowAnnotationActions | null>(null);

const THEME_CLASSES: Record<WorkflowAnnotationTheme, string> = {
  yellow:
    "border-amber-400/45 bg-amber-50/85 text-amber-950 dark:border-amber-400/30 dark:bg-amber-950/40 dark:text-amber-100",
  blue: "border-sky-400/45 bg-sky-50/85 text-sky-950 dark:border-sky-400/30 dark:bg-sky-950/40 dark:text-sky-100",
  green:
    "border-emerald-400/45 bg-emerald-50/85 text-emerald-950 dark:border-emerald-400/30 dark:bg-emerald-950/40 dark:text-emerald-100",
  pink: "border-rose-400/45 bg-rose-50/85 text-rose-950 dark:border-rose-400/30 dark:bg-rose-950/40 dark:text-rose-100",
  gray: "border-slate-400/45 bg-slate-100/85 text-slate-900 dark:border-slate-500/35 dark:bg-slate-900/55 dark:text-slate-100",
};

const SWATCH_CLASSES: Record<WorkflowAnnotationTheme, string> = {
  yellow: "border-amber-400/70 bg-amber-200 dark:bg-amber-400/80",
  blue: "border-sky-400/70 bg-sky-200 dark:bg-sky-400/80",
  green: "border-emerald-400/70 bg-emerald-200 dark:bg-emerald-400/80",
  pink: "border-rose-400/70 bg-rose-200 dark:bg-rose-400/80",
  gray: "border-slate-400/70 bg-slate-200 dark:bg-slate-400/80",
};

interface WorkflowAnnotationActionsProviderProps {
  value: WorkflowAnnotationActions;
  children: ReactNode;
}

/** Supplies serializable annotation nodes with editor actions outside node.data. */
export function WorkflowAnnotationActionsProvider({
  value,
  children,
}: WorkflowAnnotationActionsProviderProps) {
  return (
    <WorkflowAnnotationActionsContext.Provider value={value}>
      {children}
    </WorkflowAnnotationActionsContext.Provider>
  );
}

/** Renders a resizable, themeable note that never exposes workflow handles. */
export function WorkflowAnnotationView({
  id,
  data,
  selected,
}: NodeProps<WorkflowAnnotationNode>) {
  const { t } = useTranslation();
  const actions = useContext(WorkflowAnnotationActionsContext);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const [editing, setEditing] = useState(false);
  if (actions === null) {
    throw new Error("WorkflowAnnotationView requires annotation actions");
  }
  const { readOnly } = actions;

  useEffect(() => {
    if (editing && selected && !readOnly) {
      const textarea = textareaRef.current;
      textarea?.focus();
      textarea?.setSelectionRange(textarea.value.length, textarea.value.length);
    }
  }, [editing, readOnly, selected]);

  /** Enters text editing after React Flow has resolved the gesture as a click. */
  function startEditing(): void {
    if (!readOnly) {
      setEditing(true);
    }
  }

  return (
    <div
      className={cn(
        "relative size-full min-h-24 min-w-48 rounded-[var(--wf-radius-card)] border border-dashed p-3 shadow-[var(--wf-shadow-card)] backdrop-blur-[2px] transition-[border-color,box-shadow] duration-150 ease-[var(--wf-ease-out)]",
        !readOnly &&
          !(editing && selected) &&
          "cursor-grab active:cursor-grabbing",
        selected &&
          "border-solid shadow-[var(--wf-shadow-card-hover)] ring-2 ring-[color:var(--wf-accent-ring)]",
        THEME_CLASSES[data.theme],
      )}
      data-workflow-annotation-id={id}
    >
      <NodeResizer
        isVisible={selected && !readOnly}
        minWidth={192}
        minHeight={96}
        lineClassName="!border-[color:var(--wf-accent)]/60"
        handleClassName="!size-2.5 !rounded-full !border-[1.5px] !border-[color:var(--wf-accent)] !bg-[var(--wf-surface-card)]"
      />
      {editing && selected && !readOnly ? (
        <textarea
          ref={textareaRef}
          className="nodrag nopan nowheel size-full resize-none bg-transparent text-[13px] leading-[1.5] outline-none placeholder:text-current/45"
          value={data.text}
          aria-label={t("settings.workflow.annotationText")}
          placeholder={t("settings.workflow.annotationPlaceholder")}
          onBlur={() => setEditing(false)}
          onChange={(event) => actions.update(id, { text: event.target.value })}
          onKeyDown={(event) => {
            event.stopPropagation();
            if (event.key === "Escape") {
              event.preventDefault();
              setEditing(false);
            }
          }}
        />
      ) : (
        <div
          className="size-full select-none whitespace-pre-wrap break-words text-[13px] leading-[1.5]"
          aria-label={t("settings.workflow.annotationText")}
          title={
            readOnly ? undefined : t("settings.workflow.annotationEditHint")
          }
          data-annotation-editing="false"
          onClick={() => {
            startEditing();
          }}
        >
          {data.text === "" ? (
            <span className="text-current/45">
              {t("settings.workflow.annotationPlaceholder")}
            </span>
          ) : (
            data.text
          )}
        </div>
      )}
      {selected && !readOnly && (
        <div
          className="nodrag absolute -bottom-10 left-0 z-20 flex h-8 items-center gap-1.5 rounded-[var(--wf-radius-control)] border border-[color:var(--wf-border-subtle)] bg-[var(--wf-surface-floating)] px-1.5 shadow-[var(--wf-shadow-floating)]"
          onPointerDown={(event) => event.preventDefault()}
        >
          {WORKFLOW_ANNOTATION_THEMES.map((theme) => (
            <button
              key={theme}
              type="button"
              className={cn(
                "size-4 rounded-full border transition-transform hover:scale-110",
                SWATCH_CLASSES[theme],
                theme === data.theme &&
                  "ring-2 ring-[color:var(--wf-accent)] ring-offset-1 ring-offset-[var(--wf-surface-floating)]",
              )}
              aria-label={t("settings.workflow.annotationTheme", { theme })}
              aria-pressed={theme === data.theme}
              onClick={() => actions.update(id, { theme })}
            />
          ))}
          <span className="mx-0.5 h-4 w-px bg-border" aria-hidden="true" />
          <button
            type="button"
            className="flex size-6 items-center justify-center rounded-[var(--wf-radius-chip)] text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive"
            aria-label={t("settings.workflow.deleteAnnotation")}
            onClick={() => actions.remove(id)}
          >
            <IconTrash className="size-3.5" />
          </button>
        </div>
      )}
    </div>
  );
}
