import { expect, it, vi } from "vitest";
import { createStubPlatform } from "../test/stub-platform";
import { openProjectPath } from "./open-project-path";

/** The stub's actions with `open` recording what reached the host. */
function recordingActions() {
  return { ...createStubPlatform().locationActions, open: vi.fn() };
}

it("opens a path of a local project in the chosen application", async () => {
  const actions = recordingActions();

  await openProjectPath(actions, {
    target: "vscode",
    path: "/work/app",
    onServer: false,
  });

  expect(actions.open.mock.calls).toEqual([["vscode", "/work/app"]]);
});

it.each(["explorer", "terminal", "vscode"] as const)(
  "never opens a server path in %s, even if this computer has the same one",
  async (target) => {
    const actions = recordingActions();

    await expect(
      openProjectPath(actions, { target, path: "/", onServer: true }),
    ).rejects.toThrow("cannot be opened on this computer");
    expect(actions.open).not.toHaveBeenCalled();
  },
);
