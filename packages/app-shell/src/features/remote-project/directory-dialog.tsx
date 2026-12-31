import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from "@ora/ui";
import { IconArrowUp, IconFolder, IconLoader2 } from "@tabler/icons-react";
import type { RemoteConnection } from "@ora/contracts";
import { OverflowText } from "../../components/overflow-text";
import { localizeContractError } from "../../i18n/contract-error";
import { projectNameFromPath } from "../../lib/project-name";
import { forgetRemoteDirectories } from "../../state/data/remote-projects";
import { useCreateRemoteProject } from "../../state/hooks/use-remote-projects";
import { connectionAddress } from "../remote-connection/connection-model";
import { useDirectoryChoices, type DirectoryChoice } from "./directory-choices";
import {
  chosenDirectory,
  directoryQuery,
  parentInput,
} from "./directory-input";
import { TrustNotice } from "./title-notes";
import { ServerStatus } from "./server-status";

/** Long enough to skip the states between two keystrokes, short enough to feel immediate. */
const QUERY_DELAY_MS = 150;

/**
 * Chooses a directory on a server and creates the project there.
 *
 * What is typed survives a lost connection and a refused directory, so nothing has to be entered
 * twice. The host confirms the directory before it saves anything.
 */
export function DirectoryDialog({
  connection,
  isNewServer,
  onClose,
  onCancel,
  onCreated,
}: {
  connection: RemoteConnection;
  /** The server was added in this same flow, so cancelling removes it again. */
  isNewServer: boolean;
  /** The dialog was dismissed, by Escape, its close button or a press outside. */
  onClose: () => void;
  /** The cancel button was pressed. */
  onCancel: () => void;
  onCreated: () => void;
}) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const field = useId();
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState("");
  const [settledText, setSettledText] = useState("");
  const [active, setActive] = useState<number | null>(null);
  // The one row whose full path shows: under the mouse, or reached with the arrow keys.
  const [revealed, setRevealed] = useState<string | null>(null);
  const create = useCreateRemoteProject();
  const connectionId = connection.id;

  useEffect(() => {
    const timer = setTimeout(() => setSettledText(text), QUERY_DELAY_MS);
    return () => clearTimeout(timer);
  }, [text]);
  useEffect(
    () => () => forgetRemoteDirectories(queryClient, connectionId),
    [connectionId, queryClient],
  );

  const offered = useDirectoryChoices(connection, directoryQuery(settledText));
  // Rows that answer an earlier text must not be picked for the current one.
  const isCurrent = text === settledText;
  const home =
    connection.state.kind === "connected" ? connection.state.server.home : null;
  const up =
    offered.listedPath === null ? null : parentInput(offered.listedPath, home);
  const directory = chosenDirectory(text);
  const canCreate =
    directory !== null &&
    connection.state.kind === "connected" &&
    !create.isPending;

  const enter = (next: string) => {
    setText(next);
    // A choice is deliberate, so it does not wait like typing does.
    setSettledText(next);
    setActive(null);
    setRevealed(null);
    create.reset();
    input.current?.focus();
  };
  const choose = (choice: DirectoryChoice | undefined) => {
    if (choice?.isAccessible && isCurrent) enter(choice.input);
  };
  const move = (step: 1 | -1) => {
    const count = offered.choices.length;
    if (count === 0) return;
    const next =
      active === null
        ? step === 1
          ? 0
          : count - 1
        : (active + step + count) % count;
    setActive(next);
    setRevealed(offered.choices[next]?.key ?? null);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      move(event.key === "ArrowDown" ? 1 : -1);
    } else if (
      event.key === "Tab" &&
      !event.shiftKey &&
      text !== "" &&
      isCurrent &&
      offered.choices.length > 0
    ) {
      event.preventDefault();
      choose(
        active === null
          ? offered.choices.find((choice) => choice.isAccessible)
          : offered.choices[active],
      );
    } else if (event.key === "Enter" && active !== null) {
      event.preventDefault();
      choose(offered.choices[active]);
    }
  };
  const submit = () => {
    if (!canCreate) return;
    create.mutate(
      {
        // The home directory is called by its real name.
        name: projectNameFromPath(
          directory === "~" && home !== null ? home : directory,
        ),
        connectionId,
        path: directory,
      },
      { onSuccess: onCreated },
    );
  };

  return (
    <Dialog
      open
      onOpenChange={(open) => !open && !create.isPending && onClose()}
    >
      <DialogContent className="grid-cols-1 gap-0 overflow-hidden p-0 sm:max-w-lg">
        <form
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            submit();
          }}
        >
          <div className="space-y-3 p-4">
            <DialogHeader className="pr-8">
              <DialogTitle className="flex items-center gap-1.5">
                <OverflowText
                  className="leading-normal"
                  text={t("remoteProject.directory.title", {
                    name: connection.name,
                  })}
                />
                <TrustNotice />
              </DialogTitle>
              <DialogDescription className="break-words">
                {connectionAddress(connection)}
              </DialogDescription>
            </DialogHeader>
            <ServerStatus connection={connection} />
            <div className="space-y-1.5">
              <label htmlFor={field} className="text-sm font-medium">
                {t("remoteProject.directory.field")}
              </label>
              <Input
                id={field}
                ref={input}
                value={text}
                placeholder={t("remoteProject.directory.placeholder")}
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                autoFocus
                disabled={create.isPending}
                role="combobox"
                aria-expanded
                aria-controls={`${field}-list`}
                aria-activedescendant={
                  active === null ? undefined : `${field}-${active}`
                }
                onChange={(event) => {
                  setText(event.target.value);
                  setActive(null);
                  setRevealed(null);
                  create.reset();
                }}
                onKeyDown={onKeyDown}
              />
            </div>
            <div className="overflow-hidden rounded-md border border-border">
              <div className="flex h-8 items-center gap-1 border-b border-border bg-muted/40 pr-1 pl-3 text-xs text-muted-foreground">
                <OverflowText className="flex-1" text={offered.heading} />
                {up !== null && (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onClick={() => enter(up)}
                  >
                    <IconArrowUp />
                    {t("remoteProject.directory.up")}
                  </Button>
                )}
                {offered.listedPath === null && (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onClick={() => enter("~/")}
                  >
                    {t("remoteProject.directory.browse")}
                  </Button>
                )}
              </div>
              <div className="h-52 overflow-y-auto p-1">
                <ul
                  id={`${field}-list`}
                  role="listbox"
                  aria-label={offered.heading}
                >
                  {offered.choices.map((choice, index) => (
                    <ChoiceRow
                      key={choice.key}
                      id={`${field}-${index}`}
                      choice={choice}
                      isActive={active === index}
                      isRevealed={revealed === choice.key}
                      onReveal={(isRevealed) =>
                        setRevealed((current) =>
                          isRevealed
                            ? choice.key
                            : current === choice.key
                              ? null
                              : current,
                        )
                      }
                      onChoose={() => choose(choice)}
                    />
                  ))}
                </ul>
                {offered.hint !== null && (
                  <p
                    role="status"
                    className="px-2 py-1.5 text-xs text-muted-foreground"
                  >
                    {offered.hint}
                  </p>
                )}
                {offered.error !== null && (
                  <p
                    role="alert"
                    className="px-2 py-1.5 text-xs text-destructive"
                  >
                    {offered.error}
                  </p>
                )}
              </div>
            </div>
            {create.error !== null && (
              <p role="alert" className="break-words text-sm text-destructive">
                {localizeContractError(create.error, t)}
              </p>
            )}
            {isNewServer && (
              <p className="break-words text-xs text-muted-foreground">
                {t("remoteProject.directory.cancelRemoves", {
                  name: connection.name,
                })}
              </p>
            )}
          </div>
          <DialogFooter className="mx-0 mb-0">
            <Button
              type="button"
              variant="outline"
              disabled={create.isPending}
              onClick={onCancel}
            >
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={!canCreate}>
              {create.isPending && <IconLoader2 className="animate-spin" />}
              {t(
                isNewServer
                  ? "remoteProject.directory.save"
                  : "remoteProject.directory.use",
              )}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/**
 * One directory by its name. The full path would leave no room for long names, so it is shown
 * beside the dialog, where it covers no other row.
 */
