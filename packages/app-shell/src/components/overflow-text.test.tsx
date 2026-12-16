import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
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

describe("OverflowText", () => {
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
});
