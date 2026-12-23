import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatHostNote, ChatTurn, ChatTurnItem } from "@ora/chat";
import type { RemoteOperation } from "@ora/contracts";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import {
  endedCommand,
  newsMetadata,
  serverCall,
  serverCommand,
} from "../../test/memory/remote-operations";
import { HostNotes } from "./host-notes";
import { withLatestOperations } from "./latest-operations";
import { OperationNavigation } from "./operation-notes";
import {
  buildMessageListRows,
  rowIndexForOperation,
} from "./message-list-rows";
import { remoteCall } from "./remote-call";

/** A finished turn in which the user said `content` and Ora added `notes`. */
function turn(
  id: string,
  items: ChatTurnItem[],
  notes: ChatHostNote[] = [],
  content = "",
): ChatTurn {
  return {
    id,
    userMessage: {
      kind: "message",
      id: `${id}-user`,
      role: "user",
      content,
      hostNotes: notes,
      createdAt: 1,
    },
    items,
    status: "completed",
    stopReason: "end_turn",
    error: null,
    createdAt: 1,
  };
}

function note(operation: RemoteOperation, output = ""): ChatHostNote {
  return {
    text: `[Ora] about ${operation.id}`,
    metadata: newsMetadata(operation, output),
  };
}

/** The card of the first call of a turn. */
function firstCard(turns: ChatTurn[]) {
  const item = turns[0]?.items[0];
  if (item?.kind !== "toolCall") throw new Error("there is no card");
  return { operation: remoteCall(item)?.operation, content: item.content };
}

describe("cards of commands that go on after their turn", () => {
  const started = serverCall({ operation: serverCommand() });

  it("follow Ora's list", () => {
    const turns = [turn("t1", [started], [], "test it")];
    expect(withLatestOperations(turns, [])).toBe(turns);
    const [updated] = withLatestOperations(turns, [endedCommand()]);
    expect(firstCard([updated!]).operation).toEqual(endedCommand());
    // The recorded conversation itself is never touched.
    expect(firstCard(turns).operation).toEqual(serverCommand());
  });

  it("show the output that a later message or call brought", () => {
    const told = turn("t2", [], [note(endedCommand(), "all passed")]);
    const text = (value: string) => [
      { type: "content", content: { type: "text", text: value } },
    ];
    const first = turn("t1", [started], [], "test it");
    expect(
      firstCard(withLatestOperations([first, told], [endedCommand()])).content,
    ).toEqual(text("all passed"));

    const waited = serverCall(
      { tool: "wait", belongsTo: "operation-1" },
      { id: "call-2", content: text("half way") as never },
    );
    const later = turn("t3", [waited], [], "and?");
    expect(
      firstCard(withLatestOperations([first, later], [serverCommand()]))
        .content,
    ).toEqual(text("half way"));
  });

  it("can be found from the message about them", () => {
    const turns = [
      turn("t1", [started], [], "test it"),
      turn("t2", [], [note(endedCommand())]),
    ];
    const rows = buildMessageListRows(turns, [], false);
    const row = rows[rowIndexForOperation(rows, turns, "operation-1")];
    expect(row).toMatchObject({ type: "display", turnIndex: 0 });
    expect(rowIndexForOperation(rows, turns, "another")).toBe(-1);
  });
});

describe("what Ora told the agent", () => {
  beforeEach(async () => {
    await appI18n.changeLanguage("zh-CN");
  });

  function show(notes: ChatHostNote[]) {
    const navigate = vi.fn();
    render(
      <AppI18nProvider>
        <OperationNavigation.Provider value={navigate}>
          <HostNotes notes={notes} />
        </OperationNavigation.Provider>
      </AppI18nProvider>,
    );
    return navigate;
  }

  it("is closed at first, opens to the exact text and leads to the command", async () => {
    const navigate = show([note(endedCommand())]);
    expect(screen.queryByText(/告诉了 Agent/)).toBeNull();
    expect(screen.queryByText("[Ora] about operation-1")).toBeNull();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "make test" }));
    expect(navigate).toHaveBeenCalledWith("operation-1");
    await user.click(
      screen.getByRole("button", { name: "显示发给 Agent 的内容" }),
    );
    expect(screen.getByText("[Ora] about operation-1")).toBeVisible();
  });

  it("has a title when there is more than one, and says how each one stood", () => {
    const failed = endedCommand({
      id: "operation-2",
      state: { kind: "exited", end: { kind: "code", value: 2 } },
    });
    show([note(serverCommand()), note(failed)]);
    expect(
      screen.getByText("Ora 告诉了 Agent 服务器上的 2 件事"),
    ).toBeVisible();
    expect(screen.getByText("仍在运行 · 后台")).toBeVisible();
    expect(screen.getByText("已结束 · 后台 · 退出码 2")).toBeVisible();
  });

  it("tells of a server that can be used again and what was not done", () => {
    const missed = (usable: boolean): ChatHostNote => ({
      text: "[Ora] about the server",
      metadata: {
        "ora/remote-news": {
          server: "server-b",
          topic: {
            kind: "missedCalls",
            calls: [{ tool: "read", subject: "/srv/app/main.rs" }],
            usable,
          },
        },
      },
    });
    show([missed(true), missed(false)]);
    expect(
      screen.getByText("服务器又可以用了 · 1 次调用没有执行"),
    ).toBeVisible();
    expect(screen.getByText("服务器仍不可用 · 1 次调用没有执行")).toBeVisible();
  });
});
