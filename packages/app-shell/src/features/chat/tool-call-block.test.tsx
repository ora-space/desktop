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
  return render(
    <AppI18nProvider>
      {/* Completed tool calls start collapsed; keep the details open so the block's content renders. */}
      <ToolCallBlock tool={tool} expanded onExpandedChange={() => {}} />
    </AppI18nProvider>,
  );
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
});
