import { createRef } from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { createStubPlatform } from "../../test/stub-platform";
import { useWorkspaceSelectionStore } from "../../state/stores/workspace-selection-store";
import { PlatformProvider } from "../../platform";
import { AppI18nProvider } from "../../i18n/i18n";
import { TaskChangesNavigationProvider } from "../diff/task-changes-navigation";
import { ComposerEditor, type ComposerEditorHandle } from "./composer-editor";

function renderComposerWithNavigation(
  workspaceCwd?: string,
  filesScope?: "unavailable" | "pending",
) {
  const editorRef = createRef<ComposerEditorHandle>();
  const openDiff = vi.fn();
  const openWorkspaceFile = vi.fn();
  const openWorkspaceDirectory = vi.fn();
  render(
    <AppI18nProvider>
      <TaskChangesNavigationProvider
        workspaceCwd={workspaceCwd}
        filesScope={filesScope}
        onOpenDiff={openDiff}
        onOpenWorkspaceFile={openWorkspaceFile}
        onOpenWorkspaceDirectory={openWorkspaceDirectory}
      >
        <ComposerEditor
          ref={editorRef}
          ariaLabel="Message"
          onSubmit={vi.fn()}
        />
      </TaskChangesNavigationProvider>
    </AppI18nProvider>,
  );
  return { editorRef, openDiff, openWorkspaceFile, openWorkspaceDirectory };
}

