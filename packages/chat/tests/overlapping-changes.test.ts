import type * as acp from "@agentclientprotocol/sdk";
import assert from "node:assert/strict";
import test from "node:test";
import type {
  GetSessionOptionsResponse,
  LoadSessionEvent,
  PromptSessionEvent,
} from "@ora/contracts";
import { createChatStore, type ChatSessionClient } from "../src/index.ts";

function onModel(current: string): acp.SessionConfigOption[] {
  return [
    {
      id: "model",
      name: "Model",
      category: "model",
      type: "select",
      currentValue: current,
      options: [
        { value: "fast", name: "Fast" },
        { value: "smart", name: "Smart" },
        { value: "deep", name: "Deep" },
      ],
    },
  ];
}
function optionsEvent(configOptions: acp.SessionConfigOption[]) {
  return {
    type: "session_update",
    update: { sessionUpdate: "config_option_update", configOptions },
  } as const;
}
async function flushed() {
  for (let round = 0; round < 8; round += 1) await Promise.resolve();
}
async function settled(promise: Promise<unknown>): Promise<boolean> {
  let done = false;
  void promise.then(
    () => (done = true),
    () => (done = true),
  );
  await flushed();
  return done;
}
function harness(
  prompt: () => AsyncIterable<PromptSessionEvent>,
  setConfig: () => Promise<Record<string, never>> = async () => ({}),
) {
  const reads: ((configOptions: acp.SessionConfigOption[] | null) => void)[] =
    [];
  const failures: (() => void)[] = [];
  const client: ChatSessionClient = {
    getOptions: () =>
      new Promise<GetSessionOptionsResponse>((resolve, reject) => {
        reads.push((configOptions) => resolve({ configOptions }));
        failures.push(() => reject(new Error("read lost")));
      }),
    load: async function* (): AsyncIterable<LoadSessionEvent> {
      yield { type: "completed" } as const;
    },
    prompt,
    respondToPermission: async () => ({}),
    setConfig,
  };
  const store = createChatStore(client);
  store.getState().initializeSession("ora-1");
  return {
    store,
    reads,
    conversation: () => store.getState().conversations["ora-1"]!,
    read: async (configOptions: acp.SessionConfigOption[] | null) => {
      const waiting = reads.shift();
      failures.shift();
      assert.ok(waiting, "no read is waiting");
      waiting(configOptions);
      await flushed();
    },
    /** Loses the oldest read still waiting. */
    lose: async () => {
      reads.shift();
      const failing = failures.shift();
      assert.ok(failing, "no read is waiting");
      failing();
      await flushed();
    },
  };
}

