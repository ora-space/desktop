import type { ChatTurn } from "@ora/chat";
import type { RemoteSkillLoad, RemoteSkillState } from "@ora/contracts";
import { describe, expect, it } from "vitest";
import { serverCall } from "../../test/memory/remote-operations";
import { withLatestSkills } from "./latest-skills";
import { remoteCall } from "./remote-call";

const skill = (state: RemoteSkillState) => ({
  id: "id-1",
  name: "notes",
  state,
});

function turn(status: ChatTurn["status"]): ChatTurn {
  const loading = serverCall(
    { tool: "loadSkill", skill: skill({ kind: "loading" }) },
    { status: "in_progress", durationMs: 7 },
  );
  return {
    id: "t1",
    userMessage: { id: "u1", content: "go", createdAt: 1 },
    items: [loading],
    status,
    stopReason: status === "completed" ? "end_turn" : null,
    error: null,
    createdAt: 1,
  } as ChatTurn;
}

/** The card after the backend has answered. */
function card(turns: ChatTurn[]) {
  const item = turns[0]?.items[0];
  if (item?.kind !== "toolCall") throw new Error("there is no card");
  const call = remoteCall(item);
  return {
    status: item.status,
    durationMs: item.durationMs,
    content: item.content,
    state: call?.skill?.state,
    refusal: call?.refusal,
  };
}

function load(
  state: RemoteSkillState,
  refusal: RemoteSkillLoad["refusal"] = null,
): RemoteSkillLoad {
  return { callId: "call-1", skill: skill(state), refusal };
}

const text = (value: string) => [
  { type: "content", content: { type: "text", text: value } },
];

describe("cards of skills whose upload outlasts the turn", () => {
  it("stay as they are while nothing new is known", () => {
    const turns = [turn("completed")];
    expect(withLatestSkills(turns, undefined)).toBe(turns);
    expect(withLatestSkills(turns, [load({ kind: "loading" })])).toEqual(turns);
    const running = [turn("streaming")];
    expect(withLatestSkills(running, [])).toEqual(running);
  });

  it("move with the upload", () => {
    const moving: RemoteSkillState = {
      kind: "loading",
      progress: { sentBytes: 1, totalBytes: 4 },
    };
    const [before, after] = [
      [turn("streaming")],
      withLatestSkills([turn("streaming")], [load(moving)]),
    ];
    expect(card(after)).toEqual({ ...card(before), state: moving });
  });

  it("end as the upload did", () => {
    const ready: RemoteSkillState = { kind: "ready", directory: "/home/a/1" };
    expect(card(withLatestSkills([turn("completed")], [load(ready)]))).toEqual({
      status: "completed",
      durationMs: undefined,
      content: text("/home/a/1"),
      state: ready,
      refusal: null,
    });
    const full: RemoteSkillState = {
      kind: "uploadFailed",
      detail: "disk full",
    };
    expect(
      card(withLatestSkills([turn("completed")], [load(full)])),
    ).toMatchObject({ status: "failed", content: text("disk full") });
    expect(
      card(
        withLatestSkills(
          [turn("completed")],
          [load({ kind: "notLoaded" }, "disconnected")],
        ),
      ),
    ).toMatchObject({
      status: "failed",
      content: [],
      state: { kind: "notLoaded" },
      refusal: "disconnected",
    });
  });

  it("end without a skill when Ora was closed meanwhile", () => {
    expect(card(withLatestSkills([turn("completed")], []))).toMatchObject({
      status: "failed",
      state: { kind: "notLoaded" },
      refusal: null,
    });
  });
});
