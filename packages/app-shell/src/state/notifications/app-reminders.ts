import { toast } from "@ora/ui";
import { appI18n } from "../../i18n/i18n-instance";
import type { PlatformAdapter } from "../../platform";
import {
  ReminderPresenter,
  type FocusSource,
  type ReminderChannels,
} from "./reminder-presenter";

/**
 * Follows the page's own focus where the host reports none (tests, a browser host). Page
 * focus, unlike visibility, is lost when another window comes to the front.
 */
function documentFocus(): FocusSource {
  return {
    isFocused: async () => document.hasFocus(),
    onFocusChanged: (listener) => {
      const gained = () => listener(true);
      const lost = () => listener(false);
      window.addEventListener("focus", gained);
      window.addEventListener("blur", lost);
      return () => {
        window.removeEventListener("focus", gained);
        window.removeEventListener("blur", lost);
      };
    },
  };
}

/** Shows reminders as host notifications and Sonner toasts, the shell's in-app surface. */
function appChannels(platform: PlatformAdapter | null): ReminderChannels {
  return {
    system: async (notification) => {
      const navigable = platform?.navigableNotifications;
      if (navigable !== undefined) return navigable.show(notification);
      // Hosts without the navigable path still notify; the pending entry is the way back.
      return platform?.desktopNotifications?.show({
        title: notification.title,
        body: notification.body,
      });
    },
    onSystemActivated: (listener) =>
      platform?.navigableNotifications?.onActivated((activation) =>
        listener(activation.target),
      ) ?? (() => undefined),
    inApp: (reminder) => {
      const options = {
        id: reminder.id,
        description: reminder.body,
        // Sonner's default closes a toast after 4 s; a way back must outlast an unattended screen.
        ...(reminder.lasting === "until_closed"
          ? { duration: Number.POSITIVE_INFINITY, closeButton: true }
          : {}),
        action: {
          label: appI18n.t("notification.view"),
          onClick: (event: { preventDefault(): void }) => {
            // Sonner removes a toast after its action unless the click is prevented, and a toast
            // shown again under the same id while it exits is removed with it; the presenter
            // closes it once navigation succeeds instead.
            event.preventDefault();
            return reminder.onView();
          },
        },
      };
      if (reminder.tone === "error") toast.error(reminder.title, options);
      else toast.success(reminder.title, options);
    },
    dismiss: (id) => {
      toast.dismiss(id);
    },
  };
}

/** Builds the presenter for one application event subscription; dispose it with the stream. */
export function createAppReminderPresenter(
  platform: PlatformAdapter | null,
  focus: FocusSource = platform?.windowFocus ?? documentFocus(),
  // The host's answer arrives asynchronously; until then the page's focus is the best guess.
  initiallyFocused: boolean = typeof document === "undefined"
    ? true
    : document.hasFocus(),
): ReminderPresenter {
  return new ReminderPresenter(appChannels(platform), focus, initiallyFocused);
}
