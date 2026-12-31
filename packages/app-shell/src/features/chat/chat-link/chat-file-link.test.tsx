import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { PlatformProvider, type PlatformAdapter } from "../../../platform";
import { describe, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../../i18n/i18n";
import { createStubPlatform } from "../../../test/stub-platform";
import { TaskChangesNavigationProvider } from "../../diff/task-changes-navigation";
import type { FileNavigationLocation } from "../../diff/task-changes-navigation-context";
import type { SessionArtifactIndex } from "./artifact-index";
import { ChatFileLink } from "./chat-file-link";
import { ChatLinkContext } from "./context";

const index: SessionArtifactIndex = {
  edited: ["src/main.rs"],
  referenced: ["src/lib.rs"],
};

function desktopPlatform(
  openDocument = vi.fn().mockResolvedValue(undefined),
): PlatformAdapter {
  return {
    ...createStubPlatform(),
    locationActions: {
      resolveTaskCwd: async () => "C:/repo",
      resolveWorkspaceCwd: async () => "C:/repo",
      open: vi.fn(),
      openDocument,
    },
  };
}

/** Lets `resolveTaskCwd` settle so CI's stderr-as-failure gate stays quiet. */
async function flushDesktopCwd() {
  await act(async () => {
    await Promise.resolve();
  });
}

async function renderFileLink(
  raw: string,
  options?: {
    platform?: PlatformAdapter;
    source?: "inline-code" | "href";
    filesScope?: "pending" | "unavailable";
    openDiff?: (path: string, location?: FileNavigationLocation) => void;
    openWorkspaceFile?: (
      path: string,
      location?: FileNavigationLocation,
    ) => void;
    cwd?: string | null;
    onServer?: boolean;
  },
) {
  const openDiff = options?.openDiff ?? vi.fn();
  const openWorkspaceFile = options?.openWorkspaceFile ?? vi.fn();
  const view = render(
    <PlatformProvider adapter={options?.platform ?? createStubPlatform()}>
      <AppI18nProvider>
        <TaskChangesNavigationProvider
          filesScope={options?.filesScope}
          onOpenDiff={openDiff}
          onOpenWorkspaceFile={openWorkspaceFile}
        >
          <ChatLinkContext.Provider
            value={{
              index,
              taskId: "task-1",
              cwd:
                options !== undefined && "cwd" in options
                  ? options.cwd
                  : "C:/repo",
              onServer: options?.onServer,
            }}
          >
            <ChatFileLink source={options?.source ?? "inline-code"} raw={raw}>
              {raw}
            </ChatFileLink>
          </ChatLinkContext.Provider>
        </TaskChangesNavigationProvider>
      </AppI18nProvider>
    </PlatformProvider>,
  );
  await flushDesktopCwd();
  return { ...view, openDiff, openWorkspaceFile };
}

describe("ChatFileLink", () => {
  it("offers only the server path for a file on a server", async () => {
    const platform = desktopPlatform();
    const documentAction = vi.fn(async () => ({
      kind: "file" as const,
      revision: "1",
    }));
    await renderFileLink("src/main.rs", {
      platform: {
        ...platform,
        locationActions: { ...platform.locationActions, documentAction },
      },
      cwd: "/data/app",
      onServer: true,
    });

    fireEvent.contextMenu(screen.getByRole("button", { name: /main\.rs/ }));

    const items = await screen.findAllByRole("menuitem");
    expect(items.map((item) => item.textContent)).toEqual(["复制路径"]);
    // A file of this computer that happens to have the same path is not looked at.
    expect(documentAction).not.toHaveBeenCalled();
  });

  it.each(["pending", "unavailable"] as const)(
    "renders file paths as plain code when Files is %s",
    async (filesScope) => {
      await renderFileLink("src/lib.rs", { filesScope });
      expect(screen.getByText("src/lib.rs").tagName).toBe("CODE");
      expect(screen.queryByRole("button")).toBeNull();
    },
  );

  it.each(["pending", "unavailable"] as const)(
    "only reveals an absolute citation when Files is %s",
    async (filesScope) => {
      const platform = desktopPlatform();
      const { openWorkspaceFile } = await renderFileLink(
        "C:/repo/src/lib.rs:4",
        { platform, filesScope },
      );
      const button = screen.getByRole("button");
      fireEvent.contextMenu(button);
      const reveal = await screen.findByRole("menuitem", {
        name: /文件管理器|Explorer/,
      });
      expect(screen.getAllByRole("menuitem")).toHaveLength(1);
      fireEvent.click(reveal);
      fireEvent.click(button);
      expect(platform.locationActions.openDocument).toHaveBeenCalledTimes(2);
      expect(platform.locationActions.openDocument).toHaveBeenCalledWith(
        "C:/repo/src/lib.rs",
        "explorer",
      );
      expect(platform.locationActions.open).not.toHaveBeenCalled();
      expect(openWorkspaceFile).not.toHaveBeenCalled();
    },
  );

  it("reveals the original absolute Markdown target without probing file contents", async () => {
    const platform = desktopPlatform();
    const documentAction = vi.fn();
    await renderFileLink("file:///C:/repo/src/lib.rs#L4", {
      source: "href",
      filesScope: "unavailable",
      platform: {
        ...platform,
        locationActions: { ...platform.locationActions, documentAction },
      },
    });
    fireEvent.contextMenu(screen.getByRole("button"));
    fireEvent.click(
      await screen.findByRole("menuitem", { name: /文件管理器|Explorer/ }),
    );
    expect(platform.locationActions.openDocument).toHaveBeenCalledWith(
      "C:/repo/src/lib.rs",
      "explorer",
    );
    expect(documentAction).not.toHaveBeenCalled();
  });

  it("keeps absolute paths inert without reveal support", async () => {
    const platform = desktopPlatform();
    await renderFileLink("C:/repo/src/lib.rs", {
      filesScope: "pending",
      platform: {
        ...platform,
        locationActions: {
          ...platform.locationActions,
          canRevealInFileManager: false,
        },
      },
    });
    expect(screen.queryByRole("button")).toBeNull();
  });

  it.each(["pending", "unavailable"] as const)(
    "keeps Changes without a dead Files action when Files is %s",
    async (filesScope) => {
      const { openDiff, openWorkspaceFile } = await renderFileLink(
        "src/main.rs:4",
        { platform: desktopPlatform(), filesScope },
      );
      const button = screen.getByRole("button");
      fireEvent.click(button);
      expect(openDiff).toHaveBeenCalledWith(
        "src/main.rs",
        expect.objectContaining({ line: 4 }),
      );
      fireEvent.contextMenu(button);
      await screen.findByRole("menuitem", { name: /文件管理器|Explorer/ });
      expect(
        screen.queryByRole("menuitem", {
          name: /^(在文件中预览|Preview in Files|在 Ora 中打开|Open in Ora)$/i,
        }),
      ).toBeNull();
      expect(openWorkspaceFile).not.toHaveBeenCalled();
    },
  );

  it("only requests clipboard text after the menu action", async () => {
    const platform = desktopPlatform();
    const documentAction = vi.fn(async (_path: string, action: string) =>
      action === "copyText"
        ? { kind: "text" as const, text: "approved content" }
        : { kind: "file" as const, revision: "1" },
    );
    const user = userEvent.setup();
    await renderFileLink("src/lib.rs", {
      platform: {
        ...platform,
        locationActions: { ...platform.locationActions, documentAction },
      },
    });
    fireEvent.contextMenu(screen.getByRole("button", { name: /lib.rs/ }));
    const copy = await screen.findByRole("menuitem", {
      name: /复制文件内容|Copy file contents/,
    });
    expect(documentAction).toHaveBeenCalledTimes(1);
    await user.click(copy);
    expect(documentAction).toHaveBeenLastCalledWith(
      "C:/repo/src/lib.rs",
      "copyText",
    );
    await waitFor(async () =>
      expect(await navigator.clipboard.readText()).toBe("approved content"),
    );
  });

  it("saves a file only on request and flags a changed document on return", async () => {
    const platform = desktopPlatform();
    let revision = "before";
    const documentAction = vi.fn(async (_path: string, action: string) =>
      action === "saveAs"
        ? { kind: "cancelled" as const }
        : { kind: "file" as const, revision },
    );
    const openDocument = vi.fn().mockResolvedValue(undefined);
    await renderFileLink("src/lib.rs", {
      platform: {
        ...platform,
        locationActions: {
          ...platform.locationActions,
          documentAction,
          openDocument,
        },
      },
    });
    const user = userEvent.setup();
    const button = screen.getByRole("button", { name: /lib.rs/ });
    expect(documentAction).not.toHaveBeenCalled();
    fireEvent.contextMenu(button);
    await user.click(
      await screen.findByRole("menuitem", { name: /另存为|Save as/ }),
    );
    expect(documentAction).toHaveBeenCalledWith("C:/repo/src/lib.rs", "saveAs");
    fireEvent.contextMenu(button);
    await user.click(
      await screen.findByRole("menuitem", { name: /默认应用|default app/ }),
    );
    await waitFor(() => expect(openDocument).toHaveBeenCalledOnce());
    revision = "after";
    fireEvent.focus(window);
    expect(
      await screen.findByText(/文件已变化|File changed/),
    ).toBeInTheDocument();
    fireEvent.contextMenu(button);
    await user.click(
      await screen.findByRole("menuitem", { name: /默认应用|default app/ }),
    );
    await waitFor(() =>
      expect(screen.queryByText(/文件已变化|File changed/)).toBeNull(),
    );
    revision = "again";
    fireEvent.focus(window);
    expect(
      await screen.findByText(/文件已变化|File changed/),
    ).toBeInTheDocument();
  });
  it("continues checking after a temporarily unavailable file returns", async ({
    onTestFinished,
  }) => {
    const platform = desktopPlatform();
    const { toast } = await import("@ora/ui");
    const warning = vi.spyOn(toast, "warning");
    onTestFinished(() => warning.mockRestore());
    let revision: string | null = "first";
    const documentAction = vi.fn(async () =>
      revision === null
        ? { kind: "unavailable" as const }
        : { kind: "file" as const, revision },
    );
    const openDocument = vi.fn().mockResolvedValue(undefined);
    await renderFileLink("src/lib.rs", {
      platform: {
        ...platform,
        locationActions: {
          ...platform.locationActions,
          documentAction,
          openDocument,
        },
      },
    });
    const user = userEvent.setup();
    fireEvent.contextMenu(screen.getByRole("button", { name: /lib.rs/ }));
    await user.click(
      await screen.findByRole("menuitem", { name: /默认应用|default app/ }),
    );
    await waitFor(() => expect(openDocument).toHaveBeenCalledOnce());
    const focus = async () => {
      await act(async () => {
        fireEvent.focus(window);
      });
    };
    revision = null;
    await focus();
    await focus();
    expect(warning).toHaveBeenCalledTimes(1);
    revision = "restored";
    await focus();
    await focus();
    expect(warning).toHaveBeenCalledTimes(2);
  });
  it("does not monitor a failed launch", async () => {
    const platform = desktopPlatform();
    const documentAction = vi.fn(async () => ({
      kind: "file" as const,
      revision: "one",
    }));
    const openDocument = vi.fn().mockRejectedValue(new Error("no handler"));
    await renderFileLink("src/lib.rs", {
      platform: {
        ...platform,
        locationActions: {
          ...platform.locationActions,
          documentAction,
          openDocument,
        },
      },
    });
    const user = userEvent.setup();
    fireEvent.contextMenu(screen.getByRole("button", { name: /lib.rs/ }));
    await user.click(
      await screen.findByRole("menuitem", { name: /默认应用|default app/ }),
    );
    await waitFor(() => expect(openDocument).toHaveBeenCalledOnce());
    documentAction.mockClear();
    fireEvent.focus(window);
    expect(documentAction).not.toHaveBeenCalled();
  });
  it("omits file operations when the host identifies a directory", async () => {
    const platform = desktopPlatform();
    const documentAction = vi.fn(async () => ({ kind: "directory" as const }));
    await renderFileLink("docs/", {
      platform: {
        ...platform,
        locationActions: { ...platform.locationActions, documentAction },
      },
    });
    fireEvent.contextMenu(screen.getByRole("button"));
    await waitFor(() =>
      expect(documentAction).toHaveBeenCalledWith("C:/repo/docs/", "inspect"),
    );
    expect(
      screen.queryByRole("menuitem", {
        name: /另存为|Save as|复制文件内容|Copy file contents/,
      }),
    ).toBeNull();
  });

  it("opens external file URIs via the guarded host without routing to a same-named workspace file", async () => {
    const platform = desktopPlatform();
    const openDocument = vi.fn().mockResolvedValue(undefined);
    const { openDiff, openWorkspaceFile } = await renderFileLink(
      "file:///D:/other%20dir/src/main.rs#L5",
      {
        platform: {
          ...platform,
          locationActions: { ...platform.locationActions, openDocument },
        },
      },
    );
    expect(openDocument).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button"));
    expect(openDocument).toHaveBeenCalledWith("D:/other dir/src/main.rs");
    fireEvent.contextMenu(screen.getByRole("button"));
    await userEvent.click(
      screen.getByRole("menuitem", { name: /文件管理器|Explorer/ }),
    );
    expect(openDocument).toHaveBeenCalledWith(
      "D:/other dir/src/main.rs",
      "explorer",
    );
    expect(openDiff).not.toHaveBeenCalled();
    expect(openWorkspaceFile).not.toHaveBeenCalled();
  });

  it("opens edited files in Changes and referenced files in Files", async () => {
    const user = userEvent.setup();
    const edited = await renderFileLink("src/main.rs");
    await user.click(screen.getByRole("button", { name: /src\/main\.rs/ }));
    expect(edited.openDiff).toHaveBeenCalledWith("src/main.rs", undefined);

    edited.unmount();
    const referenced = await renderFileLink("src/lib.rs");
    await user.click(screen.getByRole("button", { name: /src\/lib\.rs/ }));
    expect(referenced.openWorkspaceFile).toHaveBeenCalledWith(
      "src/lib.rs",
      undefined,
    );
  });

  it("passes a parsed line to openDiff", async () => {
    const user = userEvent.setup();
    const { openDiff } = await renderFileLink("src/main.rs:12");
    await user.click(screen.getByRole("button", { name: /src\/main\.rs/ }));
    expect(openDiff).toHaveBeenCalledWith("src/main.rs", { line: 12 });
  });

  it("passes a parsed line range to openDiff", async () => {
    const user = userEvent.setup();
    const { openDiff } = await renderFileLink("src/main.rs:12-20");
    await user.click(screen.getByRole("button", { name: /src\/main\.rs/ }));
    expect(openDiff).toHaveBeenCalledWith("src/main.rs", {
      line: 12,
      endLine: 20,
    });
  });

  it("keeps commands as plain code", async () => {
    await renderFileLink("cargo test");
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByText("cargo test").tagName).toBe("CODE");
    expect(screen.getByText("cargo test")).toHaveClass("bg-muted/80");
  });

  it("styles a clickable path as a Codex file citation, not a code chip", async () => {
    await renderFileLink("src/main.rs");
    const button = screen.getByRole("button", { name: /src\/main\.rs/ });
    expect(button).toHaveClass("text-sky-700");
    expect(button.className).toContain("decoration-dashed");
    expect(button.className).toContain("hover:underline");
    expect(button.className).not.toContain("bg-muted/80");
    expect(button.querySelector("code")).toHaveClass("text-inherit");
  });

  it("styles a Markdown file href with the same citation chrome", async () => {
    const openWorkspaceFile = vi.fn();
    render(
      <PlatformProvider adapter={createStubPlatform()}>
        <AppI18nProvider>
          <TaskChangesNavigationProvider
            onOpenDiff={vi.fn()}
            onOpenWorkspaceFile={openWorkspaceFile}
          >
            <ChatLinkContext.Provider value={{ index, taskId: "task-1" }}>
              <ChatFileLink source="href" raw="docs/guide.md">
                guide
              </ChatFileLink>
            </ChatLinkContext.Provider>
          </TaskChangesNavigationProvider>
        </AppI18nProvider>
      </PlatformProvider>,
    );
    await flushDesktopCwd();
    const button = screen.getByRole("button", { name: /docs\/guide\.md/ });
    expect(button).toHaveClass("text-sky-700");
    expect(button.className).toContain("decoration-dashed");
    expect(button.className).toContain("hover:underline");
  });

  it("marks an edited file link with a diff badge and leaves a Files link plain", async () => {
    const edited = await renderFileLink("src/main.rs");
    const editedButton = screen.getByRole("button", { name: /src\/main\.rs/ });
    expect(
      editedButton.querySelector("[data-diff-reference='true']"),
    ).not.toBeNull();

    edited.unmount();
    await renderFileLink("src/lib.rs");
    const filesButton = screen.getByRole("button", { name: /src\/lib\.rs/ });
    expect(
      filesButton.querySelector("[data-diff-reference='true']"),
    ).toBeNull();
  });

  it.each(["explorer", "vscode"] as const)(
    "does not bypass a rejected %s handoff for relative references",
    async (target) => {
      const guarded = vi.fn().mockRejectedValue(new Error("blocked"));
      const platform = desktopPlatform(guarded);
      await renderFileLink("src/main.rs", { platform });
      fireEvent.contextMenu(screen.getByRole("button", { name: /main.rs/ }));
      await userEvent.click(
        screen.getByRole("menuitem", {
          name: target === "explorer" ? /文件管理器|Explorer/ : /VS Code/,
        }),
      );
      expect(guarded).toHaveBeenCalledWith("C:/repo/src/main.rs", target);
      expect(platform.locationActions.open).not.toHaveBeenCalled();
    },
  );
  it("offers Explorer and VS Code without Terminal on the desktop host", async () => {
    await renderFileLink("src/main.rs", { platform: desktopPlatform() });
    fireEvent.contextMenu(
      screen.getByRole("button", { name: /src\/main\.rs/ }),
    );
    expect(
      screen.getByRole("menuitem", { name: /文件管理器|Explorer/ }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: /VS Code/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: /终端|Terminal/ }),
    ).toBeNull();
    expect(
      screen.getByRole("menuitem", { name: /复制路径|Copy path/ }),
    ).toBeInTheDocument();
  });

  it("hides OS path actions until an absolute cwd is known", async () => {
    const platform: PlatformAdapter = {
      ...createStubPlatform(),
      locationActions: {
        resolveTaskCwd: () => new Promise(() => undefined),
        resolveWorkspaceCwd: () => new Promise(() => undefined),
        open: vi.fn(),
      },
    };
    await renderFileLink("src/main.rs", { platform, cwd: null });
    fireEvent.contextMenu(
      screen.getByRole("button", { name: /src\/main\.rs/ }),
    );
    expect(
      screen.queryByRole("menuitem", { name: /文件管理器|Explorer/ }),
    ).toBeNull();
    expect(screen.queryByRole("menuitem", { name: /VS Code/ })).toBeNull();
    expect(
      screen.queryByRole("menuitem", { name: /复制路径|Copy path/ }),
    ).toBeNull();
    expect(
      screen.getByRole("menuitem", { name: /在文件中预览|Preview in Files/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: /在变更中查看|View in Changes/ }),
    ).toBeNull();
  });

  it("opens Explorer with the context's OS-absolute cwd", async () => {
    const user = userEvent.setup();
    const open = vi.fn();
    const platform = desktopPlatform(open);
    await renderFileLink("src/main.rs", { platform });
    fireEvent.contextMenu(
      screen.getByRole("button", { name: /src\/main\.rs/ }),
    );
    expect(
      screen.getByRole("menuitem", { name: /文件管理器|Explorer/ }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: /VS Code/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: /终端|Terminal/ }),
    ).toBeNull();
    expect(
      screen.getByRole("menuitem", { name: /在文件中预览|Preview in Files/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: /在变更中查看|View in Changes/ }),
    ).toBeNull();

    await user.click(
      screen.getByRole("menuitem", { name: /文件管理器|Explorer/ }),
    );
    await waitFor(() => {
      expect(open).toHaveBeenCalledWith("C:/repo/src/main.rs", "explorer");
    });
  });

  it("does not resolve task cwd separately for each mounted link", async () => {
    const resolveTaskCwd = vi.fn(async () => "C:/other");
    const platform: PlatformAdapter = {
      ...createStubPlatform(),
      locationActions: {
        resolveTaskCwd,
        resolveWorkspaceCwd: vi.fn(async () => "C:/repo"),
        open: vi.fn(),
      },
    };
    await renderFileLink("src/main.rs", { platform, cwd: "C:/repo" });
    expect(resolveTaskCwd).not.toHaveBeenCalled();
  });

  it("does not open an empty context menu when no secondary action exists", async () => {
    await renderFileLink("src/lib.rs", { cwd: null });
    fireEvent.contextMenu(screen.getByRole("button", { name: /src\/lib\.rs/ }));
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("does not offer an in-app alternate on a read-only Files link", async () => {
    await renderFileLink("src/lib.rs", { platform: desktopPlatform() });
    fireEvent.contextMenu(screen.getByRole("button", { name: /src\/lib\.rs/ }));
    expect(
      screen.getByRole("menuitem", { name: /文件管理器|Explorer/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: /在文件中预览|Preview in Files/ }),
    ).toBeNull();
    expect(
      screen.queryByRole("menuitem", { name: /在变更中查看|View in Changes/ }),
    ).toBeNull();
  });
});
