import type { TFunction } from "i18next";
import type { CloudConnection } from "@ora/contracts";
import type { CurrentUser } from "../../lib/types";

/**
 * The button next to the account chip that invites a sign-in. `signIn` starts it in the browser
 * (an address is saved); `openCloud` opens Settings → Cloud connection, where the address is entered
 * first; `cancel` stops a sign-in in progress.
 */
export type SidebarAccountAction =
  | { kind: "signIn"; label: string }
  | { kind: "openCloud"; label: string }
  | { kind: "cancel"; label: string };

/** What the sidebar account chip shows: two lines, and whether they are about Ora's Cloud. */
export interface SidebarIdentity {
  name: string;
  detail: string;
  /** The second line asks for attention (the sign-in has expired, or cannot be kept). */
  warning: boolean;
  /** Clicking should open the Cloud settings rather than the first category. */
  cloud: boolean;
  /** Shown while Desktop is not signed in to Ora, to invite a sign-in; `null` once signed in. */
  action: SidebarAccountAction | null;
}

/** The host part of an origin, e.g. `ora.example.com`; the origin itself if it does not parse. */
function hostOf(server: string): string {
  try {
    return new URL(server).host;
  } catch {
    return server;
  }
}

/**
 * Picks the account the sidebar shows. Signed in to Ora, it is the Ora account and the server it is
 * connected to. Otherwise it is the Git name with a second line saying Ora is not signed in, and a
 * button that invites the sign-in. Without a host connection (a test or an injected user) it is the
 * plain Git identity. Everything comes from the host's connection state, which never carries the
 * token.
 */
export function sidebarIdentity(
  git: CurrentUser,
  connection: CloudConnection | null,
  t: TFunction,
): SidebarIdentity {
  const signedOut = (
    detail: string,
    action: SidebarAccountAction | null,
    warning = false,
  ): SidebarIdentity => ({
    name: git.name,
    detail,
    warning,
    cloud: true,
    action,
  });
  if (connection === null) {
    return {
      name: git.name,
      detail: git.email,
      warning: false,
      cloud: false,
      action: null,
    };
  }
  if (connection.kind === "notConfigured") {
    return signedOut(t("account.notSignedIn"), {
      kind: "openCloud",
      label: t("account.signIn"),
    });
  }
  const { session } = connection;
  switch (session.kind) {
    case "signedIn":
      return {
        name: session.account.displayName,
        detail: hostOf(connection.server),
        warning: false,
        cloud: true,
        action: null,
      };
    case "unreachable":
      return {
        name: session.account.displayName,
        detail: t("account.cloudUnreachable"),
        warning: false,
        cloud: true,
        action: null,
      };
    case "signedOut": {
      // A sign-in that failed says so (the Cloud settings explain why); one the person declined
      // in the browser does not.
      const failed = session.failure !== null && session.failure !== "denied";
      return signedOut(
        t(failed ? "account.signInIncomplete" : "account.notSignedIn"),
        { kind: "signIn", label: t("account.signIn") },
        failed,
      );
    }
    case "needsSignIn":
      return signedOut(
        t("account.cloudNeedsSignIn"),
        { kind: "signIn", label: t("account.signInAgain") },
        true,
      );
    case "signingIn":
      return signedOut(t("account.cloudSigningIn"), {
        kind: "cancel",
        label: t("account.cancelSignIn"),
      });
    case "storageUnavailable":
      return signedOut(t("account.cloudStorageUnavailable"), null, true);
  }
}
