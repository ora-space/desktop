import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { NativeActivityGroup } from "./native-session-activity";
import type { ActivityStep } from "./native-session-format";

void appI18n;

const { diffLinesMock } = vi.hoisted(() => ({ diffLinesMock: vi.fn() }));
vi.mock("diff", async (importOriginal) => {
  const actual = await importOriginal<typeof import("diff")>();
  diffLinesMock.mockImplementation(actual.diffLines);
  return { ...actual, diffLines: diffLinesMock };
});

function renderGroup(steps: readonly ActivityStep[]) {
  return render(
    <AppI18nProvider>
      <NativeActivityGroup steps={steps} />
    </AppI18nProvider>,
  );
}

describe("NativeActivityGroup diff and tool output bounds", () => {
  beforeEach(async () => {
    diffLinesMock.mockClear();
    await act(() => appI18n.changeLanguage("en-US"));
  });

  it("renders a normal edit diff through the shared bounded DiffView", async () => {
    const user = userEvent.setup();
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t1",
          name: "Edit",
          kind: "edit",
          summary: "src/app.ts",
          input: {},
          resultText: "ok",
          isError: false,
          diff: {
            path: "src/app.ts",
            oldText: "const a = 1;\nconst b = 2;",
            newText: "const a = 42;\nconst b = 2;",
          },
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    expect(await screen.findByText("+1")).toBeInTheDocument();
    expect(screen.getByText("-1")).toBeInTheDocument();
    expect(screen.getByText("const a = 42;")).toBeInTheDocument();
  });

  it("skips inline diff calculation when a file edit exceeds the line limit", async () => {
    const user = userEvent.setup();
    const hugeOld = Array.from({ length: 2000 }, (_, i) => `old-${i}`).join(
      "\n",
    );
    const hugeNew = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t2",
          name: "Edit",
          kind: "edit",
          summary: "src/generated.ts",
          input: {},
          resultText: null,
          isError: false,
          diff: {
            path: "src/generated.ts",
            oldText: hugeOld,
            newText: hugeNew,
          },
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    expect(
      await screen.findByText(/Diff is too large \(4000 lines\)/i),
    ).toBeInTheDocument();
    expect(screen.queryByText("new-1999")).not.toBeInTheDocument();
  });

  it("keeps an oversized write readable through bounded previews and on-demand copies", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const hugeNew = Array.from({ length: 2000 }, (_, i) => `new-${i}`).join(
      "\n",
    );
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t6",
          name: "Write",
          kind: "edit",
          summary: "src/generated.ts",
          input: { content: hugeNew },
          resultText: null,
          isError: false,
          diff: {
            path: "src/generated.ts",
            oldText: "",
            newText: hugeNew,
          },
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    const after = await screen.findByRole("region", {
      name: "Content after the change",
    });
    expect(after.textContent).toContain("new-0");
    expect(after.textContent).not.toContain("new-1999");
    expect(
      screen.getByText(/Preview truncated; use the copy button/i),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Copy content after" }),
    );
    expect(writeText).toHaveBeenCalledWith(hugeNew);
    expect(
      await screen.findByRole("button", { name: "Copied" }),
    ).toBeInTheDocument();
  });

  it("keeps a diff at the line limit when both sides end with a newline", async () => {
    const user = userEvent.setup();
    // Two 400-line files that each end with a newline render 800 rows in total, which
    // is exactly the limit; counting the empty segment after the final newline would
    // report 802 and hide a diff the view can still render.
    const oldSide = `${Array.from({ length: 400 }, (_, i) => `old-${i}`).join("\n")}\n`;
    const newSide = `${Array.from({ length: 400 }, (_, i) => `new-${i}`).join("\n")}\n`;
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t4",
          name: "Edit",
          kind: "edit",
          summary: "src/generated.ts",
          input: {},
          resultText: null,
          isError: false,
          diff: {
            path: "src/generated.ts",
            oldText: oldSide,
            newText: newSide,
          },
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    expect(screen.queryByText(/Diff is too large/i)).not.toBeInTheDocument();
    expect(await screen.findByText("new-399")).toBeInTheDocument();
  });

  it("counts rendered lines for the notice when both sides end with a newline", async () => {
    const user = userEvent.setup();
    const oldSide = `${Array.from({ length: 500 }, (_, i) => `old-${i}`).join("\n")}\n`;
    const newSide = `${Array.from({ length: 500 }, (_, i) => `new-${i}`).join("\n")}\n`;
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t5",
          name: "Edit",
          kind: "edit",
          summary: "src/generated.ts",
          input: {},
          resultText: null,
          isError: false,
          diff: {
            path: "src/generated.ts",
            oldText: oldSide,
            newText: newSide,
          },
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    expect(
      await screen.findByText(/Diff is too large \(1000 lines\)/i),
    ).toBeInTheDocument();
  });

  it("truncates oversized tool output by default and lets the user expand it on demand", async () => {
    const user = userEvent.setup();
    const longOutput = Array.from(
      { length: 600 },
      (_, i) => `output-line-${i + 1}`,
    ).join("\n");
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t3",
          name: "Bash",
          kind: "shell",
          summary: "cat big.log",
          input: { command: "cat big.log" },
          resultText: longOutput,
          isError: false,
          diff: null,
          shellCommand: "cat big.log",
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    await user.click(await screen.findByText("Bash"));
    expect(
      await screen.findByText(
        /Output truncated: showing first 400 of 600 lines/i,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/output-line-600/)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /show full output/i }));
    expect(await screen.findByText(/output-line-600/)).toBeInTheDocument();
  });

  it("keeps a diff at the 100,000 character limit and skips diffLines above it", async () => {
    const user = userEvent.setup();
    const atLimitOld = "a".repeat(50_000);
    const atLimitNew = "b".repeat(50_000);
    const first = renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t-limit",
          name: "Edit",
          kind: "edit",
          summary: "src/limit.ts",
          input: {},
          resultText: null,
          isError: false,
          diff: {
            path: "src/limit.ts",
            oldText: atLimitOld,
            newText: atLimitNew,
          },
          shellCommand: null,
        },
      },
    ]);
    await user.click(screen.getByText(/1 step/i));
    expect(await screen.findByText("+1")).toBeInTheDocument();
    expect(diffLinesMock).toHaveBeenCalledTimes(1);
    first.unmount();

    diffLinesMock.mockClear();
    const over = renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t-over",
          name: "Edit",
          kind: "edit",
          summary: "src/over.ts",
          input: {},
          resultText: null,
          isError: false,
          diff: {
            path: "src/over.ts",
            oldText: atLimitOld,
            newText: `${atLimitNew}!`,
          },
          shellCommand: null,
        },
      },
    ]);
    await user.click(screen.getByText(/1 step/i));
    expect(
      await screen.findByText(/Diff is too large \(2 lines\)/i),
    ).toBeInTheDocument();
    expect(diffLinesMock).not.toHaveBeenCalled();
    over.unmount();
  });

  it("enforces the 64,000 character tool output limit", async () => {
    const user = userEvent.setup();
    const atLimit = "x".repeat(64_000);
    const first = renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t-out-limit",
          name: "Bash",
          kind: "shell",
          summary: "cat exact.log",
          input: { command: "cat exact.log" },
          resultText: atLimit,
          isError: false,
          diff: null,
          shellCommand: "cat exact.log",
        },
      },
    ]);
    await user.click(screen.getByText(/1 step/i));
    await user.click(await screen.findByText("Bash"));
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    const exactPre = Array.from(first.container.querySelectorAll("pre")).find(
      (pre) => pre.textContent === atLimit,
    );
    expect(exactPre).toBeDefined();
    first.unmount();

    const over = renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t-out-over",
          name: "Bash",
          kind: "shell",
          summary: "cat over.log",
          input: { command: "cat over.log" },
          resultText: `${atLimit}!`,
          isError: false,
          diff: null,
          shellCommand: "cat over.log",
        },
      },
    ]);
    await user.click(screen.getByText(/1 step/i));
    await user.click(await screen.findByText("Bash"));
    expect(await screen.findByRole("status")).toHaveTextContent(
      /Output truncated: showing first 1 of 1 lines/i,
    );
    const truncatedPre = Array.from(
      over.container.querySelectorAll("pre"),
    ).find((pre) => pre.textContent?.startsWith("x"));
    expect(truncatedPre?.textContent).toHaveLength(64_000);
    await user.click(screen.getByRole("button", { name: /show full output/i }));
    expect(truncatedPre?.textContent).toHaveLength(64_001);
    over.unmount();
  });

  it("bounds an ordinary tool's raw input by default and expands it on demand", async () => {
    const user = userEvent.setup();
    const longPayload = Array.from(
      { length: 600 },
      (_, i) => `raw-line-${i + 1}`,
    );
    renderGroup([
      {
        kind: "tool",
        tool: {
          id: "t-raw",
          name: "CustomTool",
          kind: "other",
          summary: "inspect payload",
          input: { items: longPayload },
          resultText: null,
          isError: false,
          diff: null,
          shellCommand: null,
        },
      },
    ]);

    await user.click(screen.getByText(/1 step/i));
    await user.click(await screen.findByText("CustomTool"));
    await user.click(await screen.findByText("Raw input"));
    expect(
      await screen.findByText(
        /Output truncated: showing first 400 of \d+ lines/i,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/raw-line-600/)).not.toBeInTheDocument();
    await user.click(screen.getByText("Show full output"));
    expect(await screen.findByText(/raw-line-600/)).toBeInTheDocument();
  });
});
