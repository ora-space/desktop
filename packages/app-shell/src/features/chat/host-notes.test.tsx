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

  it("opens to the exact text wherever it is clicked, and leads to the command", async () => {
    const navigate = show([note(endedCommand())]);
    expect(screen.queryByText("[Ora] about operation-1")).toBeNull();
    const user = userEvent.setup();
    await user.click(screen.getByText("make test"));
    expect(screen.getByText("[Ora] about operation-1")).toBeVisible();
    expect(navigate).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "定位到这条命令" }));
    expect(navigate).toHaveBeenCalledWith("operation-1");
    await user.click(screen.getByText("收到消息：后台命令已结束"));
    expect(screen.queryByText("[Ora] about operation-1")).toBeNull();
  });

  it("puts messages that came together in one line, which opens to each of them", async () => {
    const failed = endedCommand({
      id: "operation-2",
      state: { kind: "exited", end: { kind: "code", value: 2 } },
    });
    const lost = endedCommand({
      id: "operation-3",
      state: { kind: "unknown", cause: "recordDamaged" },
    });
    show([note(serverCommand()), note(failed), note(lost)]);
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(screen.getByText("1 项结果未知")).toBeVisible();
    const user = userEvent.setup();
    await user.click(screen.getByText("收到 3 条消息"));
    expect(screen.getByText("后台命令仍在运行")).toBeVisible();
    expect(screen.getByText("后台命令结果未知")).toBeVisible();
    await user.click(screen.getByText("后台命令已结束 · 退出码 2"));
    expect(screen.getByText("[Ora] about operation-2")).toBeVisible();
    expect(screen.queryByText("[Ora] about operation-1")).toBeNull();
    await user.click(screen.getByText("收到 3 条消息"));
    expect(screen.queryByText("后台命令仍在运行")).toBeNull();
  });

  it("points out a change outside the project, however briefly the agent was told", async () => {
    const written = (id: string, outsideProject: boolean) =>
      endedCommand({
        id,
        subject: { kind: "write", path: `/etc/${id}` },
        state: {
          kind: "written",
          realPath: `/etc/${id}`,
          outsideProject,
          created: false,
        },
      });
    const full =
      "[Ora] Result of the write /etc/operation-1\nChanged /etc/operation-1. It is outside the project directory.";
    const brief =
      "[Ora] Operation operation-2: written, outside the project directory. Get the rest with remote_wait.";
    show([
      { text: full, metadata: newsMetadata(written("operation-1", true)) },
      { text: brief, metadata: newsMetadata(written("operation-2", true)) },
      note(written("operation-3", false)),
    ]);
    const user = userEvent.setup();
    await user.click(screen.getByText("收到 3 条消息"));
    const outside = screen.getAllByText("文件已写入 · 在项目目录以外");
    expect(outside).toHaveLength(2);
    expect(screen.getByText("文件已写入")).toBeVisible();
    await user.click(outside[1]!);
    expect(screen.getByText(brief)).toBeVisible();
  });

  it("says in the line of a single message that a change is outside the project", () => {
    const operation = endedCommand({
      subject: { kind: "write", path: "/etc/motd" },
      state: {
        kind: "written",
        realPath: "/etc/motd",
        outsideProject: true,
        created: true,
      },
    });
    show([note(operation)]);
    expect(
      screen.getByText("收到消息：文件已写入 · 在项目目录以外"),
    ).toBeVisible();
    expect(screen.getByText("/etc/motd")).toBeVisible();
  });

  it("tells of a server that can be used again and what was not done", async () => {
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
    show([missed(true)]);
    expect(
      screen.getByText("收到消息：服务器又可以用了 · 1 次调用没有执行"),
    ).toBeVisible();
    show([missed(true), missed(false)]);
    await userEvent.setup().click(screen.getByText("收到 2 条消息"));
    expect(screen.getByText("服务器仍不可用 · 1 次调用没有执行")).toBeVisible();
  });
});
