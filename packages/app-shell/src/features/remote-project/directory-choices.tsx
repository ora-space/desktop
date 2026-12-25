import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { RemoteConnection } from "@ora/contracts";
import { localizeContractError } from "../../i18n/contract-error";
import { projectNameFromPath } from "../../lib/project-name";
import {
  useFoundRemoteProjects,
  useRemoteDirectories,
} from "../../state/hooks/use-remote-projects";
import { remoteLocation } from "../../state/hooks/use-remote-workspace";
import { useWorkspaces } from "../../state/hooks/use-workspaces";
import { enterDirectory, type DirectoryQuery } from "./directory-input";

/** One row to choose from. */
export interface DirectoryChoice {
  key: string;
  label: string;
  /** The directory above, only where another row has the same label. */
  parent: string | null;
  note: string | null;
  isAccessible: boolean;
  /** The full path, which is what the field says after choosing it. */
  input: string;
}

export interface DirectoryChoices {
  heading: string;
  choices: DirectoryChoice[];
  /** Said below the rows: still searching, nothing found, more than shown. */
  hint: string | null;
  error: string | null;
  /** The listed directory; null while suggestions are shown. */
  listedPath: string | null;
}

/**
 * What the field offers right now: suggestions while it holds a name, a listing once it holds a
 * path. Suggestions put directories used on this server before the ones found by searching it.
 */
export function useDirectoryChoices(
  connection: RemoteConnection,
  query: DirectoryQuery,
): DirectoryChoices {
  const { t } = useTranslation();
  const isConnected = connection.state.kind === "connected";
  const { data: workspaces } = useWorkspaces();
  const found = useFoundRemoteProjects(connection.id, isConnected);
  const listing = useRemoteDirectories(
    connection.id,
    isConnected && query.kind === "list" ? query : null,
  );

  const suggestions = useMemo(() => {
    const used = (workspaces ?? []).flatMap((workspace) => {
      const location = remoteLocation(workspace);
      return location?.connectionId === connection.id ? [location.path] : [];
    });
    const others = (found.data?.paths ?? []).filter(
      (path) => !used.includes(path),
    );
    const paths = [...new Set([...used, ...others])];
    const isShared = (label: string) =>
      paths.filter((path) => projectNameFromPath(path) === label).length > 1;
    const row = (path: string, note: string): DirectoryChoice => ({
      key: path,
      label: projectNameFromPath(path),
      parent: isShared(projectNameFromPath(path))
        ? projectNameFromPath(path.slice(0, path.lastIndexOf("/")) || "/")
        : null,
      note,
      isAccessible: true,
      input: path,
    });
    return [
      ...[...new Set(used)].map((path) =>
        row(path, t("remoteProject.directory.used")),
      ),
      ...others.map((path) => row(path, t("remoteProject.directory.found"))),
    ];
  }, [connection.id, found.data, t, workspaces]);

  if (query.kind === "suggest") {
    const filter = query.filter.toLowerCase();
    const choices = suggestions.filter((choice) =>
      choice.label.toLowerCase().includes(filter),
    );
    return {
      heading: t("remoteProject.directory.suggestions"),
      choices,
      hint: found.isFetching
        ? t("remoteProject.directory.searching")
        : found.data?.incomplete
          ? t("remoteProject.directory.incomplete")
          : choices.length > 0 || !isConnected
            ? null
            : filter === ""
              ? t("remoteProject.directory.noSuggestions")
              : t("remoteProject.directory.noMatch"),
      error:
        found.error === null || !isConnected
          ? null
          : localizeContractError(found.error, t),
      listedPath: null,
    };
  }

  // Rows of the previous listing stay while the next one loads, but they no longer fit the field.
  const isSettled = listing.data !== undefined && !listing.isPlaceholderData;
  return {
    heading: query.path,
    choices: isSettled
      ? listing.data.directories.map(({ name, accessible }) => ({
          key: name,
          label: name,
          parent: null,
          note: accessible ? null : t("remoteProject.directory.noPermission"),
          isAccessible: accessible,
          input: enterDirectory(query.path, name),
        }))
      : [],
    hint: listing.isFetching
      ? t("remoteProject.directory.loading")
      : !isSettled
        ? null
        : listing.data.truncated
          ? t("remoteProject.directory.truncated")
          : listing.data.directories.length === 0
            ? t("remoteProject.directory.noMatch")
            : null,
    error:
      listing.error === null || !isConnected
        ? null
        : localizeContractError(listing.error, t),
    listedPath: query.path,
  };
}
