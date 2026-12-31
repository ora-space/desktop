import { VersionSwitcher } from "./version-switcher";
import { memo, useEffect, useMemo, useState, type ReactNode } from "react";
import { IconGitBranch, IconWifi } from "@tabler/icons-react";
import { Button } from "@ora/ui";
import { useTranslation } from "react-i18next";
import { AgentActivityDots } from "../../components/agent-activity-dots";
import { AnchorHighlight } from "./anchor-highlight";
import { NonTextItemView } from "./activity-phase";
import {
  extractUserImages,
  hasUnrestorableFileAttachments,
} from "./branch-helpers";
import { InlineMessageEditor } from "./inline-message-editor";
import {
  ChatLinkContext,
  type ChatLinkContextValue,
} from "./chat-link/context";
import { HostNotes } from "./host-notes";
import { isWrittenByUser } from "./latest-operations";
import { MessageBubble } from "./message-bubble";
import {
  DisplayTurnItemView,
  TurnEnding,
  TurnTotalDuration,
} from "./response-turn";
import { TurnDiffSummary } from "./turn-diff-summary";
import type { ChatTurn, ChatTurnRetry } from "@ora/chat";
import type { MessageListRow } from "./message-list-rows";
import { useElapsedDuration } from "./elapsed-clock";
import { formatClock, formatElapsedDuration } from "../../lib/format";
import type * as acp from "@agentclientprotocol/sdk";
import type { SessionSetupPresentation } from "./session-setup";

/** Word rotation cadence — slow enough to read each phrase, quick enough to feel alive. */
const RUNNING_WORD_INTERVAL_MS = 5000;
/** Jitter applied to each rotation so the cadence doesn't feel metronomic (golden ratio, in ms). */
const RUNNING_WORD_JITTER_MS = 618;

export interface MessageActionsProps {
  editingTurnId?: string | null;
  editingInitialText?: string;
  editingInitialImages?: acp.ImageContent[];
  editingError?: string | null;
  editingDisabled?: boolean;
  actionsDisabled?: boolean;
  onStartEdit?: (turn: ChatTurn) => void;
  onCancelEdit?: () => void;
  onSubmitEdit?: (text: string, images: acp.ImageContent[]) => void;
  onBranchAfterTurn?: (turn: ChatTurn) => void;
}

interface MessageListRowViewProps extends MessageActionsProps {
  row: MessageListRow;
  turns: ChatTurn[];
  userName: string;
  availableCommands: acp.AvailableCommand[];
  chatLinkForTurn: (turnIndex: number) => ChatLinkContextValue | null;
}

