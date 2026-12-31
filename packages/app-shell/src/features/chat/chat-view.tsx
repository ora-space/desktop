import type * as acp from "@agentclientprotocol/sdk";
import { useLayoutEffect, useRef, type ReactNode } from "react";
import {
  IconAlertTriangle,
  IconLoader2,
  IconRefresh,
} from "@tabler/icons-react";
import type { AgentDiscoveryScope } from "../../state/data/agent-runtime";
import type { DiscoveredCommands } from "./agent-commands";
import { GuidanceNotice } from "./steering";
import type { QueueTarget } from "@ora/chat";
import { FollowUpList } from "./follow-up-list";
import { Composer } from "./composer";
import type { SkillExclusions } from "./composer-actions";
import { LandingHeading } from "./empty-state";
import { MessageList } from "./message-list";
import type { ConversationNavigationPresentation } from "./conversation-navigator";
import type { BranchDividerPlacement } from "./message-list-rows";
import type { MessageActionsProps } from "./message-list-row";
import { Button, Tooltip, TooltipContent, TooltipTrigger } from "@ora/ui";
import type { ChatModelChange, ChatTurn } from "@ora/chat";
import { SessionInformation } from "./session-information";
import type { Agent, SessionPermissionRequest, Skill } from "@ora/contracts";
import type { SkillPicks } from "@ora/editor/composer";
import { useTranslation } from "react-i18next";
import type { SessionSetupPresentation } from "./session-setup";

interface ChatViewProps {
  managed?: boolean;
  managedTitle?: string;
  allowDocuments?: boolean;
  sessionId?: string;
  taskId?: string;
  projectId?: string;
  workspaceId?: string;
  turns: ChatTurn[];
  /** Omit an automatically supplied first prompt from both the thread and navigation. */
  hideInitialUserMessage?: boolean;
  /** Model switches to draw between the turns they happened after. */
  modelChanges?: ChatModelChange[];
  userName: string;
  isResponding: boolean;
  /** Frontend-only timings for newly created provider sessions. */
  sessionSetups?: SessionSetupPresentation[];
  /** Output has begun for the live turn, so the composer shows stop rather than the startup spinner. */
  isStreaming?: boolean;
  /**
   * A selected session's history is still streaming in. This moves the composer to
   * the thread layout right away — so clicking a session slides it down immediately
   * instead of after the load — and shows a loading indicator where the thread will
   * be. Kept separate from `turns` because an ordinary replay can begin with no
   * visible events, while an already-running prompt publishes partial turns as they arrive.
   */
  isLoading?: boolean;
  error: string | null;
  /** Optional calm context shown beneath `error` when a transcript failure does not mean execution failed. */
  errorHint?: string;
  /** Optional recovery action rendered inside the error banner. */
  onRetry?: () => void;
  pendingPermissions?: SessionPermissionRequest[];
  disabled?: boolean;
  /** Overrides composer disablement for the agent/model picker. */
  modelSelectorDisabled?: boolean;
  /** Session whose model configuration the selector should display. */
  modelSelectorSessionId?: string;
  /** Keeps the selector from waiting for commands this surface never shows. */
  discoveryScope?: AgentDiscoveryScope;
  /** Hides message composition while retaining the ordinary transcript and trailing actions. */
  composerVisible?: boolean;
  onSend: (
    text: string,
    images?: acp.ImageContent[],
    skillPicks?: SkillPicks,
    files?: { summary: string; payload: string; userImageCount?: number },
  ) => void;
  queueTarget?: QueueTarget;
  onSteer?: (text: string) => boolean;
  onQueue?: (text: string) => boolean;
  onStop?: () => void;
  onRespondToPermission?: (
    permissionRequestId: string,
    optionId: string,
  ) => void;
  /**
   * Optional strip rendered directly above the composer. Passed in rather than
   * built here so the chat pane stays unaware of workspace entities.
   */
  contextBar?: ReactNode;
  /** One line below the heading of an empty chat, about where the work happens. */
  landingHint?: string;
  /** Shown right above the composer, at the end of the line that opens the session information. */
  composerStatus?: ReactNode;
  /** Actions beside session information, leaving the full width for the composer. */
  composerActions?: ReactNode;
  /**
   * Optional content docked to the top of the composer shell (inside its card), so a pending
   * decision for the next message reads as part of the input instead of a panel over the thread.
   * Falls back to a slot above the composer when the composer itself is hidden.
   */
  trailing?: ReactNode;
  /** An operation whose card is to be shown; each request counts once. */
  locatedOperation?: { operationId: string; request: number } | null;
  /** Optional content at the end of the transcript that scrolls with it. */
  transcriptFooter?: ReactNode;
  /** Optional placement and visibility threshold for the shared conversation navigator. */
  conversationNavigation?: ConversationNavigationPresentation;
  /** Optional branch bar pinned above the thread. */
  branchBar?: ReactNode;
  /** Optional non-blocking branch config notice pinned above the thread. */
  branchNotice?: ReactNode;
  /** Branch inheritance boundary drawn between inherited and new turns. */
  branchDivider?: BranchDividerPlacement;
  /** Edit and branch actions for historical turns. */
  messageActions?: MessageActionsProps;
  /**
   * Why the composer is disabled, surfaced on hover. Preferred over an inline
   * message for a state the user can fix from the context bar directly above it.
   */
  disabledHint?: string;
  /**
   * Why the send button alone is unavailable while the composer stays typable —
   * the state is fixable from the agent/model picker next to the button, so
   * typing and picking must keep working. Never applies at the same time as
   * `disabledHint`, so the two hover bubbles never compete.
   */
  sendDisabledHint?: string;
  skills?: Skill[];
  skillExclusions?: SkillExclusions;
  roles?: Agent[];
  /** `null`, also when omitted, while the Agent has not reported its commands. */
  availableCommands?: acp.AvailableCommand[] | null;
  /** Shown in the composer while no report describes the Agent the next message goes to. */
  discoveredCommands?: DiscoveredCommands;
}

