import type {
  MouseEvent,
  MutableRefObject,
  PointerEvent,
  ReactNode,
} from "react";
import { useLayoutEffect, useMemo, useRef } from "react";
import {
  IconDeviceLaptop,
  IconInfoCircle,
  IconFolder,
  IconLoader2,
  IconPhoto,
  IconPaperclip,
  IconPlug,
  IconRobot,
  IconServer,
  IconSparkles,
  IconSearch,
} from "@tabler/icons-react";
import { useTranslation } from "react-i18next";
import { Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import { WorkspaceFileIcon } from "../files/workspace-file-visuals";
import { itemOriginText, skillOriginDisplay } from "../settings/origin-display";
import { OriginExplanation, OriginLabel } from "../settings/origin-tag";
import { usePluginSourceName } from "../../state/hooks/use-installed-plugins";
import {
  COLLAPSED_ACTION_GROUP_SIZE,
  COMPOSER_ACTION_GROUPS,
  isExcludedAction,
  visibleComposerActions,
  type ComposerAction,
  type ComposerActionGroup,
} from "./composer-actions";
import { AgentCommandIcon } from "./agent-command-icons.tsx";

interface ComposerActionMenuProps {
  id: string;
  search?: {
    value: string;
    onDismiss: () => void;
    onPasteFiles: (files: File[]) => void;
    onChange: (value: string) => void;
    onKeyDown: (event: KeyboardEvent) => void;
  };
  /** The picker remains available even when it is not a search hit. */
  attachment?: Extract<ComposerAction, { group: "actions" }>;
  actions: ComposerAction[];
  activeIndex: number;
  expandedGroups: ReadonlySet<ComposerActionGroup>;
  optionRefs: MutableRefObject<Array<HTMLButtonElement | null>>;
  onActiveIndexChange: (index: number) => void;
  onToggleGroup: (group: ComposerActionGroup) => void;
  onSelect: (action: ComposerAction) => void;
  /** When set, the palette shows a status row instead of (or above) empty groups. */
  status?: "ready" | "loading" | "empty" | "error";
  statusMessage?: string;
  /** Explain what the list does not show; stay above the scrolling options. */
  notices?: readonly string[];
  truncated?: boolean;
  /** The project is on a server: tells what is used there from what is used on this computer. */
  tellsMachines?: boolean;
  /** Tighter @ file picker: shorter list, single-line rows, no group header. */
  filesPalette?: boolean;
  /** When true, file rows stay visible but cannot be committed (debounce / fetch). */
  selectionLocked?: boolean;
}

/** Renders the compact Cursor-style capability palette shared by slash, at, and plus. */
export function ComposerActionMenu({
  id,
  search,
  attachment,
  actions,
  activeIndex,
  expandedGroups,
  optionRefs,
  onActiveIndexChange,
  onToggleGroup,
  onSelect,
  status = "ready",
  statusMessage: message,
  notices = [],
  truncated = false,
  tellsMachines = false,
  filesPalette = false,
  selectionLocked = false,
}: ComposerActionMenuProps) {
  const { t } = useTranslation();
  const pluginSourceName = usePluginSourceName();
  const menuRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const menu = menuRef.current;
    const composer = menu?.parentElement;
    if (!menu || !composer || filesPalette) return;
    // Expanded attachments move the anchor upwards even when the viewport stays fixed.
    const fit = () => {
      const bottom = menu.getBoundingClientRect().bottom;
      if (bottom > 0)
        menu.style.maxHeight = `clamp(8rem, calc(${bottom}px - 4rem), 420px)`;
    };
    fit();
    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(fit);
    observer?.observe(composer);
    window.addEventListener("resize", fit);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", fit);
      menu.style.removeProperty("max-height");
    };
  }, [filesPalette]);
  const allVisibleActions = useMemo(
    () => visibleComposerActions(actions, expandedGroups),
    [actions, expandedGroups],
  );
  const indexById = useMemo(() => {
    const map = new Map<string, number>();
    allVisibleActions.forEach((action, index) => {
      map.set(action.id, index);
    });
    return map;
  }, [allVisibleActions]);
  const statusMessage =
    search && actions.length === 0 ? t("chat.actionMenu.noMatches") : message;
  const showStatus = status !== "ready" || statusMessage !== undefined;
  const lastPointerRef = useRef<{ x: number; y: number } | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);

  /** After a wheel scroll, sync highlight to the row still under the cursor. */
  const syncHighlightUnderPointer = () => {
    const last = lastPointerRef.current;
    const list = listRef.current;
    if (last === null || list === null) return;
    const hit = document.elementFromPoint(last.x, last.y);
    if (!(hit instanceof Element) || !list.contains(hit)) return;
    const option = hit.closest('[role="option"]');
    if (!(option instanceof HTMLElement)) return;
    const optionId = option.id;
    const prefix = `${id}-option-`;
    if (!optionId.startsWith(prefix)) return;
    const index = Number(optionId.slice(prefix.length));
    if (!Number.isFinite(index) || index === activeIndex) return;
    onActiveIndexChange(index);
  };

  const renderOption = (action: ComposerAction) => {
    const index = indexById.get(action.id) ?? -1;
    if (index < 0) return null;
    const rowLocked =
      (selectionLocked && action.group === "files") || isExcludedAction(action);
    return (
      <ActionOption
        key={action.id}
        id={`${id}-option-${index}`}
        action={action}
        active={index === activeIndex}
        compactFile={filesPalette && action.group === "files"}
        pluginSourceName={pluginSourceName}
        selectionLocked={rowLocked}
        buttonRef={(node) => {
          optionRefs.current[index] = node;
        }}
        onPointerMove={(event) => {
          // Wheel scroll synthesizes pointermove with an unchanged
          // cursor, which would otherwise retarget the highlight
          // and feel like the list is fighting the user.
          const last = lastPointerRef.current;
          if (
            last !== null &&
            last.x === event.clientX &&
            last.y === event.clientY
          ) {
            return;
          }
          lastPointerRef.current = {
            x: event.clientX,
            y: event.clientY,
          };
          onActiveIndexChange(index);
        }}
        onSelect={() => {
          if (rowLocked) return;
          onSelect(action);
        }}
      />
    );
  };
  const picker =
    attachment ?? actions.find((action) => action.group === "actions");
  const pickerMatched = picker && indexById.has(picker.id);
  const listbox = (
    <div
      id={id}
      role="listbox"
      aria-label={t("chat.actionMenu.label")}
      aria-busy={status === "loading"}
      className={filesPalette ? undefined : "flex min-h-0 flex-col"}
    >
      {notices.map((notice, index) => (
        <p
          key={notice}
          role="status"
          className={`flex items-start gap-1.5 px-2 py-1.5 text-[12px] text-muted-foreground ${
            actions.length > 0 && index === notices.length - 1 ? "mb-1" : ""
          }`}
        >
          <IconInfoCircle
            className="mt-0.5 size-3.5 shrink-0"
            aria-hidden="true"
          />
          {notice}
        </p>
      ))}
      <div
        ref={listRef}
        onScroll={syncHighlightUnderPointer}
        className={
          filesPalette
            ? "max-h-[min(220px,36vh)] overflow-y-auto overscroll-contain scroll-py-1"
            : "min-h-0 max-h-[min(320px,48vh)] overflow-y-auto overscroll-contain scroll-py-6 [scrollbar-width:thin]"
        }
      >
        {showStatus && statusMessage !== undefined && (
          <p
            role="status"
            className={
              filesPalette
                ? "flex min-h-7 items-center gap-1.5 px-2 py-1 text-[11px] text-muted-foreground"
                : "flex min-h-8 items-center gap-1.5 px-2 py-1.5 text-[12px] text-muted-foreground"
            }
          >
            {status === "loading" && (
              <IconLoader2
                className="size-3.5 shrink-0 animate-spin motion-reduce:animate-none"
                aria-hidden="true"
              />
            )}
            {statusMessage}
          </p>
        )}
        {COMPOSER_ACTION_GROUPS.map((group) => {
          if (group === "actions") return null;
          const groupActions = actions.filter(
            (action) => action.group === group,
          );
          if (groupActions.length === 0) return null;
          const expanded = expandedGroups.has(group);
          const visibleGroupActions =
            group === "files" || expanded
              ? groupActions
              : groupActions.slice(0, COLLAPSED_ACTION_GROUP_SIZE);
          const hiddenCount = groupActions.length - visibleGroupActions.length;
          const hideFilesHeader = filesPalette && group === "files";

          return (
            <section
              key={group}
              role="group"
              aria-labelledby={hideFilesHeader ? undefined : `${id}-${group}`}
              className={filesPalette ? "pb-0" : "pb-1 last:pb-0"}
            >
              {!hideFilesHeader && (
                <p
                  id={`${id}-${group}`}
                  className="flex h-7 items-center gap-2 px-2 text-[11px] font-medium text-muted-foreground"
                >
                  {t(`chat.actionMenu.${group}`)}
                  {tellsMachines && <GroupMachine group={group} />}
                </p>
              )}
              {visibleGroupActions.map(renderOption)}
              {group !== "files" &&
                groupActions.length > COLLAPSED_ACTION_GROUP_SIZE && (
                  <button
                    type="button"
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => onToggleGroup(group)}
                    className="flex h-8 w-full cursor-pointer items-center rounded-md px-2 text-left text-xs text-muted-foreground outline-none transition-colors duration-150 hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {expanded
                      ? t("chat.actionMenu.showLess")
                      : t("chat.actionMenu.showMore", { count: hiddenCount })}
                  </button>
                )}
            </section>
          );
        })}
        {truncated && (
          <p
            className={
              filesPalette
                ? "px-2 py-1 text-[10px] text-muted-foreground"
                : "px-2 py-1.5 text-[11px] text-muted-foreground"
            }
          >
            {t("chat.actionMenu.filesTruncated")}
          </p>
        )}
      </div>
      {actions
        .filter((a) => a.id === "action:choose-target")
        .map((a) => renderOption(a))}
      {picker && pickerMatched && (
        <div className={actions.length > 1 ? "mt-1 shrink-0" : "shrink-0"}>
          {renderOption(picker)}
        </div>
      )}
    </div>
  );

  return (
    <div
      ref={menuRef}
      onMouseDown={(event) => {
        if (search && !(event.target instanceof HTMLInputElement))
          event.preventDefault();
      }}
      onBlur={(event) => {
        if (
          event.relatedTarget &&
          !event.currentTarget.contains(event.relatedTarget)
        )
          search?.onDismiss();
      }}
      onKeyDown={(event) => {
        if (
          event.key === "Escape" &&
          !(event.target instanceof HTMLInputElement)
        )
          search?.onKeyDown(event.nativeEvent);
      }}
      className={
        filesPalette
          ? "absolute bottom-[calc(100%+6px)] left-2 z-40 w-[min(280px,calc(100vw-32px))] overflow-hidden rounded-lg border border-border/80 bg-popover p-1 text-popover-foreground shadow-[0_8px_24px_rgba(0,0,0,0.12),0_1px_4px_rgba(0,0,0,0.06)] ring-1 ring-foreground/5 dark:shadow-[0_12px_32px_rgba(0,0,0,0.4)]"
          : "absolute bottom-[calc(100%+8px)] left-2 z-40 flex max-h-[min(420px,44vh)] w-[min(324px,calc(100vw-32px))] flex-col overflow-hidden rounded-lg border border-border bg-popover p-1.5 text-popover-foreground shadow-[0_8px_24px_rgba(0,0,0,0.12),0_1px_4px_rgba(0,0,0,0.06)] dark:shadow-[0_16px_40px_rgba(0,0,0,0.45)]"
      }
    >
      {listbox}
      {picker && !pickerMatched && (
        <div className="mt-1 shrink-0">
          <button
            type="button"
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => onSelect(picker)}
            title={picker.description}
            className={actionRowClass}
          >
            {actionIcon(picker)}
            <span className="min-w-0 flex-1 truncate">{picker.label}</span>
          </button>
        </div>
      )}
      {search && (
        <label className="mt-1 flex shrink-0 items-center gap-2 rounded-md px-2 py-1.5 text-muted-foreground focus-within:bg-muted/50 focus-within:text-foreground">
          <IconSearch aria-hidden="true" className="size-4 shrink-0" />
          <input
            type="search"
            autoFocus
            role="combobox"
            aria-label={t("chat.actionMenu.search")}
            aria-controls={id}
            aria-expanded="true"
            aria-autocomplete="list"
            aria-activedescendant={
              allVisibleActions.length
                ? `${id}-option-${activeIndex}`
                : undefined
            }
            placeholder={t("chat.actionMenu.search")}
            className="min-w-0 flex-1 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground"
            value={search.value}
            onPaste={(event) => {
              // Only intercept real files. Text pasted here must remain a search query.
              if (!event.clipboardData.files.length) return;
              event.preventDefault();
              event.stopPropagation();
              search.onPasteFiles([...event.clipboardData.files]);
            }}
            onChange={(event) => search.onChange(event.currentTarget.value)}
            onKeyDown={(event) => search.onKeyDown(event.nativeEvent)}
          />
          {search.value.trim() && actions.length > 0 && (
            <span
              role="status"
              className="shrink-0 text-xs tabular-nums text-muted-foreground"
            >
              {t("chat.actionMenu.matchCount", { count: actions.length })}
            </span>
          )}
        </label>
      )}
    </div>
  );
}

