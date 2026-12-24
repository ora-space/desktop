import { act, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { ChatToolCall } from "@ora/chat";
import type {
  RemoteCall,
  RemoteOperation,
  RemoteSkillState,
} from "@ora/contracts";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { presentRemoteCalls } from "./remote-call";
import { ToolCallBlock } from "./tool-call-block";
import { buildTurnDisplayItems } from "./turn-item-grouping";

const COMMAND: RemoteOperation = {
  id: "operation-1",
  sessionId: "session-1",
  subject: {
    kind: "command",
    command: "make test",
    directory: "/srv/app",
    background: false,
  },
  state: { kind: "exited", end: { kind: "code", value: 0 } },
  processes: [],
  mayRun: false,
  stop: null,
  createdAt: 1000,
  finishedAt: 3000,
};

/** One card as the backend describes it. */
function card(
  call: Partial<RemoteCall>,
  tool: Partial<ChatToolCall> = {},
): ChatToolCall {
  const facts: RemoteCall = {
    tool: "exec",
    server: "Build box",
    operation: null,
    refusal: null,
    belongsTo: null,
    ...call,
  };
  return {
    kind: "toolCall",
    id: "call-1",
    title: "make test",
    toolKind: "execute",
    status: "completed",
    content: [],
    locations: [],
    createdAt: 10,
    updatedAt: 20,
    metadata: { "ora/remote-call": facts },
    ...tool,
  };
}

/** Renders a card the way the conversation does. */
function show(tool: ChatToolCall) {
  const [item] = presentRemoteCalls([tool]);
  if (item?.kind !== "toolCall") throw new Error("the card is hidden");
  const { container } = render(
    <AppI18nProvider>
      <ToolCallBlock tool={item} />
    </AppI18nProvider>,
  );
  const note = (selector: string) =>
    container.querySelector(selector)?.textContent ?? null;
  return {
    machine: note("[data-call-machine]"),
    outcome: note("[data-call-outcome]"),
  };
}

describe("cards of calls on a server", () => {
  beforeEach(async () => {
    await act(() => appI18n.changeLanguage("zh-CN"));
  });

  it("names the server and how the command ended", () => {
    const failed = { kind: "exited", end: { kind: "code", value: 2 } } as const;
    expect(show(card({ operation: { ...COMMAND, state: failed } }))).toEqual({
      machine: "Build box",
      outcome: "退出码 2",
    });
    expect(screen.getByText(/失败/)).toBeVisible();
  });

  it.each([
    ["requested", "已按要求停止"],
    ["timedOut", "超时，已停止"],
    ["connectionUnused", "太久没有连接，已停止"],
    ["server", "被服务器终止"],
  ] as const)("says why a command was ended: %s", (reason, outcome) => {
    const state = {
      kind: "stopped",
      reason,
      end: { kind: "signal", value: 15 },
    } as const;
    expect(show(card({ operation: { ...COMMAND, state } })).outcome).toBe(
      outcome,
    );
  });

  it("points out a change outside the project", () => {
    const operation: RemoteOperation = {
      ...COMMAND,
      subject: { kind: "write", path: "/etc/motd" },
      state: {
        kind: "written",
        realPath: "/etc/motd",
        outsideProject: true,
        created: false,
      },
    };
    expect(show(card({ tool: "write", operation })).outcome).toBe(
      "在项目目录以外",
    );
  });

  it("does not call a refused command failed", () => {
    expect(
      show(card({ refusal: "disconnected" }, { status: "failed" })).outcome,
    ).toBe("未执行：连不上服务器");
    expect(screen.queryByText(/失败/)).toBeNull();
  });

  it("keeps a command running after its call has returned", () => {
    const operation = {
      ...COMMAND,
      state: { kind: "running" },
      finishedAt: null,
    } as const;
    show(card({ operation }));
    expect(screen.getByText(/执行中/)).toBeVisible();
  });

  it.each<[RemoteSkillState, string | null]>([
    [{ kind: "ready", directory: "/home/a/.ora-remote/skills/1" }, null],
    [{ kind: "loading" }, "正在上传到服务器"],
    [
      {
        kind: "loading",
        progress: { sentBytes: 1_468_006, totalBytes: 3_282_533 },
      },
      "正在上传到服务器 44%（1.4 / 3.1 MB）",
    ],
    [{ kind: "removed" }, "没有加载：这个 Skill 已卸载"],
    [
      { kind: "notOffered", reason: "outside_link" },
      "没有加载：目录里有指向目录外的链接",
    ],
    [{ kind: "unreadable", detail: "denied" }, "没有加载：读不了本机上的文件"],
    [{ kind: "uploadFailed", detail: "disk full" }, "上传失败"],
  ])("says what became of a skill: %o", (state, outcome) => {
    const skill = { id: "id-1", name: "notes", state };
    expect(show(card({ tool: "loadSkill", skill })).outcome).toBe(outcome);
  });

  it("does not call a skill failed that waits for the connection", () => {
    const skill = {
      id: "id-1",
      name: "notes",
      state: { kind: "notLoaded" },
    } as const;
    const call = { tool: "loadSkill", skill, refusal: "disconnected" } as const;
    expect(show(card(call, { status: "failed" })).outcome).toBe(
      "没有加载：连不上服务器",
    );
    expect(screen.queryByText(/失败/)).toBeNull();
  });

  it("marks only the agent's own tools as local", () => {
    const local = card({}, { metadata: { "ora/local-call": true } });
    expect(show(local).machine).toBe("本机");
    expect(show(card({}, { metadata: {} })).machine).toBeNull();
  });

  it("leaves out calls that only asked about an earlier one", () => {
    const wait = card(
      { tool: "wait", belongsTo: "operation-1" },
      { id: "call-2" },
    );
    const items = buildTurnDisplayItems(
      [card({ operation: COMMAND }), wait],
      "completed",
    );
    expect(JSON.stringify(items)).not.toContain("call-2");
    expect(items).toHaveLength(1);
  });

  it("gives every load of a skill its own card between files that were read", () => {
    const read = (id: string, call: Partial<RemoteCall>) =>
      card(call, { id, toolKind: "read" });
    const skill = {
      id: "id-1",
      name: "notes",
      state: { kind: "ready", directory: "/home/a/skills/1" },
    } as const;
    const items = buildTurnDisplayItems(
      [
        read("load-1", { tool: "loadSkill", skill }),
        read("load-2", { tool: "loadSkill", skill }),
        read("file-1", { tool: "read" }),
        read("file-2", { tool: "read" }),
      ],
      "streaming",
    );
    expect(items).toMatchObject([
      {
        kind: "activityPhase",
        items: [
          { kind: "toolCall", id: "load-1" },
          { kind: "toolCall", id: "load-2" },
          {
            kind: "activityGroup",
            items: [{ id: "file-1" }, { id: "file-2" }],
          },
        ],
      },
    ]);
  });
});
