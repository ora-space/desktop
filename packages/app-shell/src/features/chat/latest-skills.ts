import type { ChatToolCall, ChatTurn } from "@ora/chat";
import type { RemoteCall, RemoteSkillLoad } from "@ora/contracts";
import { REMOTE_CALL_KEY, remoteCall } from "./remote-call";

/**
 * Brings the cards of skills up to date that are being uploaded, also after their turn has ended.
 *
 * The backend knows every upload since it started. One it does not know has ended together with an
 * earlier run of Ora. `loads` is undefined until the backend has answered.
 */
export function withLatestSkills(
  turns: ChatTurn[],
  loads: RemoteSkillLoad[] | undefined,
): ChatTurn[] {
  if (loads === undefined) return turns;
  const latest = new Map(loads.map((load) => [load.callId, load]));
  return turns.map((turn) => {
    let isChanged = false;
    const items = turn.items.map((item) => {
      if (item.kind !== "toolCall") return item;
      const call = remoteCall(item);
      if (call?.skill?.state.kind !== "loading") return item;
      const load = latest.get(item.id);
      if (load === undefined && turn.status === "streaming") return item;
      if (load?.skill.state.kind === "loading") {
        if (load.skill.state.progress === undefined) return item;
        isChanged = true;
        return withCall(item, { ...call, skill: load.skill });
      }
      isChanged = true;
      return withLoad(item, {
        ...call,
        skill: load?.skill ?? { ...call.skill, state: { kind: "notLoaded" } },
        refusal: load?.refusal ?? null,
      });
    });
    return isChanged ? { ...turn, items } : turn;
  });
}

/** The same card with what the backend would have recorded in the end. */
function withLoad(card: ChatToolCall, call: RemoteCall): ChatToolCall {
  const state = call.skill?.state;
  const text =
    state?.kind === "ready"
      ? state.directory
      : state !== undefined && "detail" in state
        ? state.detail
        : undefined;
  return {
    ...withCall(card, call),
    status: state?.kind === "ready" ? "completed" : "failed",
    // The end of the turn is not the end of the upload.
    durationMs: undefined,
    content:
      text === undefined
        ? []
        : [{ type: "content", content: { type: "text", text } }],
  };
}

function withCall(card: ChatToolCall, call: RemoteCall): ChatToolCall {
  const metadata = card.metadata as Record<string, unknown>;
  return { ...card, metadata: { ...metadata, [REMOTE_CALL_KEY]: call } };
}
