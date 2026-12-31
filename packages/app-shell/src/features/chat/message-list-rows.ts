import type {
  ChatModelChange,
  ChatToolCall,
  ChatTurn,
  ChatTurnRetry,
} from "@ora/chat";
import { remoteCall } from "./remote-call";
import {
  buildTurnDisplayItems,
  type DisplayTurnItem,
} from "./turn-item-grouping";
import type { SessionSetupPresentation } from "./session-setup";

/** Below this row count the thread stays fully mounted; jsdom tests never measure a viewport. */
export const MESSAGE_LIST_VIRTUALIZE_MIN_ROWS = 8;

/** Shared by every response row so mounting a window never regroups the turn. */
interface TurnDisplay {
  items: DisplayTurnItem[];
  lastMessageIndex: number;
}

export type MessageListRow =
  | { type: "modelChange"; key: string; modelName: string }
  | {
      type: "branchDivider";
      key: string;
      label: string;
      detail?: string;
    }
  | { type: "user"; key: string; turnIndex: number }
  | ({ type: "sessionSetup"; key: string } & SessionSetupPresentation)
  | {
      type: "display";
      key: string;
      turnIndex: number;
      displayIndex: number;
      display: TurnDisplay;
      responseAnchor: boolean;
    }
  | {
      type: "activityAtom";
      key: string;
      turnIndex: number;
      displayIndex: number;
      atomIndex: number;
      display: TurnDisplay;
      responseAnchor: boolean;
    }
  | {
      type: "turnMeta";
      key: string;
      turnIndex: number;
      display: TurnDisplay;
      responseAnchor: boolean;
    }
  | {
      type: "running";
      key: "running";
      startedAt: number;
      /** Set while the backend has re-sent the streaming turn's prompt after a stall. */
      retry?: ChatTurnRetry;
    }
  | { type: "pad"; key: "pad" };

/** Flattens turns into independently measurable rows so a long live tool list can window. */
export interface BranchDividerPlacement {
  /** Number of leading inherited turns; divider is drawn before this turn index. */
  afterInheritedCount: number;
  inheritedLabel: string;
  startLabel: string;
  detail?: string;
}

/** Flattens turns into independently measurable rows so a long live tool list can window. */
export function buildMessageListRows(
  turns: ChatTurn[],
  modelChanges: ChatModelChange[],
  showRunning: boolean,
  sessionSetups: SessionSetupPresentation[] = [],
  branchDivider?: BranchDividerPlacement,
  hideInitialUserMessage = false,
): MessageListRow[] {
  const rows: MessageListRow[] = [];
  if (branchDivider) {
    rows.push({
      type: "branchDivider",
      key: "branch-divider",
      label:
        branchDivider.afterInheritedCount > 0
          ? branchDivider.inheritedLabel
          : branchDivider.startLabel,
      ...(branchDivider.detail === undefined
        ? {}
        : { detail: branchDivider.detail }),
    });
  }
  for (let turnIndex = 0; turnIndex < turns.length; turnIndex += 1) {
    if (
      branchDivider &&
      branchDivider.afterInheritedCount > 0 &&
      turnIndex === branchDivider.afterInheritedCount
    ) {
      rows.push({
        type: "branchDivider",
        key: "branch-new-start",
        label: branchDivider.startLabel,
      });
    }
    const turn = turns[turnIndex]!;
    for (const change of modelChangesAt(modelChanges, turnIndex)) {
      rows.push({
        type: "modelChange",
        key: `model:${change.id}`,
        modelName: change.modelName,
      });
    }
    if (!hideInitialUserMessage || turnIndex > 0) {
      rows.push({ type: "user", key: `${turn.id}:user`, turnIndex });
    }
    for (const setup of sessionSetups.filter(
      (candidate) => candidate.turnIndex === turnIndex,
    )) {
      rows.push({
        type: "sessionSetup",
        key: `session-setup:${setup.id}`,
        ...setup,
      });
    }
    const showResponse = turn.items.length > 0 || turn.status !== "streaming";
    if (!showResponse) {
      continue;
    }
    const displayItems = buildTurnDisplayItems(turn.items, turn.status);
    const display = {
      items: displayItems,
      lastMessageIndex: displayItems.findLastIndex(
        (item) => item.kind === "message",
      ),
    };
    let responseAnchor = true;
    const markAnchor = (): boolean => {
      if (!responseAnchor) {
        return false;
      }
      responseAnchor = false;
      return true;
    };
    displayItems.forEach((item, displayIndex) => {
      if (item.kind === "activityPhase" && item.live) {
        item.items.forEach((atom, atomIndex) => {
          rows.push({
            type: "activityAtom",
            key: `${turn.id}:atom:${atom.id}`,
            turnIndex,
            displayIndex,
            atomIndex,
            display,
            responseAnchor: markAnchor(),
          });
        });
        return;
      }
      rows.push({
        type: "display",
        key: `${turn.id}:display:${item.id}`,
        turnIndex,
        displayIndex,
        display,
        responseAnchor: markAnchor(),
      });
    });
    if (turn.status !== "streaming") {
      rows.push({
        type: "turnMeta",
        key: `${turn.id}:meta`,
        turnIndex,
        display,
        responseAnchor: markAnchor(),
      });
    }
  }
  for (const change of modelChangesAt(modelChanges, turns.length)) {
    rows.push({
      type: "modelChange",
      key: `model:${change.id}`,
      modelName: change.modelName,
    });
  }
  if (
    branchDivider &&
    branchDivider.afterInheritedCount > 0 &&
    branchDivider.afterInheritedCount === turns.length
  ) {
    rows.push({
      type: "branchDivider",
      key: "branch-new-start",
      label: branchDivider.startLabel,
    });
  }
  const lastTurn = turns.at(-1);
  if (showRunning && lastTurn !== undefined) {
    rows.push({
      type: "running",
      key: "running",
      startedAt: lastTurn.responseStartedAt ?? lastTurn.createdAt,
      ...(lastTurn.status === "streaming" && lastTurn.retry !== undefined
        ? { retry: lastTurn.retry }
        : {}),
    });
  }
  rows.push({ type: "pad", key: "pad" });
  return rows;
}

