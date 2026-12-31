import { fireEvent, render, waitFor } from "@testing-library/react";
import { createChatStore, type ChatToolCall, type ChatTurn } from "@ora/chat";
import { describe, expect, it, vi } from "vitest";
import "../../../i18n/i18n-instance";
import { PlatformProvider } from "../../../platform";
import {
  createTestClient,
  type TestHandlers,
} from "../../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../../test/hook-harness";
import { emptyFilesHandlers } from "../../../test/memory/files";
import {
  addServerProject,
  createRemoteProjectMemory,
  remoteProjectHandlers,
} from "../../../test/memory/remote-projects";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../../test/memory/workspaces";
import { createStubPlatform } from "../../../test/stub-platform";
import { TaskChangesNavigationProvider } from "../../diff/task-changes-navigation";
import { MessageList } from "../message-list";

const UPPER = "src/Foo.ts";
const LOWER = "src/foo.ts";
/** A bare name says nothing about the directory, so only the index can lead to the file. */
const MENTIONS = [UPPER, LOWER, "Foo.ts", "foo.ts"];

/** A finished tool call; each case adds only the evidence it is about. */
function tool(id: string, evidence: Partial<ChatToolCall>): ChatToolCall {
  return {
    kind: "toolCall",
    id,
    title: "Tool",
    toolKind: "read",
    status: "completed",
    content: [],
    locations: [],
    createdAt: 1,
    updatedAt: 2,
    ...evidence,
  };
}

const read = (path: string) => tool(`read-${path}`, { locations: [{ path }] });
const edit = (path: string) =>
  tool(`edit-${path}`, {
    toolKind: "edit",
    content: [{ type: "diff", path, oldText: "a", newText: "b" }],
  });
const search = (...paths: string[]) =>
  tool("search", {
    toolKind: "search",
    content: [
      { type: "content", content: { type: "text", text: paths.join("\n") } },
    ],
  });

/** One turn that used the tools and then mentions both files, each by path and by name. */
function turn(tools: ChatToolCall[]): ChatTurn {
  return {
    id: "turn-1",
    userMessage: {
      kind: "message",
      id: "user",
      role: "user",
      content: "compare",
      createdAt: 1,
    },
    items: [
      ...tools,
      {
        kind: "message",
        id: "assistant",
        role: "assistant",
        content: MENTIONS.map((mention) => `\`${mention}\``).join(" and "),
        createdAt: 3,
      },
    ],
    status: "completed",
    stopReason: null,
    error: null,
    createdAt: 1,
  };
}

/**
 * Shows the turn in a project and presses the links, in the order they are mentioned. Returns
 * the opened paths. `targets` are the files the links name once the project directory is known.
 */
async function pressLinks(
  place: "server" | "local",
  tools: ChatToolCall[],
  targets: string[],
) {
  const state = {
    ...createWorkspaceMemory(),
    remote: createRemoteProjectMemory(),
  };
  if (place === "server") addServerProject(state, "p1", "/data/app");
  else state.projects.push({ id: "p1", name: "app" });
  const handlers: TestHandlers = {
    ...workspaceHandlers(state),
    ...remoteProjectHandlers(state),
    ...emptyFilesHandlers(),
  };
  const { workspaces } = await handlers.listWorkspaces!({});
  const client = createTestClient(handlers);
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const opened: string[] = [];
  const resolveWorkspaceCwd = vi.fn(async () => "/data/app");
  const platform = createStubPlatform();
  const { container } = render(
    <Wrapper>
      <PlatformProvider
        adapter={{
          ...platform,
          locationActions: { ...platform.locationActions, resolveWorkspaceCwd },
        }}
      >
        <TaskChangesNavigationProvider
          onOpenDiff={(path) => opened.push(`edited ${path}`)}
          onOpenWorkspaceFile={(path) => opened.push(path)}
        >
          <MessageList
            projectId="p1"
            workspaceId={workspaces[0]!.id}
            turns={[turn(tools)]}
            userName="Ada"
            isResponding={false}
          />
        </TaskChangesNavigationProvider>
      </PlatformProvider>
    </Wrapper>,
  );
  const links = () =>
    MENTIONS.map((mention) =>
      [...container.querySelectorAll("p button")].find(
        (button) => button.textContent === mention,
      ),
    );
  // Whether the project is on a server is known only after the first render.
  await waitFor(() =>
    expect(links().map((link) => link?.getAttribute("title"))).toEqual(targets),
  );
  if (place === "local")
    await waitFor(() => expect(resolveWorkspaceCwd).toHaveResolved());
  for (const link of links()) fireEvent.click(link!);
  return opened;
}

describe("chat links to files whose names differ only in case", () => {
  it.each([
    ["read, upper case first", [read(UPPER), read(LOWER)]],
    ["read, lower case first", [read(LOWER), read(UPPER)]],
    ["listed by one tool, upper case first", [search(UPPER, LOWER)]],
    ["listed by one tool, lower case first", [search(LOWER, UPPER)]],
  ])("opens each file of a server project: %s", async (_, tools) => {
    const files = [UPPER, LOWER, UPPER, LOWER];
    expect(await pressLinks("server", tools, files)).toEqual(files);
  });

  it("does not take one file of a server project for the edited other one", async () => {
    expect(
      await pressLinks(
        "server",
        [edit(UPPER), read(LOWER)],
        [UPPER, LOWER, UPPER, LOWER],
      ),
    ).toEqual([`edited ${UPPER}`, LOWER, `edited ${UPPER}`, LOWER]);
  });

  it.each([
    [LOWER, [read(UPPER), read(LOWER)]],
    [UPPER, [read(LOWER), read(UPPER)]],
  ])(
    "keeps treating both spellings as one file on this computer: %s",
    async (last, tools) => {
      const files = [last, last, last, last];
      expect(await pressLinks("local", tools, files)).toEqual(files);
    },
  );
});