describe("ComposerFileChipView navigation", () => {
  it.each(["session", "workspace", "reference", "unchanged"])(
    "checks the pending target in a retained editor after %s",
    async (change) => {
      const user = userEvent.setup();
      const ref = createRef<ComposerEditorHandle>();
      const files = vi.fn();
      const selection = useWorkspaceSelectionStore.getState().selection;
      const renderEditor = (pending: boolean, workspaceId: string) => (
        <AppI18nProvider>
          <TaskChangesNavigationProvider
            workspaceId={workspaceId}
            workspaceCwdPending={pending}
            workspaceCwd={pending ? undefined : "/repo"}
            onOpenDiff={vi.fn()}
            onOpenWorkspaceFile={files}
          >
            <ComposerEditor ref={ref} ariaLabel="Message" onSubmit={vi.fn()} />
          </TaskChangesNavigationProvider>
        </AppI18nProvider>
      );
      const view = render(renderEditor(true, "a"));
      const editor = screen.getByRole("textbox");
      act(() =>
        ref.current?.insertFileChips([{ path: "/repo/one.rs", startLine: 3 }]),
      );
      await user.click(await screen.findByText("one.rs"));
      expect(files).not.toHaveBeenCalled();
      if (change === "session")
        act(() =>
          useWorkspaceSelectionStore
            .getState()
            .selectSession("other", "task", "project"),
        );
      if (change === "reference") {
        const doc = structuredClone(ref.current!.getJSON());
        const chip = doc.content![0].content!.find(
          (item) => item.type === "composerFile",
        )!;
        chip.attrs = { ...chip.attrs, path: "/repo/two.rs" };
        act(() => ref.current?.replaceDocument(doc));
        await screen.findByText("two.rs");
      }
      view.rerender(renderEditor(false, change === "workspace" ? "b" : "a"));
      expect(screen.getByRole("textbox")).toBe(editor);
      if (change === "unchanged")
        expect(files).toHaveBeenCalledWith("one.rs", { line: 3 });
      else expect(files).not.toHaveBeenCalled();
      act(() => useWorkspaceSelectionStore.setState({ selection }));
    },
  );

  it.each(["pending", "unavailable"] as const)(
    "keeps run-relative diff navigation when Files is %s",
    async (scope) => {
      const user = userEvent.setup();
      const { editorRef, openDiff, openWorkspaceFile } =
        renderComposerWithNavigation(undefined, scope);
      act(() =>
        editorRef.current?.insertFileChips([
          {
            path: "src/change.rs",
            origin: "diff",
            startLine: 4,
            endLine: 7,
            diffSide: "new",
          },
        ]),
      );
      await user.click(await screen.findByText("change.rs"));
      expect(openDiff).toHaveBeenCalledWith("src/change.rs", {
        line: 4,
        endLine: 7,
        side: "new",
      });
      expect(openWorkspaceFile).not.toHaveBeenCalled();
    },
  );

  it("jumps to the reference on a plain click, marking the chip navigable", async () => {
    const user = userEvent.setup();
    const { editorRef, openWorkspaceFile } = renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/app.ts", startLine: 4 },
      ]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });
    expect(chip).toHaveAttribute("data-navigable", "true");

    await user.click(chip);

    expect(openWorkspaceFile).toHaveBeenCalledWith("src/app.ts", { line: 4 });
  });

  it("opens pasted absolute references inside the checkout at the original lines", async () => {
    const user = userEvent.setup();
    const { openWorkspaceFile } = renderComposerWithNavigation("/project");
    await user.click(screen.getByRole("textbox"));
    await user.paste("```4:7:/project/src/demo.ts\ntext\n```");
    await user.click(await screen.findByText("demo.ts"));
    expect(openWorkspaceFile).toHaveBeenCalledWith("src/demo.ts", {
      line: 4,
      endLine: 7,
    });
  });

  it("selects an adjacent Windows checkout reference when guarded reveal is missing", async () => {
    const user = userEvent.setup();
    const platform = createStubPlatform();
    const open = vi.fn();
    const files = vi.fn();
    platform.locationActions.open = open;
    render(
      <AppI18nProvider>
        <PlatformProvider adapter={platform}>
          <TaskChangesNavigationProvider
            workspaceCwd="C:\\Proj"
            onOpenDiff={vi.fn()}
            onOpenWorkspaceFile={files}
          >
            <ComposerEditor ariaLabel="Message" onSubmit={vi.fn()} />
          </TaskChangesNavigationProvider>
        </PlatformProvider>
      </AppI18nProvider>,
    );
    await user.click(screen.getByRole("textbox"));
    await user.paste("```4:7:C:\\Proj-evil\\src\\main.rs\ntext\n```");
    const chip = await screen.findByText("main.rs");
    expect(chip.closest("[data-composer-file]")).not.toHaveAttribute(
      "data-navigable",
    );
    await user.click(chip);
    expect(files).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it("does not navigate when the composer has no navigation context", async () => {
    const user = userEvent.setup();
    const editorRef = createRef<ComposerEditorHandle>();
    render(
      <AppI18nProvider>
        <ComposerEditor
          ref={editorRef}
          ariaLabel="Message"
          onSubmit={vi.fn()}
        />
      </AppI18nProvider>,
    );
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([{ path: "src/app.ts" }]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });
    expect(chip).not.toHaveAttribute("data-navigable");

    // Should not throw despite no navigation target.
    await user.click(chip);
  });

  it("shows a diff badge only on diff-origin chips in the composer", async () => {
    const { editorRef } = renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/app.ts", startLine: 4, origin: "diff" },
      ]);
    });
    const diffChip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });
    expect(
      diffChip.querySelector(".composer-file-ref-diff-icon"),
    ).not.toBeNull();

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/lib.ts", startLine: 1 },
      ]);
    });
    const plainChip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/lib.ts']");
      expect(el).not.toBeNull();
      return el!;
    });
    expect(plainChip.querySelector(".composer-file-ref-diff-icon")).toBeNull();
  });

  it("still selects (not navigates) on Ctrl+click, preserving delete/drag behaviour", async () => {
    const { editorRef, openWorkspaceFile } = renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/app.ts", startLine: 4 },
      ]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });

    fireEvent.mouseDown(chip, { button: 0, ctrlKey: true, detail: 1 });
    fireEvent.click(chip, { button: 0, ctrlKey: true, detail: 1 });

    expect(openWorkspaceFile).not.toHaveBeenCalled();
    expect(chip.closest("[data-chip-selected]")).not.toBeNull();
    // A NodeSelection would have hidden the caret via this class.
    expect(textbox.classList.contains("ProseMirror-hideselection")).toBe(false);
  });

  it("still selects (not navigates) on double click", async () => {
    const { editorRef, openWorkspaceFile } = renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/app.ts", startLine: 4 },
      ]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });

    fireEvent.mouseDown(chip, { button: 0, detail: 2 });
    fireEvent.dblClick(chip, { button: 0, detail: 2 });

    expect(openWorkspaceFile).not.toHaveBeenCalled();
    expect(chip.closest("[data-chip-selected]")).not.toBeNull();
    expect(textbox.classList.contains("ProseMirror-hideselection")).toBe(false);
  });

  it("still navigates on the single click that follows a double click", async () => {
    const { editorRef, openWorkspaceFile } = renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/app.ts", startLine: 4 },
      ]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/app.ts']");
      expect(el).not.toBeNull();
      return el!;
    });

    // Full double-click sequence: the browser fires the detail=1 click, then
    // the detail=2 press/click pair, and only then `dblclick`.
    fireEvent.mouseDown(chip, { button: 0, detail: 1 });
    fireEvent.click(chip, { button: 0, detail: 1 });
    fireEvent.mouseDown(chip, { button: 0, detail: 2 });
    fireEvent.click(chip, { button: 0, detail: 2 });
    fireEvent.dblClick(chip, { button: 0, detail: 2 });
    // The node-selection dispatch from `dblClick` re-renders the ProseMirror
    // node view on a microtask; flush it before the next click so that
    // update lands inside `act` instead of leaking into the assertion below.
    await act(async () => {
      await Promise.resolve();
    });
    openWorkspaceFile.mockClear();

    // A later plain click must not be eaten by a flag stranded by `dblclick`.
    fireEvent.mouseDown(chip, { button: 0, detail: 1 });
    fireEvent.click(chip, { button: 0, detail: 1 });

    expect(openWorkspaceFile).toHaveBeenCalledWith("src/app.ts", { line: 4 });
  });

  it("reveals an external dropped path in the file manager without opening its contents", async () => {
    const user = userEvent.setup();
    const editorRef = createRef<ComposerEditorHandle>();
    const platform = createStubPlatform();
    const open = vi.fn(async () => undefined);
    platform.locationActions.openDocument = open;
    const path = "C:/outside/demo.xyz";
    render(
      <AppI18nProvider>
        <PlatformProvider adapter={platform}>
          <ComposerEditor
            ref={editorRef}
            ariaLabel="Message"
            onSubmit={vi.fn()}
          />
        </PlatformProvider>
      </AppI18nProvider>,
    );
    act(() => editorRef.current?.insertFileChips([{ path, kind: "file" }]));
    expect(open).not.toHaveBeenCalled();
    await user.click(await screen.findByText("demo.xyz"));
    expect(open).toHaveBeenCalledWith(path, "explorer");
  });

  it("opens nothing on this computer for a path outside a project on a server", async () => {
    const user = userEvent.setup();
    const editorRef = createRef<ComposerEditorHandle>();
    const platform = createStubPlatform();
    const open = vi.fn(async () => undefined);
    platform.locationActions.openDocument = open;
    const openWorkspaceFile = vi.fn();
    render(
      <AppI18nProvider>
        <PlatformProvider adapter={platform}>
          <TaskChangesNavigationProvider
            workspaceCwd="/srv/app"
            onServer
            onOpenDiff={vi.fn()}
            onOpenWorkspaceFile={openWorkspaceFile}
          >
            <ComposerEditor
              ref={editorRef}
              ariaLabel="Message"
              onSubmit={vi.fn()}
            />
          </TaskChangesNavigationProvider>
        </PlatformProvider>
      </AppI18nProvider>,
    );
    act(() =>
      editorRef.current?.insertFileChips([
        { path: "/etc/hosts", kind: "file" },
      ]),
    );
    const chip = await screen.findByText("hosts");
    await user.click(chip);
    expect(open).not.toHaveBeenCalled();
    expect(openWorkspaceFile).not.toHaveBeenCalled();
  });

  it.each(["html", "text"])(
    "routes pasted %s references through guarded reveal only",
    async (format) => {
      const user = userEvent.setup();
      const platform = createStubPlatform();
      const open = vi.fn();
      const guarded = vi.fn().mockRejectedValue(new Error("not local"));
      platform.locationActions.open = open;
      platform.locationActions.openDocument = guarded;
      render(
        <AppI18nProvider>
          <PlatformProvider adapter={platform}>
            <ComposerEditor ariaLabel="Message" onSubmit={vi.fn()} />
          </PlatformProvider>
        </AppI18nProvider>,
      );
      const editor = screen.getByRole("textbox");
      await user.click(editor);
      const path = "//files.invalid/share/demo.md";
      if (format === "html") {
        fireEvent.paste(editor, {
          clipboardData: {
            files: [],
            types: ["text/html"],
            getData: (type: string) =>
              type === "text/html"
                ? '<span data-composer-file="' + path + '">demo.md</span>'
                : "",
          },
        });
      } else {
        await user.paste("```1:1:" + path + "\ntext\n```");
      }
      const chip = await screen.findByText("demo.md");
      expect(guarded).not.toHaveBeenCalled();
      await user.click(chip);
      expect(guarded).toHaveBeenCalledWith(path, "explorer");
      expect(open).not.toHaveBeenCalled();
    },
  );

  it.each([
    "/outside/demo.bin",
    "/out/../demo.bin",
    "/out//demo.bin",
    "/OUT/demo.bin",
  ])(
    "keeps unsupported external path %s selectable without a workspace jump",
    async (path) => {
      const user = userEvent.setup();
      const stub = createStubPlatform();
      const reveal = vi.fn();
      const workspace = vi.fn();
      const platform = {
        ...stub,
        locationActions: {
          ...stub.locationActions,
          canRevealInFileManager: false,
          openDocument: reveal,
          open: reveal,
        },
      };
      const ref = createRef<ComposerEditorHandle>();
      render(
        <AppI18nProvider>
          <PlatformProvider adapter={platform}>
            <TaskChangesNavigationProvider
              workspaceCwd="/out"
              onOpenWorkspaceFile={workspace}
              onOpenDiff={vi.fn()}
            >
              <ComposerEditor
                ref={ref}
                ariaLabel="Message"
                onSubmit={vi.fn()}
              />
            </TaskChangesNavigationProvider>
          </PlatformProvider>
        </AppI18nProvider>,
      );
      act(() => ref.current?.insertFileChips([{ path }]));
      const label = await screen.findByText("demo.bin");
      expect(label.closest("[data-composer-file]")).not.toHaveAttribute(
        "data-navigable",
      );
      await user.click(label);
      expect(reveal).not.toHaveBeenCalled();
      expect(workspace).not.toHaveBeenCalled();
    },
  );

  it("jumps a directory mention to the folder, not a file open", async () => {
    const user = userEvent.setup();
    const { editorRef, openWorkspaceDirectory, openWorkspaceFile } =
      renderComposerWithNavigation();
    const textbox = screen.getByRole("textbox", { name: "Message" });

    act(() => {
      editorRef.current?.insertFileChips([
        { path: "src/features", kind: "directory" },
      ]);
    });
    const chip = await waitFor(() => {
      const el = textbox.querySelector("[data-composer-file='src/features']");
      expect(el).not.toBeNull();
      return el!;
    });

    await user.click(chip);

    expect(openWorkspaceDirectory).toHaveBeenCalledWith("src/features");
    expect(openWorkspaceFile).not.toHaveBeenCalled();
  });
});
