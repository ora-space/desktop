import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatToolCall } from "@ora/chat";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { ToolCallBlock } from "./tool-call-block";

void appI18n;

/** Creates one completed file-edit tool whose diff content is the only detail rendered. */
function editTool(
  oldText: string,
  newText: string,
  path = "src/generated.ts",
): ChatToolCall {
  return {
    kind: "toolCall",
    id: "edit-1",
    title: `Edit ${path}`,
    toolKind: "edit",
    status: "completed",
    content: [{ type: "diff", path, oldText, newText }],
    locations: [{ path }],
    createdAt: 10,
    updatedAt: 20,
  };
}

function renderTool(tool: ChatToolCall) {
  return render(toolBlock(tool));
}

/** Builds the provider-wrapped block so tests can re-render it with updated tool content. */
function toolBlock(tool: ChatToolCall) {
  return (
    <AppI18nProvider>
      {/* Completed tool calls start collapsed; keep the details open so the block's content renders. */}
      <ToolCallBlock tool={tool} expanded onExpandedChange={() => {}} />
    </AppI18nProvider>
  );
}

/** True when `text` holds a UTF-16 surrogate without its partner. */
function hasLoneSurrogate(text: string): boolean {
  for (let index = 0; index < text.length; index += 1) {
    const unit = text.charCodeAt(index);
    if (unit >= 0xd800 && unit <= 0xdbff) {
      const next = text.charCodeAt(index + 1);
      if (!(next >= 0xdc00 && next <= 0xdfff)) return true;
      index += 1;
    } else if (unit >= 0xdc00 && unit <= 0xdfff) {
      return true;
    }
  }
  return false;
}

/** Installs a clipboard stub because jsdom does not expose `navigator.clipboard`. */
function stubClipboard() {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return writeText;
}