/** Stable so an unreported catalog does not re-render the memoized message list. */
const NO_COMMANDS: acp.AvailableCommand[] = [];
/** How long the composer takes to travel between the landing and thread layouts. */
const SLIDE_DURATION_MS = 420;
/** Decelerating curve: quick departure, soft landing, no overshoot. */
const SLIDE_EASING = "cubic-bezier(0.32, 0.72, 0, 1)";

/**
 * The right pane. The composer keeps a single DOM node across the empty and
 * thread layouts so sending the first message slides it down to the bottom
 * instead of tearing it down and rebuilding it in the new position.
 * MessageList is keyed by `taskId` (falling back to `projectId`) so the
 * per-turn artifact cache cannot leak when the list would otherwise stay
 * mounted across checkout switches.
 */
export function ChatView({
  allowDocuments = false,
  sessionId,
  taskId,
  projectId,
  workspaceId,
  turns,
  hideInitialUserMessage,
  modelChanges,
  userName,
  isResponding,
  sessionSetups,
  isStreaming = false,
  isLoading = false,
  error,
  errorHint,
  onRetry,
  pendingPermissions = [],
  managed,
  managedTitle,
  disabled = false,
  modelSelectorDisabled = disabled,
  modelSelectorSessionId,
  discoveryScope = "modelsAndCommands",
  composerVisible = true,
  onSend,
  queueTarget,
  onSteer,
  onQueue,
  onStop,
  onRespondToPermission,
  contextBar,
  landingHint,
  composerStatus,
  composerActions,
  trailing,
  transcriptFooter,
  locatedOperation,
  conversationNavigation,
  disabledHint,
  sendDisabledHint,
  skills = [],
  skillExclusions,
  roles = [],
  availableCommands = null,
  discoveredCommands,
  branchBar,
  branchNotice,
  branchDivider,
  messageActions,
}: ChatViewProps) {
  const { t } = useTranslation();
  // A loading session takes the thread layout even before its turns arrive, so the
  // landing (centered) layout is reserved for the genuinely-empty new-task compose
  // state. This is what makes selecting a session slide the composer down at once;
  // because `isEmpty` then flips true→false a single time and stays false through
  // load completion, the FLIP effect below fires exactly once.
  const isEmpty = composerVisible && turns.length === 0 && !isLoading;
  const composerSlotRef = useRef<HTMLDivElement>(null);
  const embedded = conversationNavigation?.placement === "container";

  // The workflow toolbar can wrap when the inspector opens. Measure its actual
  // height so multiline input scrolls inside the editor, keeping Send in view.
  useLayoutEffect(() => {
    const slot = composerSlotRef.current;
    const pane = slot?.parentElement;
    if (
      !embedded ||
      !composerVisible ||
      !slot ||
      !pane ||
      typeof ResizeObserver === "undefined"
    )
      return;

    const measure = () => {
      const editor = slot.querySelector<HTMLElement>(
        '[data-slot="composer-editor"] .tiptap',
      );
      if (!editor || !pane.clientHeight) return;
      // Measure at full width. A temporary scrollbar can wrap the toolbar
      // and keep the pane overflowing even after the editor shrinks.
      pane.style.scrollbarWidth = "none";
      // Rounding each box separately can make the limit oscillate by 1px.
      const chromeHeight =
        slot.getBoundingClientRect().height -
        editor.getBoundingClientRect().height;
      const available = pane.clientHeight - chromeHeight;
      // Reserve the last few lines and their actions, keeping at least one editable line.
      const transcript = 112;
      const limit = Math.max(
        32,
        Math.min(200, Math.floor(available - transcript)),
      );
      slot.style.setProperty("--node-editor-limit", limit + "px");
      // Keep the native drag handle when even a single line cannot fit.
      pane.style.removeProperty("scrollbar-width");
    };
    measure();
    // A wrapping step bar resizes the slot itself. Defer writes outside
    // observer delivery so a draft cannot trigger a resize loop.
    let frame: number | undefined;
    const observer = new ResizeObserver(() => {
      if (frame !== undefined) return;
      frame = requestAnimationFrame(() => {
        frame = undefined;
        measure();
      });
    });
    observer.observe(pane);
    observer.observe(slot);
    return () => {
      observer.disconnect();
      if (frame !== undefined) cancelAnimationFrame(frame);
      slot.style.removeProperty("--node-editor-limit");
    };
  }, [embedded, composerVisible]);
  // Where the composer sat at the last commit, used as the FLIP origin. Only the
  // landing layout records it, because that is the only position it moves from.
  const landingTopRef = useRef<number | null>(null);
  const wasEmptyRef = useRef(isEmpty);

  // FLIP: the layout has already changed by the time this runs, so the composer
  // is offset back to where it used to be and animated to zero. Transforms keep
  // the whole move on the compositor, which matters because the message list is
  // mounting and streaming in the same frames.
  useLayoutEffect(() => {
    const slot = composerSlotRef.current;
    if (!slot) return;

    const wasEmpty = wasEmptyRef.current;
    if (wasEmpty === isEmpty) {
      // Steady state. Re-measuring on every streamed chunk would force a layout
      // for a value only the landing layout ever reads, so skip it there.
      if (isEmpty) landingTopRef.current = slot.getBoundingClientRect().top;
      return;
    }
    wasEmptyRef.current = isEmpty;

    const origin = isEmpty ? null : landingTopRef.current;
    if (origin === null) return;
    // The global reduced-motion rule only neutralises CSS animations; the Web
    // Animations API has to opt out by hand.
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

    const deltaY = origin - slot.getBoundingClientRect().top;
    if (deltaY === 0) return;
    slot.animate(
      [
        { transform: `translateY(${deltaY}px)` },
        { transform: "translateY(0)" },
      ],
      { duration: SLIDE_DURATION_MS, easing: SLIDE_EASING },
    );
  });

  return (
    <main
      data-session-transcript={sessionId}
      className={`flex min-h-0 min-w-0 flex-1 flex-col bg-background ${embedded || isEmpty ? "overflow-y-auto" : ""}`}
      // Right-click stays inside Ora: suppress the browser/OS context menu (Refresh,
      // Back, Inspect) across the whole pane. Per-item menus like the chat file link's
      // are opened by their own inner triggers before this bubbles, so they keep working.
      onContextMenu={(event) => event.preventDefault()}
    >
      {branchBar}
      {branchNotice}
      {isEmpty ? (
        // `mt-auto` here and `mb-auto` on the composer slot split the free space
        // evenly, centring the pair. Auto margins collapse to 0 once the content
        // outgrows the pane, so a tall composer scrolls instead of being clipped.
        <div className="mt-auto w-full px-3 pt-10 sm:px-6">
          <div className="mx-auto w-full max-w-[760px]">
            <LandingHeading />
            {landingHint !== undefined && (
              <p
                data-selectable
                className="-mt-4 mb-6 text-xs break-words text-muted-foreground"
              >
                {landingHint}
              </p>
            )}
          </div>
        </div>
      ) : turns.length === 0 && isLoading ? (
        // Thread layout with no turns yet: history is still loading. The composer
        // has already slid down, so this fills the space above it until turns land.
        <HistoryLoading />
      ) : turns.length === 0 ? (
        <HistoryEmpty />
      ) : (
        <MessageList
          key={sessionId ?? workspaceId ?? taskId ?? projectId ?? "draft"}
          turns={turns}
          hideInitialUserMessage={hideInitialUserMessage}
          modelChanges={modelChanges}
          userName={userName}
          isResponding={isResponding}
          sessionSetups={sessionSetups}
          taskId={taskId}
          projectId={projectId}
          workspaceId={workspaceId}
          availableCommands={availableCommands ?? NO_COMMANDS}
          conversationNavigation={conversationNavigation}
          located={locatedOperation}
          footer={transcriptFooter}
          branchDivider={branchDivider}
          actions={messageActions}
        />
      )}

      {trailing && !composerVisible && (
        <div data-slot="chat-trailing" className="shrink-0 px-3 pb-1 sm:px-5">
          <div className="mx-auto w-full max-w-[760px]">{trailing}</div>
        </div>
      )}

      <div
        ref={composerSlotRef}
        className={
          composerActions
            ? `relative w-full shrink-0 px-3 ${isEmpty ? "mb-auto pb-10" : "pb-1"}`
            : isEmpty
              ? "relative mb-auto w-full px-3 pb-10 sm:px-6"
              : "relative shrink-0 bg-gradient-to-t from-background via-background to-transparent px-3 pb-4 pt-6 sm:px-5"
        }
      >
        <div className="mx-auto w-full min-w-0 max-w-[760px]">
          {error && (
            <div
              role="alert"
              data-selectable
              className="mb-2.5 flex items-start justify-between gap-3 rounded-lg border border-destructive/25 bg-destructive/5 px-3 py-2.5 text-xs"
            >
              <div className="flex min-w-0 items-start gap-2">
                <IconAlertTriangle
                  className="mt-0.5 size-3.5 shrink-0 text-destructive"
                  aria-hidden="true"
                />
                <div className="min-w-0 space-y-0.5">
                  <p className="font-medium text-destructive">{error}</p>
                  {errorHint && (
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      {errorHint}
                    </p>
                  )}
                </div>
              </div>
              {onRetry && (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-7 shrink-0 gap-1.5 border-destructive/25 bg-background/80 px-2.5 text-xs hover:bg-destructive/10"
                  onClick={onRetry}
                >
                  <IconRefresh className="size-3" aria-hidden="true" />
                  {t("common.retry")}
                </Button>
              )}
            </div>
          )}
          {/* Too narrow for both, the line wraps and the status keeps the place at the composer. */}
          <div
            className={
              composerStatus
                ? "flex flex-wrap items-center gap-x-2"
                : composerActions
                  ? "flex items-center justify-between gap-2"
                  : "contents"
            }
          >
            <SessionInformation
              key={sessionId ?? "new"}
              sessionId={sessionId}
            />
            {composerStatus && <div className="ml-auto">{composerStatus}</div>}
            {composerActions && (
              <div
                data-slot="composer-actions"
                className="flex shrink-0 items-center gap-2"
              >
                {composerActions}
              </div>
            )}
          </div>
          {pendingPermissions.map((request) => (
            <section
              key={request.permissionRequestId}
              className="mb-3 rounded-lg border border-amber-500/30 bg-amber-500/5 p-3"
            >
              <p className="text-xs font-medium">
                {t("chat.permissionRequired")}
              </p>
              <p className="mt-1 text-xs text-muted-foreground">
                {request.toolCall.title ??
                  request.toolCall.kind ??
                  t("chat.permissionFallback")}
              </p>
              <div className="mt-3 flex flex-wrap gap-2">
                {managed ? (
                  <>
                    <p className="w-full break-all text-xs">
                      {t("chat.managed.owner", {
                        title: managedTitle,
                        id: sessionId,
                      })}
                    </p>
                    <details className="w-full min-w-0 text-xs">
                      <summary className="cursor-pointer">
                        {t("chat.managed.details")}
                      </summary>
                      <pre
                        data-selectable
                        className="max-h-56 overflow-auto whitespace-pre-wrap break-all"
                      >
                        {JSON.stringify(request.toolCall, null, 2)}
                      </pre>
                    </details>
                    {request.options.some(
                      (option) => option.kind === "allow_once",
                    ) ? (
                      <Button
                        type="button"
                        size="sm"
                        onClick={() =>
                          onRespondToPermission?.(
                            request.permissionRequestId,
                            request.options.find(
                              (o) => o.kind === "allow_once",
                            )!.optionId,
                          )
                        }
                      >
                        {t("chat.managed.allowOnce")}
                      </Button>
                    ) : (
                      <p className="w-full text-xs">
                        {t("chat.managed.noOnce")}
                      </p>
                    )}
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() =>
                        onRespondToPermission?.(request.permissionRequestId, "")
                      }
                    >
                      {t("chat.managed.deny")}
                    </Button>
                  </>
                ) : (
                  request.options.map((option) => (
                    <Button
                      key={option.optionId}
                      type="button"
                      size="sm"
                      variant={
                        option.kind.startsWith("reject") ? "outline" : "default"
                      }
                      onClick={() =>
                        onRespondToPermission?.(
                          request.permissionRequestId,
                          option.optionId,
                        )
                      }
                    >
                      {option.name}
                    </Button>
                  ))
                )}
              </div>
            </section>
          ))}
          {isResponding && !sessionId && !embedded && (
            <p className="mb-1 px-2 text-xs text-muted-foreground">
              {t("chat.queueWaiting")}
            </p>
          )}
          {sessionId && (
            <GuidanceNotice
              sessionId={sessionId}
              target={!disabled && !sendDisabledHint ? queueTarget : undefined}
            />
          )}
          {queueTarget && sessionId && (
            <FollowUpList
              target={queueTarget}
              key={sessionId}
              sessionId={sessionId}
              blocked={disabled || sendDisabledHint !== undefined}
            />
          )}
          {contextBar && (
            <div
              data-slot="composer-context"
              className="mb-1 flex h-6 items-center px-1"
            >
              {contextBar}
            </div>
          )}
          {/* The hint hangs off a wrapper because a disabled composer swallows the
              pointer events a trigger needs. The wrapper stays mounted whether or not
              there is a hint: swapping it out would remount the composer and throw
              away whatever the user had already typed. Tracking the cursor keeps the
              bubble near the pointer, since the composer spans the whole pane. */}
          {/* Disabling the root rather than only withholding the content is what
              keeps a stale hover from surfacing later: the composer slides out from
              under the pointer when a thread opens, which leaves no pointerleave
              behind, so an enabled tooltip would still believe it is hovered and pop
              open the moment a hint reappears. */}
          {composerVisible && (
            <Tooltip
              trackCursorAxis="both"
              disabled={disabledHint === undefined}
            >
              <TooltipTrigger render={<div />}>
                <Composer
                  managed={managed}
                  allowDocuments={allowDocuments}
                  banner={trailing}
                  taskId={taskId}
                  projectId={projectId}
                  workspaceId={workspaceId}
                  autoFocus
                  onSend={onSend}
                  onSteer={onSteer}
                  onQueue={onQueue}
                  onStop={onStop}
                  isResponding={isResponding}
                  isStreaming={isStreaming || pendingPermissions.length > 0}
                  disabled={disabled}
                  modelSelectorDisabled={modelSelectorDisabled}
                  modelSelectorSessionId={modelSelectorSessionId}
                  discoveryScope={discoveryScope}
                  sendDisabledHint={sendDisabledHint}
                  skills={skills}
                  skillExclusions={skillExclusions}
                  roles={roles}
                  availableCommands={availableCommands}
                  discoveredCommands={discoveredCommands}
                />
              </TooltipTrigger>
              <TooltipContent sideOffset={12}>{disabledHint}</TooltipContent>
            </Tooltip>
          )}
        </div>
      </div>
    </main>
  );
}

/** Fills the thread area while a selected session's history streams in. */
function HistoryLoading() {
  const { t } = useTranslation();
  return (
    <div
      role="status"
      aria-label={t("chat.loadingHistory")}
      className="flex min-h-0 flex-1 animate-in items-center justify-center fade-in duration-500"
    >
      <div className="flex items-center gap-2 text-muted-foreground">
        <IconLoader2 className="size-4 animate-spin" />
        <span className="text-sm">{t("chat.loadingHistory")}</span>
      </div>
    </div>
  );
}

/** Keeps a read-only loaded session in the thread layout when it has no recorded turns. */
function HistoryEmpty() {
  const { t } = useTranslation();
  return (
    <div className="flex min-h-0 flex-1 items-center justify-center text-sm text-muted-foreground">
      {t("chat.emptyHistory")}
    </div>
  );
}