function ChoiceRow({
  id,
  choice,
  isActive,
  isRevealed,
  onReveal,
  onChoose,
}: {
  id: string;
  choice: DirectoryChoice;
  isActive: boolean;
  isRevealed: boolean;
  onReveal: (isRevealed: boolean) => void;
  onChoose: () => void;
}) {
  const row = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (isActive) row.current?.scrollIntoView?.({ block: "nearest" });
  }, [isActive]);
  return (
    <Tooltip open={isRevealed} onOpenChange={onReveal}>
      <TooltipTrigger
        id={id}
        render={
          <li
            ref={row}
            role="option"
            aria-selected={isActive}
            aria-disabled={!choice.isAccessible}
            aria-description={choice.input}
            // Keeps the focus in the field, where the keys work.
            onMouseDown={(event) => event.preventDefault()}
            onClick={onChoose}
          />
        }
        className={cn(
          "flex h-8 items-center gap-2 rounded-sm px-2 text-sm",
          isActive && "bg-muted",
          choice.isAccessible
            ? "cursor-pointer hover:bg-muted"
            : "text-muted-foreground",
        )}
      >
        <IconFolder
          className="size-4 shrink-0 text-muted-foreground"
          aria-hidden="true"
        />
        <span className="min-w-0 truncate">{choice.label}</span>
        {choice.parent !== null && (
          <span className="max-w-1/3 shrink-0 truncate text-xs text-muted-foreground">
            {choice.parent}
          </span>
        )}
        {choice.note !== null && (
          <span className="ml-auto shrink-0 text-xs text-muted-foreground">
            {choice.note}
          </span>
        )}
      </TooltipTrigger>
      <TooltipContent
        side="right"
        sideOffset={12}
        className="block max-w-80 break-all text-left"
      >
        {choice.input}
      </TooltipContent>
    </Tooltip>
  );
}