/** One independently measurable thread row (prompt, activity, reply, or chrome). */
export const MessageListRowView = memo(function MessageListRowView({
  row,
  turns,
  userName,
  availableCommands,
  chatLinkForTurn,
  editingTurnId,
  editingInitialText,
  editingInitialImages,
  editingError,
  editingDisabled,
  actionsDisabled,
  onStartEdit,
  onCancelEdit,
  onSubmitEdit,
  onBranchAfterTurn,
}: MessageListRowViewProps) {
  const { t } = useTranslation();
  switch (row.type) {
    case "modelChange":
      return <ModelChangeDivider modelName={row.modelName} />;
    case "branchDivider":
      return (
        <div
          role="separator"
          data-branch-divider
          className="flex items-center gap-3 py-3"
        >
          <span className="h-px flex-1 bg-border" />
          <span className="flex flex-col items-center text-center text-xs text-muted-foreground">
            <span className="whitespace-nowrap">{row.label}</span>
            {row.detail && (
              <span className="whitespace-nowrap text-[11px] opacity-80">
                {row.detail}
              </span>
            )}
          </span>
          <span className="h-px flex-1 bg-border" />
        </div>
      );
    case "user": {
      const turn = turns[row.turnIndex];
      if (turn === undefined) {
        return null;
      }
      const editing = editingTurnId === turn.id;
      return (
        <div data-turn-anchor={turn.id}>
          <div data-turn-user data-conversation-anchor={`${turn.id}:user`}>
            <HostNotes notes={turn.userMessage.hostNotes ?? []} />
            {editing && onCancelEdit && onSubmitEdit ? (
              <InlineMessageEditor
                original={turn.userMessage}
                initialText={editingInitialText ?? turn.userMessage.content}
                initialImages={
                  editingInitialImages ?? extractUserImages(turn.userMessage)
                }
                hasUnrestorableFiles={hasUnrestorableFileAttachments(
                  turn.userMessage,
                )}
                disabled={editingDisabled}
                error={editingError}
                onCancel={onCancelEdit}
                onSubmit={onSubmitEdit}
              />
            ) : (
              isWrittenByUser(turn) && (
                <MessageBubble
                  message={turn.userMessage}
                  userName={userName}
                  availableCommands={availableCommands}
                  onEdit={
                    onStartEdit &&
                    (turn.userMessageSeq !== undefined ||
                      turn.status !== "streaming")
                      ? () => onStartEdit(turn)
                      : undefined
                  }
                  editDisabled={actionsDisabled}
                />
              )
            )}
            {/* A turn that only brought news of Ora has no message to edit, and so no versions. */}
            {!editing && isWrittenByUser(turn) && (
              <VersionSwitcher
                turn={row.turnIndex + 1}
                seq={turn.userMessageSeq}
              />
            )}
            {turn.guidance?.map((g) => (
              <div
                key={g.messageId}
                className="mt-2 max-w-full whitespace-pre-wrap break-words rounded-lg bg-muted px-3 py-2 text-sm"
              >
                <div className="text-xs text-muted-foreground">
                  {t("chat.steer.injected")}
                </div>
                {g.text}
              </div>
            ))}
          </div>
        </div>
      );
    }
    case "sessionSetup":
      return <SessionSetupIndicator setup={row} />;
    case "display": {
      const turn = turns[row.turnIndex];
      if (turn === undefined) {
        return null;
      }
      const item = row.display.items[row.displayIndex];
      if (item === undefined) {
        return null;
      }
      return (
        <ResponseRow
          rowKey={row.key}
          turn={turn}
          chatLink={chatLinkForTurn(row.turnIndex)}
          responseAnchor={row.responseAnchor}
        >
          <DisplayTurnItemView
            item={item}
            turn={turn}
            userName={userName}
            displayIndex={row.displayIndex}
            displayCount={row.display.items.length}
            durationMs={
              row.displayIndex === row.display.lastMessageIndex
                ? turn.durationMs
                : undefined
            }
          />
        </ResponseRow>
      );
    }
    case "activityAtom": {
      const turn = turns[row.turnIndex];
      if (turn === undefined) {
        return null;
      }
      const phase = row.display.items[row.displayIndex];
      if (phase?.kind !== "activityPhase") {
        return null;
      }
      const atom = phase.items[row.atomIndex];
      if (atom === undefined) {
        return null;
      }
      const lastAtom = row.atomIndex === phase.items.length - 1;
      const lastPhase = row.displayIndex === row.display.items.length - 1;
      return (
        <ResponseRow
          rowKey={row.key}
          turn={turn}
          chatLink={chatLinkForTurn(row.turnIndex)}
          responseAnchor={row.responseAnchor}
        >
          <NonTextItemView
            item={atom}
            turnStatus={turn.status}
            isLatestActivity={lastPhase && lastAtom}
          />
        </ResponseRow>
      );
    }
    case "turnMeta": {
      const turn = turns[row.turnIndex];
      if (turn === undefined) {
        return null;
      }
      return (
        <ResponseRow
          rowKey={row.key}
          turn={turn}
          chatLink={chatLinkForTurn(row.turnIndex)}
          responseAnchor={row.responseAnchor}
        >
          <TurnEnding turn={turn} />
          {row.display.lastMessageIndex < 0 && (
            <TurnTotalDuration durationMs={turn.durationMs} />
          )}
          <TurnDiffSummary turn={turn} />
          {onBranchAfterTurn &&
            turn.status === "completed" &&
            !actionsDisabled && (
              <div className="pt-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => onBranchAfterTurn(turn)}
                >
                  <IconGitBranch className="size-3.5" />
                  {t("chat.branch.branchFromTurn")}
                </Button>
              </div>
            )}
        </ResponseRow>
      );
    }
    case "running":
      return <RunningIndicator startedAt={row.startedAt} retry={row.retry} />;
    case "pad":
      return <div className="h-8" />;
  }
});

/** Separates provider setup or handoff from the response turn that follows it. */
function SessionSetupIndicator({ setup }: { setup: SessionSetupPresentation }) {
  const { t } = useTranslation();
  const duration = formatElapsedDuration(
    useElapsedDuration(
      setup.startedAt,
      setup.status === "connecting" ? undefined : setup.durationMs,
    ),
  );
  const label = t(`chat.sessionSetup.${setup.status}`);
  const completedAt =
    setup.status === "connecting"
      ? undefined
      : setup.startedAt + setup.durationMs;
  return (
    <p
      className="py-1 text-xs text-muted-foreground"
      role="status"
      aria-label={label}
    >
      {completedAt === undefined
        ? label
        : `${formatClock(completedAt)} · ${label}`}
      {duration !== null &&
        ` · ${t(
          setup.status === "connecting" ? "chat.elapsedTime" : "chat.totalTime",
        )} ${duration}`}
    </p>
  );
}