/** Selects the switches recorded after a given number of turns. */
export function modelChangesAt(
  modelChanges: ChatModelChange[],
  turnCount: number,
): ChatModelChange[] {
  return modelChanges.filter((change) => change.afterTurnCount === turnCount);
}

/** Maps a navigator prompt/response id onto the flattened row that should receive the jump. */
export function rowIndexForAnchor(
  rows: MessageListRow[],
  turns: ChatTurn[],
  anchorId: string,
): number {
  const isUser = anchorId.endsWith(":user");
  const turnId = isUser
    ? anchorId.slice(0, -":user".length)
    : anchorId.slice(0, -":response".length);
  const turnIndex = turns.findIndex((turn) => turn.id === turnId);
  if (turnIndex < 0) {
    return -1;
  }
  if (isUser) {
    return rows.findIndex(
      (row) => row.type === "user" && row.turnIndex === turnIndex,
    );
  }
  return rows.findIndex(
    (row) =>
      (row.type === "display" ||
        row.type === "activityAtom" ||
        row.type === "turnMeta") &&
      row.turnIndex === turnIndex,
  );
}

/** Finds the row with the card of an operation on a server. */
export function rowIndexForOperation(
  rows: MessageListRow[],
  turns: ChatTurn[],
  operationId: string,
): number {
  const holdsCard = (item: object): boolean =>
    "kind" in item && item.kind === "toolCall"
      ? remoteCall(item as ChatToolCall)?.operation?.id === operationId
      : [...nested(item, "items"), ...nested(item, "tools")].some(holdsCard);
  return rows.findIndex((row) => {
    if (row.type !== "display" && row.type !== "activityAtom") return false;
    const turn = turns[row.turnIndex]!;
    const item = buildTurnDisplayItems(turn.items, turn.status)[
      row.displayIndex
    ];
    if (item === undefined) return false;
    if (row.type === "display") return holdsCard(item);
    return (
      item.kind === "activityPhase" && holdsCard(item.items[row.atomIndex]!)
    );
  });
}

function nested(item: object, key: "items" | "tools"): object[] {
  const value = (item as Record<string, unknown>)[key];
  return Array.isArray(value) ? (value as object[]) : [];
}

/** Placeholder heights until `measureElement` replaces them with the real card size. */
export function estimateMessageListRowSize(row: MessageListRow): number {
  switch (row.type) {
    case "modelChange":
      return 56;
    case "branchDivider":
      return 48;
    case "user":
      return 88;
    case "sessionSetup":
      return 48;
    case "display":
      return 140;
    case "activityAtom":
      return 48;
    case "turnMeta":
      return 28;
    case "running":
      return 56;
    case "pad":
      return 32;
  }
}
