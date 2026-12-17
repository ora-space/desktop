import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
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
    <UserProfile identity={identity("Eric Wang")} onOpenSettings={() => {}} />,
  );
  const chip = screen.getByRole("button");
  expect(chip).toHaveTextContent(/^EEric Wang/);
  expect(chip).not.toHaveTextContent("EW");
  unmount();

  render(
    <UserProfile
      identity={identity("Eric Wang")}
      compact
      onOpenSettings={() => {}}
    />,
  );
  expect(screen.getByRole("button")).toHaveTextContent(/^E$/);
});
