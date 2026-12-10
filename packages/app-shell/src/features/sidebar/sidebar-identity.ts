import type { TFunction } from "i18next";
import type { CloudConnection } from "@ora/contracts";
import type { CurrentUser } from "../../lib/types";

/** What the sidebar account chip shows: two lines, and whether they are about Ora's Cloud. */
export interface SidebarIdentity {
  name: string;
  detail: string;
  /** The second line asks for attention (the sign-in has expired). */
  warning: boolean;
  /** Clicking should open the Cloud settings rather than the first category. */
  cloud: boolean;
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
 * connected to; otherwise it is the Git identity, with the second line saying what Ora is doing.
 * Everything comes from the host's connection state, which never carries the token.
 */
export function sidebarIdentity(
  git: CurrentUser,
  connection: CloudConnection | null,
  t: TFunction,
): SidebarIdentity {
  const gitIdentity = {
    name: git.name,
    detail: git.email,
    warning: false,
    cloud: false,
  };
  if (connection?.kind !== "configured") return gitIdentity;
  const { session } = connection;
  switch (session.kind) {
    case "signedIn":
      return {
        name: session.account.displayName,
        detail: hostOf(connection.server),
        warning: false,
        cloud: true,
      };
    case "unreachable":
      return {
        name: session.account.displayName,
        detail: t("account.cloudUnreachable"),
        warning: false,
        cloud: true,
      };
    case "needsSignIn":
      return {
        name: git.name,
        detail: t("account.cloudNeedsSignIn"),
        warning: true,
        cloud: true,
      };
    case "signingIn":
      return {
        name: git.name,
        detail: t("account.cloudSigningIn"),
        warning: false,
        cloud: true,
      };
    case "signedOut":
    case "storageUnavailable":
      return gitIdentity;
  }
}
