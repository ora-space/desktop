import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { TooltipProvider } from "@ora/ui";
import { createChatStore } from "@ora/chat";
import { expect, it, vi } from "vitest";
import "../../i18n/i18n-instance";
import { PlatformProvider } from "../../platform";
import {
  createTestClient,
  type TestHandlers,
} from "../../test/contracts-transport";
import {
  createHookWrapper,
  createTestQueryClient,
} from "../../test/hook-harness";
import {
  addServerProject,
  createRemoteProjectMemory,
  hostError,
  remoteProjectHandlers,
} from "../../test/memory/remote-projects";
import {
  createWorkspaceMemory,
  workspaceHandlers,
} from "../../test/memory/workspaces";
import { createStubPlatform } from "../../test/stub-platform";
import { LocationActionsButton } from "./location-actions-button";

/** Shows the button for a project at `/data/app` on a server. The host has no local directory for it. */
function renderForServerProject(overrides: TestHandlers = {}) {
  const state = {
    ...createWorkspaceMemory(),
    remote: createRemoteProjectMemory(),
  };
  addServerProject(state, "server", "/data/app");
  const client = createTestClient({
    ...workspaceHandlers(state),
    ...remoteProjectHandlers(state),
    ...overrides,
  });
  const open = vi.fn(async () => undefined);
  const resolveWorkspaceCwd = vi.fn(async (): Promise<string> => {
    throw hostError("workspace_location_unsupported");
  });
  const platform = createStubPlatform();
  const Wrapper = createHookWrapper(
    client,
    createTestQueryClient(),
    createChatStore(client.session),
  );
  const user = userEvent.setup();
  render(
    <PlatformProvider
      adapter={{
        ...platform,
        locationActions: {
          ...platform.locationActions,
          open,
          resolveWorkspaceCwd,
        },
      }}
    >
      <Wrapper>
        <TooltipProvider>
          <LocationActionsButton workspaceId="workspace-server" />
        </TooltipProvider>
      </Wrapper>
    </PlatformProvider>,
  );
  return { open, resolveWorkspaceCwd, user };
}

it("copies the server path without asking for a local directory", async () => {
  const { open, resolveWorkspaceCwd, user } = renderForServerProject();

  await user.click(
    await screen.findByRole("button", { name: "复制服务器上的路径" }),
  );

  expect(await navigator.clipboard.readText()).toBe("/data/app");
  expect(resolveWorkspaceCwd).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
});

it("opens nothing while it is not yet known that the project is on a server", async () => {
  const { open, resolveWorkspaceCwd, user } = renderForServerProject({
    listWorkspaces: () => new Promise(() => undefined),
  });

  await user.click(screen.getAllByRole("button")[0]!);

  await waitFor(() => expect(resolveWorkspaceCwd).toHaveBeenCalledOnce());
  expect(open).not.toHaveBeenCalled();
});
