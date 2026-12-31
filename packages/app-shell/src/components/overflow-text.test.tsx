import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "@ora/ui";
import { OverflowText } from "./overflow-text";
import { SourceParts } from "./source-parts";

/** jsdom lays nothing out, so a test states the widths the browser would have measured. */
function setWidths(element: HTMLElement, scroll: number, client: number) {
  Object.defineProperties(element, {
    scrollWidth: { configurable: true, value: scroll },
    clientWidth: { configurable: true, value: client },
  });
}

/** States the widths before mounting, for text that is measured as soon as it renders. */
function setAllWidths(scroll: number, client: number) {
  vi.spyOn(Element.prototype, "scrollWidth", "get").mockReturnValue(scroll);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(client);
}

describe("OverflowText", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it.each(["hover", "focus"])(
    "wraps unbroken URL segments on %s without changing the address",
    async (action) => {
      const url =
        "https://ora-ui-test.invalid/" +
        "abcdefghijklmnopqrstuvwxyz0123456789".repeat(4) +
        "/verify-end.git";
      setAllWidths(1400, 300);
      const user = userEvent.setup();
      render(
        <TooltipProvider>
          <OverflowText text={url} keyboardReachable />
        </TooltipProvider>,
      );
      if (action === "hover") await user.hover(screen.getByText(url));
      else await user.tab();
      const tooltip = await screen.findByRole("tooltip");
      expect(tooltip.textContent).toBe(url);
      // jsdom cannot measure line wrapping. The flex popup needs breaks inside long path segments.
      expect(tooltip).toHaveClass("wrap-anywhere");
    },
  );

  it("reveals the full text on hover once it is cut off", async () => {
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <OverflowText text="a-very-long-skill-name" />
      </TooltipProvider>,
    );
    const text = screen.getByText("a-very-long-skill-name");
    setWidths(text, 300, 100);

    await user.hover(text);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "a-very-long-skill-name",
    );
  });

  it("reveals the full text once a part that truncates itself is cut off", async () => {
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <OverflowText text="A long plugin · official">
          <SourceParts parts={["A long plugin", "official"]} />
        </OverflowText>
      </TooltipProvider>,
    );
    const plugin = screen.getByText("A long plugin");
    setWidths(plugin, 300, 100);

    await user.hover(plugin);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "A long plugin · official",
    );
  });

  it("stays quiet while the whole text is visible", async () => {
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <OverflowText text="lint" />
      </TooltipProvider>,
    );
    const text = screen.getByText("lint");
    setWidths(text, 40, 100);

    await user.hover(text);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("reveals cut-off text on keyboard focus when asked to", async () => {
    setAllWidths(300, 100);
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <OverflowText text="a-very-long-skill-name" keyboardReachable />
      </TooltipProvider>,
    );
    const text = screen.getByText("a-very-long-skill-name");

    await user.tab();
    expect(text).toHaveFocus();
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      "a-very-long-skill-name",
    );
  });

  it.each([
    { name: "fully visible text", scroll: 40, keyboardReachable: true },
    {
      name: "cut-off text by default",
      scroll: 300,
      keyboardReachable: false,
    },
  ])("adds no tab stop for $name", async ({ scroll, keyboardReachable }) => {
    setAllWidths(scroll, 100);
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <OverflowText text="lint" keyboardReachable={keyboardReachable} />
      </TooltipProvider>,
    );

    await user.tab();
    expect(screen.getByText("lint")).not.toHaveFocus();
  });
});
