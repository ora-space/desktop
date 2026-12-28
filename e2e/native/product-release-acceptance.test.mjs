import assert from "node:assert/strict";
import test from "node:test";
import { assessRound, validatePlan } from "./product-release-acceptance.mjs";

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
    render: { selector: "main p", text: "fixture result" },
  }));
  assert.doesNotThrow(() => validatePlan({ rounds }));
  assert.throws(() => validatePlan({ rounds: rounds.slice(1) }), /five prepared rounds/);
  assert.throws(() => validatePlan({
    rounds: [...rounds.slice(0, 4), { ...rounds[4], expectedOutputCount: 512 }],
  }), /exceed initial credit/);
  assert.throws(() => validatePlan({ rounds: [...rounds.slice(0, 4), rounds[0]] }), /fresh runs/);
});
