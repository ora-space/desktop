import { mockLongInstruction } from "./mock-long-instruction.test-helper";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { appI18n } from "../../i18n/i18n-instance";
import { RunMarkdownBlock, RunTextBlock } from "./run-text";

const TEXT = "first line\n  indented second line\n\n" + "tail ".repeat(60);

beforeEach(async () => {
  await appI18n.changeLanguage("zh-CN");
});

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("RunTextBlock", () => {
  it("copies the whole text, reports it, and keeps focus on the action", async () => {
    const user = userEvent.setup();
    render(<RunTextBlock label="指令" text={TEXT} />);
    const button = screen.getByRole("button", { name: "复制指令" });
    await user.click(button);
    expect(await screen.findByRole("button", { name: "已复制" })).toHaveFocus();
    expect(await navigator.clipboard.readText()).toBe(TEXT);
  });

  it("reports a refused clipboard instead of claiming success", async () => {
    const user = userEvent.setup();
    vi.spyOn(navigator.clipboard, "writeText").mockRejectedValue(
      new Error("denied"),
    );
    render(<RunTextBlock label="指令" text={TEXT} />);
    await user.click(screen.getByRole("button", { name: "复制指令" }));
    expect(
      await screen.findByRole("button", { name: "复制失败，请选中文本后复制" }),
    ).toBeInTheDocument();
  });

  it("limits Ctrl+A to the focused text", async () => {
    render(
      <>
        <p>outside</p>
        <RunTextBlock label="指令" text={TEXT} />
      </>,
    );
    fireEvent.keyDown(screen.getByRole("group", { name: "指令" }), {
      key: "a",
      ctrlKey: true,
    });
    expect(window.getSelection()?.toString()).toBe(TEXT);
  });

  it("offers the shared text menu and copies the selection from it", async () => {
    const user = userEvent.setup();
    render(<RunTextBlock label="指令" text={TEXT} />);
    const block = screen.getByRole("group", { name: "指令" });
    const range = document.createRange();
    range.setStart(block.firstChild!, 0);
    range.setEnd(block.firstChild!, "first line".length);
    window.getSelection()?.addRange(range);
    fireEvent.contextMenu(block);
    await user.click(await screen.findByRole("menuitem", { name: "复制" }));
    await waitFor(async () =>
      expect(await navigator.clipboard.readText()).toBe("first line"),
    );
  });

  it("has nothing to copy when the text is empty", () => {
    render(<RunTextBlock label="指令" text="  " />);
    expect(screen.getByText("—")).toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});

describe("RunMarkdownBlock", () => {
  it("keeps code and table scrollbars measurable but out of folded keyboard navigation", async () => {
    const user = userEvent.setup();
    mockLongInstruction();
    const { container } = render(
      <RunMarkdownBlock
        label="指令"
        text={"~~~ts\nexample\n~~~\n\n| column |\n|---|\n| cell |"}
        collapsible
      />,
    );
    const pre = container.querySelector("pre");
    const table = screen.getByRole("table").parentElement;
    const toggle = await screen.findByRole("button", { name: "展开指令" });
    for (const folded of [true, false, true]) {
      for (const region of [pre, table]) {
        expect(region).toHaveClass("overflow-x-auto");
        expect(region?.getAttribute("tabindex")).toBe(folded ? "-1" : null);
      }
      await user.click(toggle);
    }
  });
  it("folds only overflowing instructions and copies all lines while folded", async () => {
    const user = userEvent.setup();
    const disconnect = mockLongInstruction();
    const view = render(
      <RunMarkdownBlock label="指令" text={TEXT} collapsible />,
    );
    const toggle = await screen.findByRole("button", { name: "展开指令" });
    const preview = document.getElementById(
      toggle.getAttribute("aria-controls")!,
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(preview).toHaveClass("overflow-clip");
    await user.click(screen.getByRole("button", { name: "复制指令" }));
    expect(await navigator.clipboard.readText()).toBe(TEXT);
    await user.click(toggle);
    expect(toggle).toHaveAccessibleName("收起指令");
    expect(preview).not.toHaveClass("overflow-clip");

    await user.keyboard("{Enter}");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    view.rerender(<RunMarkdownBlock label="输出" text={TEXT} />);
    expect(screen.queryByRole("button", { name: "展开指令" })).toBeNull();
    expect(disconnect).toHaveBeenCalled();
  });

  it("renders Markdown and copies the authored text verbatim", async () => {
    const user = userEvent.setup();
    const markdown = "## 标题\n\n- 列表项";
    render(<RunMarkdownBlock label="指令" text={markdown} />);
    const block = screen.getByRole("group", { name: "指令" });
    expect(
      within(block).getByRole("heading", { name: "标题" }),
    ).toBeInTheDocument();
    expect(block.textContent).not.toContain("##");
    await user.click(screen.getByRole("button", { name: "复制指令" }));
    expect(await navigator.clipboard.readText()).toBe(markdown);
  });

  it("keeps the plain placeholder and offers no copy for empty text", () => {
    render(<RunMarkdownBlock label="指令" text="   " />);
    expect(screen.getByText("—")).toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});
