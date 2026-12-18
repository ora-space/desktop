import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import { AppI18nProvider } from "../../i18n/i18n";
import { UserProfile } from "./user-profile";
import type { SidebarIdentity } from "./sidebar-identity";

const identity = (name: string): SidebarIdentity => ({
  name,
  detail: "ora.example.com",
  warning: false,
  cloud: true,
  action: null,
});

it("shows only the first character of a multi-word name as the avatar", () => {
  const { unmount } = render(
    <AppI18nProvider>
      <UserProfile identity={identity("Eric Wang")} onOpenSettings={() => {}} />
    </AppI18nProvider>,
  );
  const chip = screen.getByRole("button");
  expect(chip).toHaveTextContent(/^EEric Wang/);
  expect(chip).not.toHaveTextContent("EW");
  unmount();

  render(
    <AppI18nProvider>
      <UserProfile
        identity={identity("Eric Wang")}
        compact
        onOpenSettings={() => {}}
      />
    </AppI18nProvider>,
  );
  expect(screen.getByRole("button")).toHaveTextContent(/^E$/);
});
