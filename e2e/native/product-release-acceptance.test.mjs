import assert from "node:assert/strict";
import test from "node:test";
import {
  assessRound,
  hasRenderedWitness,
  measureRound,
  parsePlan,
  validatePlan,
} from "./product-release-acceptance.mjs";

const browser = {
  gaps: [16, 50, 51, 200],
  lostForeground: false,
  startedAtMs: 1000,
  finishedAtMs: 1350,
};

function sample(atMs, desktopWorkingSet, webviewWorkingSet) {
  return { atMs, foreground: true, webviewProcesses: 3, desktopWorkingSet, webviewWorkingSet };
}

const samples = [sample(950, 90, 25), sample(1150, 70, 60), sample(1400, 75, 55)];

test("200 ms is inclusive, the long-frame count excludes 50 ms, and combined memory peaks at one sample", () => {
  assert.deepEqual(assessRound(browser, samples), {
    valid: true,
    passed: true,
    maxGapMs: 200,
    gapsOver50Ms: 2,
    desktopPeakBytes: 90,
    webviewPeakBytes: 60,
    combinedPeakBytes: 130,
  });
  assert.equal(assessRound({ ...browser, gaps: [201] }, samples).passed, false);
});

test("rejects browser blur, loss of native foreground, missing WebView2 processes and incomplete time coverage", () => {
  assert.equal(assessRound({ ...browser, lostForeground: true }, samples).valid, false);
  assert.equal(assessRound(browser, [{ ...samples[0], foreground: false }, ...samples.slice(1)]).valid, false);
  assert.equal(assessRound(browser, [{ ...samples[0], webviewProcesses: 0 }, ...samples.slice(1)]).valid, false);
  assert.equal(assessRound(browser, samples.slice(1)).valid, false);
  assert.equal(assessRound(browser, samples.slice(0, -1)).valid, false);
  assert.equal(assessRound(browser, [samples[0], samples[2]]).valid, false);
});

test("requires five rounds with at least 24 fresh runs and fixture expectations beyond initial credit", () => {
  const rounds = Array.from({ length: 5 }, (_, round) => ({
    runIds: Array.from({ length: 24 }, (_, run) => `${round}-${run}`),
    expectedOutputCount: 513,
    eventShape: "tool_updates",
    render: {
      runId: `${round}-0`,
      sessionId: `session-${round}`,
      selector: "[data-turn-response] p",
      text: `fixture result-${round}`,
    },
  }));
  assert.doesNotThrow(() => validatePlan({ rounds }));
  assert.throws(() => validatePlan({ rounds: rounds.slice(1) }), /five prepared rounds/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), { ...rounds[4], expectedOutputCount: 512 }],
  }), /exceed initial credit/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), {
      ...rounds[4], runIds: [...rounds[4].runIds.slice(0, -1), rounds[0].runIds[0]],
    }],
  }), /fresh runs/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), {
      ...rounds[4], render: { ...rounds[4].render, text: rounds[0].render.text },
    }],
  }), /distinct output marker/);
  assert.deepEqual(parsePlan("\uFEFF" + JSON.stringify({ rounds })), { rounds });
});

test("matching output in an older transcript cannot satisfy the current run", () => {
  const marker = { textContent: "real marker", getClientRects: () => [{}] };
  const transcript = (sessionId) => ({
    getAttribute: () => sessionId,
    querySelectorAll: () => [marker],
  });
  const states = [{ run: { id: "run-1" }, nodes: [{ sessionId: "session-1" }] }];
  const render = { runId: "run-1", sessionId: "session-1", selector: "p", text: "real marker" };
  assert.equal(hasRenderedWitness({ querySelectorAll: () => [transcript("old")] }, states, render), false);
  assert.equal(hasRenderedWitness({ querySelectorAll: () => [transcript("session-1")] }, states, render), true);
  assert.equal(hasRenderedWitness({ querySelectorAll: () => [transcript("session-1")] },
    states, { ...render, runId: "other-run" }), false);
});

test("a failed round retains samples collected before the failure", async () => {
  const native = { samples: [samples[0]], latest: () => native.samples.at(-1) };
  const responses = [true, browser];
  const cdp = { eval: async () => responses.shift() };
  const attempt = await measureRound(cdp, native, async () => {
    native.samples.push(...samples.slice(1));
    throw new Error("workflow timed out");
  });
  assert.equal(attempt.passed, false);
  assert.equal(attempt.valid, false);
  assert.equal(attempt.error, "Error: workflow timed out");
  assert.deepEqual(attempt.browser, browser);
  assert.deepEqual(attempt.samples, samples);
});

test("CDP cleanup failure preserves the first error and the native samples", async () => {
  const native = { samples: [samples[0]], latest: () => native.samples.at(-1) };
  const cdp = { eval: async () => {
    if (native.samples.length === 1) return true;
    throw new Error("CDP disconnected");
  } };
  const attempt = await measureRound(cdp, native, async () => {
    native.samples.push(samples[1]);
    throw new Error("foreground lost");
  });
  assert.equal(attempt.valid, false);
  assert.equal(attempt.error, "Error: foreground lost");
  assert.equal(attempt.collectionError, "Error: CDP disconnected");
  assert.equal(attempt.samples.length, 2);
});