function ResponseRow({
  rowKey,
  turn,
  chatLink,
  responseAnchor,
  children,
}: {
  /** Finds the row again to jump to it. */
  rowKey: string;
  turn: ChatTurn;
  chatLink: ChatLinkContextValue | null;
  responseAnchor: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const framed = responseAnchor ? (
    <section
      data-row={rowKey}
      aria-label={t("chat.assistantReplied")}
      data-turn-response
      data-conversation-anchor={`${turn.id}:response`}
      className="relative overflow-visible rounded-xl py-1.5"
    >
      <AnchorHighlight />
      <div className="min-w-0 space-y-2.5">{children}</div>
    </section>
  ) : (
    <div data-row={rowKey} className="min-w-0 space-y-2.5 py-1.5">
      {children}
    </div>
  );
  return (
    <ChatLinkContext.Provider value={chatLink}>
      {framed}
    </ChatLinkContext.Provider>
  );
}

/**
 * Marks where the answering model changed, so replies above and below a divider
 * are not mistaken for the work of one model.
 */
function ModelChangeDivider({ modelName }: { modelName: string }) {
  const { t } = useTranslation();
  return (
    <div
      role="separator"
      aria-label={t("chat.modelChange", { model: modelName })}
      className="flex items-center gap-3 py-4"
    >
      <span className="h-px flex-1 bg-border" />
      <span className="whitespace-nowrap text-xs text-muted-foreground">
        {t("chat.modelChange", { model: modelName })}
      </span>
      <span className="h-px flex-1 bg-border" />
    </div>
  );
}

/**
 * A playful "still working" line pinned to the foot of the live turn.
 *
 * Unlike the old typing dots, this stays for the whole response — through every
 * tool call and the quiet gaps between them — so the thread never looks frozen
 * while the agent is busy. The nine-dot grid carries the motion; the rotating
 * phrase reassures that time is passing rather than that anything has stalled.
 */
function RunningIndicator({
  startedAt,
  retry,
}: {
  startedAt: number;
  retry?: ChatTurnRetry;
}) {
  const { t } = useTranslation();
  const words = useMemo(
    () =>
      t("chat.runningWords")
        .split("|")
        .map((word) => word.trim())
        .filter(Boolean),
    [t],
  );
  const [index, setIndex] = useState(0);

  useEffect(() => {
    if (
      words.length <= 1 ||
      window.matchMedia("(prefers-reduced-motion: reduce)").matches
    )
      return;
    let timer: ReturnType<typeof setTimeout>;
    const scheduleNext = () => {
      const delay =
        RUNNING_WORD_INTERVAL_MS +
        (Math.random() * 2 - 1) * RUNNING_WORD_JITTER_MS;
      timer = setTimeout(() => {
        setIndex((current) => (current + 1) % words.length);
        scheduleNext();
      }, delay);
    };
    scheduleNext();
    return () => clearTimeout(timer);
  }, [words]);

  // The retry count replaces the rotating phrase and a slowly breathing Wi-Fi
  // icon replaces the dots: the agent is unreachable rather than working, and
  // the elapsed time keeps counting from the original send so the wait reads
  // as one turn.
  const word =
    retry === undefined
      ? (words[index % words.length] ?? words[0] ?? "")
      : t("chat.turnRetrying", {
          retry: retry.retry,
          maxRetries: retry.maxRetries,
        });
  const elapsed = formatElapsedDuration(
    useElapsedDuration(startedAt, undefined),
  );
  return (
    <div
      className="flex items-center gap-3 py-4"
      role="status"
      aria-label={t("chat.typing")}
    >
      <span className="flex size-6 shrink-0 items-center justify-center text-muted-foreground">
        {retry === undefined ? (
          <AgentActivityDots
            label={t("common.running")}
            dotClassName="size-[3.5px]"
          />
        ) : (
          <IconWifi
            role="img"
            aria-label={t("chat.turnRetryUnreachable")}
            className="size-4 animate-retry-pulse"
          />
        )}
      </span>
      {/* Keyed so each phrase crossfades in as the rotation advances. */}
      <span
        key={word}
        className="animate-in text-sm text-muted-foreground fade-in duration-500"
      >
        {word}
        {elapsed !== null && ` · ${t("chat.elapsedTime")} ${elapsed}`}
      </span>
    </div>
  );
}
