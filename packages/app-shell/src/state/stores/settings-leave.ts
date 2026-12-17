import { useUiStore } from "./ui-store";

/**
 * The mounted Settings dialog's own close flow: it asks about unsaved plugin configuration the
 * way closing the dialog by hand does, and resolves whether Settings ended up closed.
 */
export type SettingsLeave = () => Promise<boolean>;

let mounted: SettingsLeave | null = null;

/** Records the mounted Settings dialog's close flow, or clears it when the dialog unmounts. */
export function registerSettingsLeave(leave: SettingsLeave | null): void {
  mounted = leave;
}

/**
 * Closes Settings before navigation shows something it would cover. A store-only close would
 * drop unsaved plugin configuration without asking, so a mounted dialog closes through its own
 * flow; false means the user kept Settings open and navigation must not go on.
 */
export async function leaveSettings(): Promise<boolean> {
  if (!useUiStore.getState().settingsOpen) return true;
  if (mounted === null) {
    useUiStore.getState().setSettingsOpen(false);
    return true;
  }
  return mounted();
}