/** Where the entries of a group do their work, if they do any. */
function GroupMachine({ group }: { group: ComposerActionGroup }) {
  const { t } = useTranslation();
  if (group !== "skills" && group !== "commands") return null;
  const isOnServer = group === "skills";
  const Icon = isOnServer ? IconServer : IconDeviceLaptop;
  return (
    <span className="ml-auto inline-flex items-center gap-1 font-normal">
      <Icon className="size-3 shrink-0" aria-hidden="true" />
      {t(
        isOnServer
          ? "chat.actionMenu.runsOnServer"
          : "chat.actionMenu.runsLocally",
      )}
    </span>
  );
}

/** Renders one stable-height palette row without shifting on hover or selection. */
function ActionOption({
  id,
  action,
  active,
  compactFile,
  pluginSourceName,
  selectionLocked,
  buttonRef,
  onPointerMove,
  onSelect,
}: {
  id: string;
  action: ComposerAction;
  active: boolean;
  compactFile: boolean;
  /** Names the plugin that provides a Skill. */
  pluginSourceName: (pluginId: string) => string;
  selectionLocked: boolean;
  buttonRef: (node: HTMLButtonElement | null) => void;
  onPointerMove: (event: PointerEvent<HTMLButtonElement>) => void;
  onSelect: () => void;
}) {
  const { t } = useTranslation();
  // Prefer aria-disabled over the disabled attribute so clicks still land and
  // can be ignored in onSelect — native disabled swallows the event entirely.
  const sharedProps = {
    ref: buttonRef,
    id,
    type: "button" as const,
    role: "option" as const,
    "aria-selected": active,
    "aria-disabled": selectionLocked,
    onMouseDown: (event: MouseEvent<HTMLButtonElement>) =>
      event.preventDefault(),
    onPointerMove,
    onClick: onSelect,
  };

  if (action.group === "files") {
    if (compactFile) {
      return (
        <button
          {...sharedProps}
          title={action.path}
          className="group flex h-7 w-full cursor-pointer items-center gap-2 rounded-md px-2 text-left outline-none transition-colors duration-150 hover:bg-accent aria-selected:bg-accent focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-default aria-disabled:opacity-55 aria-disabled:hover:bg-transparent"
        >
          <WorkspaceFileIcon
            path={action.path}
            kind={action.entryKind}
            className="size-3.5 shrink-0"
          />
          <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-foreground group-aria-selected:text-accent-foreground">
            {action.label}
          </span>
          {action.description !== "." && (
            <span className="max-w-[42%] shrink-0 truncate font-mono text-[10px] text-muted-foreground group-aria-selected:text-accent-foreground/60">
              {action.description}
            </span>
          )}
        </button>
      );
    }
    return (
      <button
        {...sharedProps}
        title={action.path}
        className="group flex w-full cursor-pointer items-center gap-2.5 rounded-md px-2 py-1.5 text-left outline-none transition-colors duration-150 hover:bg-accent aria-selected:bg-accent aria-selected:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-default aria-disabled:opacity-55 aria-disabled:hover:bg-transparent"
      >
        <WorkspaceFileIcon
          path={action.path}
          kind={action.entryKind}
          className="size-4"
        />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-[13px] font-medium leading-tight">
            {action.label}
          </span>
          <span className="block truncate font-mono text-[10px] leading-tight text-muted-foreground group-aria-selected:text-accent-foreground/70">
            {action.description}
          </span>
        </span>
      </button>
    );
  }

  if (action.group === "skills") {
    const origin = skillOriginDisplay(action.skill.source, pluginSourceName);
    const exclusion =
      action.exclusion &&
      t("chat.actionMenu.skillExcluded", {
        reason: t(`chat.serverSkillExclusion.${action.exclusion}`),
      });
    return (
      <Tooltip>
        {/* The trigger is the option button itself: it tracks its own id, so an id set on a rendered
            child instead would close the tooltip as soon as highlighting re-renders the row. */}
        <TooltipTrigger
          {...sharedProps}
          // The row keeps the Skill's name as its option name; its source and purpose only
          // describe it, so namesakes are told apart without renaming either of them.
          aria-label={action.label}
          aria-description={[
            exclusion,
            itemOriginText(origin, t),
            action.description,
          ]
            .filter(Boolean)
            .join(" · ")}
          className="group flex w-full cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-left outline-none transition-colors duration-150 hover:bg-accent aria-selected:bg-accent aria-selected:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-default aria-disabled:opacity-65"
        >
          {actionIcon(action)}
          {/* The name gets the whole first line: a source beside it used to cut it short. */}
          <span className="min-w-0 flex-1">
            <span className="block truncate text-[13px] leading-tight">
              {action.label}
            </span>
            {exclusion === undefined ? (
              <OriginLabel
                {...origin}
                className="mt-0.5 text-[11px] leading-tight text-muted-foreground group-aria-selected:text-accent-foreground/70"
              />
            ) : (
              <span className="mt-0.5 block text-[11px] leading-tight text-muted-foreground group-aria-selected:text-accent-foreground/70">
                {exclusion}
              </span>
            )}
          </span>
        </TooltipTrigger>
        {/* Beside the menu, so reading one Skill never covers the rows next to it. */}
        <TooltipContent
          side="right"
          sideOffset={12}
          className="block max-w-72 text-left"
        >
          <span className="block break-words font-medium">{action.label}</span>
          {action.description !== "" && (
            // Skills may carry long usage conditions: they scroll here, so nothing is out of reach and
            // the source below stays in view.
            <span className="mt-0.5 mb-1.5 block max-h-24 overflow-y-auto overscroll-contain break-words text-muted-foreground">
              {action.description}
            </span>
          )}
          <OriginExplanation {...origin} />
        </TooltipContent>
      </Tooltip>
    );
  }

  return (
    <button
      {...sharedProps}
      title={action.description || undefined}
      className={actionRowClass}
    >
      {actionIcon(action)}
      <span className="min-w-0 flex-1 truncate">{action.label}</span>
      {action.group === "commands" && action.hint && (
        <span className="max-w-24 truncate font-mono text-[10px] text-muted-foreground">
          {action.hint}
        </span>
      )}
    </button>
  );
}

const actionRowClass =
  "group flex h-8 w-full cursor-pointer items-center gap-2 rounded-md px-2 text-left text-[13px] outline-none transition-colors duration-150 hover:bg-accent aria-selected:bg-accent aria-selected:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring";

/** Chooses a consistent line icon for each capability group. Plugins show their own brand mark. */
function actionIcon(
  action: Exclude<ComposerAction, { group: "files" }>,
): ReactNode {
  const commonClassName =
    "size-4 shrink-0 text-muted-foreground group-aria-selected:text-foreground";
  switch (action.group) {
    case "skills":
      return <IconSparkles className={commonClassName} aria-hidden="true" />;
    case "commands":
      return (
        <AgentCommandIcon
          commandName={action.command.name}
          className={commonClassName}
        />
      );
    case "roles":
      return <IconRobot className={commonClassName} aria-hidden="true" />;
    case "plugins":
      return <IconPlug className={commonClassName} aria-hidden="true" />;
    case "actions":
      if (action.id === "action:choose-target")
        return <IconFolder className={commonClassName} aria-hidden="true" />;
      if (action.documents)
        return <IconPaperclip className={commonClassName} aria-hidden="true" />;
      return <IconPhoto className={commonClassName} aria-hidden="true" />;
  }
}
