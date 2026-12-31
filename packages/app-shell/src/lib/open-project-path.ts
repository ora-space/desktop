import type { LocationActionsCapability, LocationTarget } from "../platform";

/**
 * Opens a path of a project in an application of this computer.
 *
 * Rejects for a project on a server: its paths look like local ones, so opening one here would show
 * a different file of the same name. Every caller states where the project is, so hiding a menu item
 * is never the only thing that prevents this.
 */
export async function openProjectPath(
  locationActions: LocationActionsCapability,
  {
    target,
    path,
    onServer,
  }: { target: LocationTarget; path: string; onServer: boolean },
): Promise<void> {
  if (onServer)
    throw new Error("a path on a server cannot be opened on this computer");
  await locationActions.open(target, path);
}