test("two quick changes that come back to the first model leave no stale marker", async () => {
  const { store, read, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const first = store.getState().setSessionConfig("ora-1", "model", "smart");
  const second = store.getState().setSessionConfig("ora-1", "model", "fast");
  await flushed();
  await read(onModel("smart"));
  await read(onModel("fast"));
  await first;
  await second;
  assert.deepEqual(conversation().configOptions, onModel("fast"));
  assert.deepEqual(
    conversation().modelChanges.map((change) => change.modelName),
    [],
    "the session is back on Fast",
  );
});

test("a model the agent changes mid-turn, with no change in flight, is not marked", async () => {
  const { store, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield optionsEvent(onModel("smart"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "again" });
  assert.deepEqual(conversation().configOptions, onModel("smart"));
  assert.deepEqual(conversation().modelChanges, []);
});

test("a change whose read after it is lost ends anyway, on the options the view had", async () => {
  const { store, lose, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const choosing = store.getState().setSessionConfig("ora-1", "model", "smart");
  await flushed();
  assert.equal(await settled(choosing), false);

  await lose();

  assert.equal(await choosing, "made");
  assert.deepEqual(conversation().configOptions, onModel("fast"));
});

test("overlapping changes are marked against the options before the first of them", async () => {
  const answers: (() => void)[] = [];
  const { store, read, conversation } = harness(
    async function* () {
      yield optionsEvent(onModel("fast"));
      yield { type: "completed", stopReason: "end_turn" } as const;
    },
    () =>
      new Promise((resolve) => {
        answers.push(() => resolve({}));
      }),
  );
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const first = store.getState().setSessionConfig("ora-1", "model", "smart");
  // The session moves to Smart before the second change is asked for.
  store.getState().optionsChanged("ora-1");
  await read(onModel("smart"));
  const second = store.getState().setSessionConfig("ora-1", "model", "fast");
  await flushed();
  for (const answer of answers) answer();
  await flushed();
  // Each change is told by a read that started after it was made.
  await read(onModel("fast"));
  await read(onModel("fast"));
  await first;
  await second;

  assert.deepEqual(conversation().configOptions, onModel("fast"));
  assert.deepEqual(
    conversation().modelChanges,
    [],
    "back on the model they started from",
  );
});

/** The models the transcript is marked as having switched to, oldest first. */
function marks(conversation: { modelChanges: { modelName: string }[] }) {
  return conversation.modelChanges.map((change) => change.modelName);
}

test("a group that comes back to its baseline leaves the mark of an earlier change in place", async () => {
  const { store, read, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const earlier = store.getState().setSessionConfig("ora-1", "model", "smart");
  await flushed();
  await read(onModel("smart"));
  await earlier;
  assert.deepEqual(marks(conversation()), ["Smart"]);

  // Back to Fast and on to Smart again, the second asked before the first ends.
  const first = store.getState().setSessionConfig("ora-1", "model", "fast");
  const second = store.getState().setSessionConfig("ora-1", "model", "smart");
  await flushed();
  await read(onModel("fast"));
  await first;
  await read(onModel("smart"));
  await second;

  assert.deepEqual(marks(conversation()), ["Smart"], "as if picked one by one");
});

test("three changes in flight are marked once, against the options before the first", async () => {
  const { store, read, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const changes = ["smart", "fast", "smart"].map((model) =>
    store.getState().setSessionConfig("ora-1", "model", model),
  );
  await flushed();
  // The first is told by one read; the other two, made during it, by the read after.
  await read(onModel("fast"));
  await read(onModel("smart"));
  await Promise.all(changes);

  assert.deepEqual(marks(conversation()), ["Smart"]);
});

test("a change that fails still ends its group, and the next group takes its own baseline", async () => {
  let calls = 0;
  const { store, read, conversation } = harness(
    async function* () {
      yield optionsEvent(onModel("fast"));
      yield { type: "completed", stopReason: "end_turn" } as const;
    },
    async () => {
      calls += 1;
      if (calls === 1) throw new Error("agent unreachable");
      return {};
    },
  );
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const failing = store.getState().setSessionConfig("ora-1", "model", "smart");
  const made = store.getState().setSessionConfig("ora-1", "model", "smart");
  await assert.rejects(failing);
  await flushed();
  await read(onModel("smart"));
  await made;
  assert.deepEqual(marks(conversation()), ["Smart"]);

  // A new group, so measured against Smart, not the Fast the earlier group started from.
  const back = store.getState().setSessionConfig("ora-1", "model", "fast");
  await flushed();
  await read(onModel("fast"));
  await back;

  assert.deepEqual(marks(conversation()), ["Fast"]);
});

test("a mark an agent switch left at the same point is not covered by one the group put back", async () => {
  const { store, read, conversation } = harness(async function* () {
    yield optionsEvent(onModel("fast"));
    yield { type: "completed", stopReason: "end_turn" } as const;
  });
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  const earlier = store.getState().setSessionConfig("ora-1", "model", "smart");
  await flushed();
  await read(onModel("smart"));
  await earlier;

  // Two overlapping changes; the first ends and replaces the earlier mark.
  const first = store.getState().setSessionConfig("ora-1", "model", "fast");
  const second = store.getState().setSessionConfig("ora-1", "model", "deep");
  await flushed();
  await read(onModel("fast"));
  await first;
  // A switch marks that same point, before the message that carries it.
  await store.getState().sendMessage({
    oraSessionId: "ora-1",
    text: "moved",
    prepare: async () => {
      store.getState().adoptSwitchedAgent("ora-1", onModel("deep"));
      return { availableCommands: [] };
    },
  });
  await read(onModel("deep"));
  await second;

  const point = conversation().modelChanges.find(
    (change) => change.modelName === "Deep",
  )?.afterTurnCount;
  const there = conversation()
    .modelChanges.filter((change) => change.afterTurnCount === point)
    .map((change) => change.modelName);
  assert.deepEqual(there, ["Deep"], "the switch's mark stands alone");
});

test("a change asked after one in its group failed is still marked against the group's baseline", async () => {
  let calls = 0;
  const answers: (() => void)[] = [];
  const { store, read, conversation } = harness(
    async function* () {
      yield optionsEvent(onModel("fast"));
      yield { type: "completed", stopReason: "end_turn" } as const;
    },
    () => {
      calls += 1;
      if (calls === 1) return Promise.reject(new Error("agent unreachable"));
      return new Promise((resolve) => {
        answers.push(() => resolve({}));
      });
    },
  );
  await store.getState().sendMessage({ oraSessionId: "ora-1", text: "hi" });
  // The group starts on Fast: A fails while B is still on its way.
  const a = store.getState().setSessionConfig("ora-1", "model", "smart");
  const b = store.getState().setSessionConfig("ora-1", "model", "smart");
  await assert.rejects(a);
  // The session has moved off the group's baseline when C is asked for.
  store.getState().optionsChanged("ora-1");
  await read(onModel("smart"));
  const c = store.getState().setSessionConfig("ora-1", "model", "fast");
  await flushed();
  for (const answer of answers) answer();
  await flushed();
  await read(onModel("smart"));
  // Smart is off the group's baseline, so the first read marks it.
  assert.deepEqual(marks(conversation()), ["Smart"]);
  await read(onModel("fast"));
  await b;
  await c;

  // Back on Fast, the model the group started from: no mark.
  assert.deepEqual(marks(conversation()), []);
});
