import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { skillOriginDisplay } from "./origin-display";
import { OriginTag } from "./origin-tag";

void appI18n;

describe("OriginTag", () => {
  it("names the official marketplace and explains it on hover", async () => {
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <OriginTag origin={{ kind: "official" }} />
      </AppI18nProvider>,
    );

    const tag = screen.getByText(/^(官方|Official)$/);
    await user.hover(tag);
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      /Ora 官方插件市场，只读，随插件更新|Ora's official plugin marketplace/,
    );
  });

  it("spells out a marketplace label in the tooltip, where it is never cut off", async () => {
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <OriginTag
          origin={{ kind: "marketplace", label: "obsismc/marketplace" }}
        />
      </AppI18nProvider>,
    );

    await user.hover(screen.getByText("obsismc/marketplace"));
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip).toHaveTextContent(
      /obsismc\/marketplace.*(第三方插件市场，首次从该市场引入|Third-party plugin marketplace)/,
    );
    expect(tooltip).not.toHaveTextContent(/https:|github/);
  });

  it("names the providing plugin before the marketplace, so one marketplace's namesakes differ", () => {
    const source = (pluginId: string) =>
      skillOriginDisplay(
        { kind: "plugin", pluginId, origin: { kind: "official" } },
        (id) => (id === "official/arch" ? "Architect" : "Diagrams"),
      );
    render(
      <AppI18nProvider>
        <OriginTag {...source("official/arch")} />
        <OriginTag {...source("official/diagrams")} />
      </AppI18nProvider>,
    );

    expect(
      [...document.querySelectorAll("[data-slot=origin-tag]")].map(
        (tag) => tag.textContent,
      ),
    ).toEqual([
      expect.stringMatching(/^Architect · (官方|Official)$/),
      expect.stringMatching(/^Diagrams · (官方|Official)$/),
    ]);
  });

  it("names a local package's plugin and explains a user Skill", async () => {
    const user = userEvent.setup();
    render(
      <AppI18nProvider>
        <OriginTag
          {...skillOriginDisplay(
            {
              kind: "plugin",
              pluginId: "local/lint-pack",
              origin: { kind: "local_archive" },
            },
            () => "Lint Pack",
          )}
        />
        <OriginTag {...skillOriginDisplay({ kind: "local" }, () => "unused")} />
      </AppI18nProvider>,
    );

    await user.hover(screen.getByText(/^(本地包|Local package)$/));
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      /「Lint Pack」|“Lint Pack”/,
    );
    await user.unhover(screen.getByText(/^(本地包|Local package)$/));
    await user.hover(screen.getByText(/^(用户|User)$/));
    await waitFor(() =>
      expect(screen.getByRole("tooltip")).toHaveTextContent(
        /你新建或导入的技能|A skill you created or imported/,
      ),
    );
  });
});