describe("tool call block oversized diff preview", () => {
  beforeEach(async () => {
    await act(() => appI18n.changeLanguage("en-US"));
  });

  it("shows a bounded preview of both sides when the diff exceeds the line limit", async () => {
    const oldText = Array.from({ length: 2000 }, (_, i) => `old-${i}`).join(
      "\n",
    );
    const newText = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderTool(editTool(oldText, newText));

    expect(
      await screen.findByText(/Diff is too large \(4000 lines\)/i),
    ).toBeInTheDocument();

    const before = screen.getByRole("region", {
      name: "Content before the change",
    });
    expect(before.textContent).toContain("old-0");
    expect(before.textContent).not.toContain("old-1999");

    const after = screen.getByRole("region", {
      name: "Content after the change",
    });
    expect(after.textContent).toContain("new-0");
    expect(after.textContent).not.toContain("new-1999");
    expect(
      screen.getAllByText(/Preview truncated; use the copy button/i),
    ).toHaveLength(2);
  });

  it("copies the complete side on demand even though the preview is bounded", async () => {
    const user = userEvent.setup();
    const writeText = stubClipboard();
    const newText = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderTool(editTool("", newText));

    await user.click(
      await screen.findByRole("button", { name: "Copy content after" }),
    );

    expect(writeText).toHaveBeenCalledWith(newText);
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();
    // A pure write has no previous content, so only the new side is previewed.
    expect(
      screen.queryByRole("region", { name: "Content before the change" }),
    ).not.toBeInTheDocument();
  });

  it("bounds a single oversized line by characters instead of rendering it whole", async () => {
    const longLine = "x".repeat(200_000);
    renderTool(editTool("", longLine));

    expect(await screen.findByText(/Diff is too large/i)).toBeInTheDocument();
    const after = screen.getByRole("region", {
      name: "Content after the change",
    });
    const preview = after.querySelector("pre")?.textContent ?? "";
    expect(preview.length).toBeLessThan(longLine.length);
    expect(preview.length).toBeGreaterThan(0);
    expect(
      screen.getByText(/Preview truncated; use the copy button/i),
    ).toBeInTheDocument();
  });

  it("reports a rejected clipboard write on the same button", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const newText = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderTool(editTool("", newText));

    await user.click(
      await screen.findByRole("button", { name: "Copy content after" }),
    );

    expect(
      await screen.findByRole("button", { name: "Copy failed" }),
    ).toBeInTheDocument();
  });

  it("keeps a long minified line in the preview when the change starts with a blank line", async () => {
    const minified = `{"data":"${"x".repeat(200_000)}"}`;
    renderTool(editTool("", `\n${minified}`, "src/bundle.json"));

    expect(await screen.findByText(/Diff is too large/i)).toBeInTheDocument();
    const after = screen.getByRole("region", {
      name: "Content after the change",
    });
    const preview = after.querySelector("pre")?.textContent ?? "";
    expect(preview.startsWith("\n")).toBe(true);
    expect(preview).toContain('{"data":"');
    expect(preview.length).toBeLessThanOrEqual(20_000);
    expect(
      screen.getByText(/Preview truncated; use the copy button/i),
    ).toBeInTheDocument();
  });

  it("does not split a UTF-16 surrogate pair at the preview character budget", async () => {
    const newText = `\n${"a".repeat(19_998)}😀${"b".repeat(150_000)}`;
    renderTool(editTool("", newText));

    expect(await screen.findByText(/Diff is too large/i)).toBeInTheDocument();
    const after = screen.getByRole("region", {
      name: "Content after the change",
    });
    const preview = after.querySelector("pre")?.textContent ?? "";
    expect(hasLoneSurrogate(preview)).toBe(false);
    expect(preview.startsWith(`\n${"a".repeat(19_998)}`)).toBe(true);
  });

  it("clears the copy feedback when the block's content is replaced", async () => {
    const user = userEvent.setup();
    const writeText = stubClipboard();
    const firstNew = Array.from({ length: 2000 }, (_, i) => `first-${i}`).join(
      "\n",
    );
    const secondNew = Array.from(
      { length: 2000 },
      (_, i) => `second-${i}`,
    ).join("\n");
    const view = renderTool(editTool("", firstNew));

    await user.click(
      await screen.findByRole("button", { name: "Copy content after" }),
    );
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();

    // A `tool_call_update` replaces the same block's content; the old confirmation must not
    // keep vouching for a clipboard that still holds the previous text.
    view.rerender(toolBlock(editTool("", secondNew)));

    expect(
      screen.getByRole("button", { name: "Copy content after" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Copied" }),
    ).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Copy content after" }),
    );
    expect(writeText).toHaveBeenLastCalledWith(secondNew);
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();
  });

  it("does not resurrect copy feedback when content returns to the copied text", async () => {
    const user = userEvent.setup();
    stubClipboard();
    const firstNew = Array.from({ length: 2000 }, (_, i) => `first-${i}`).join(
      "\n",
    );
    const secondNew = Array.from(
      { length: 2000 },
      (_, i) => `second-${i}`,
    ).join("\n");
    const view = renderTool(editTool("", firstNew));

    await user.click(
      await screen.findByRole("button", { name: "Copy content after" }),
    );
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();

    // The content changes away and back; the confirmation must stay cleared because the
    // clipboard may hold other text even though the preview matches the copied text again.
    view.rerender(toolBlock(editTool("", secondNew)));
    view.rerender(toolBlock(editTool("", firstNew)));

    expect(
      screen.getByRole("button", { name: "Copy content after" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Copied" }),
    ).not.toBeInTheDocument();
  });

  it("ignores a stale copy result that settles after a newer click", async () => {
    const user = userEvent.setup();
    let rejectFirst: ((error: Error) => void) | undefined;
    const firstWrite = new Promise<void>((_resolve, reject) => {
      rejectFirst = reject;
    });
    const writeText = vi
      .fn()
      .mockImplementationOnce(() => firstWrite)
      .mockResolvedValueOnce(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const newText = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderTool(editTool("", newText));

    const copyButton = await screen.findByRole("button", {
      name: "Copy content after",
    });
    await user.click(copyButton);
    await user.click(copyButton);
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();

    // The earlier click settles late as a failure; the newer confirmation must survive.
    await act(async () => {
      rejectFirst?.(new Error("denied late"));
      await firstWrite.catch(() => undefined);
    });
    expect(screen.getByRole("button", { name: "Copied" })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Copy failed" }),
    ).not.toBeInTheDocument();
  });
});
