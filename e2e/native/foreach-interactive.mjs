// Opt-in Windows Desktop WebView smoke test (Node 22+).
// From the repository root, install dependencies and run Vite in its own terminal:
//   deno install --frozen
//   deno task --filter @ora/desktop dev
// In another PowerShell terminal, build a distinct debug app and run the smoke test:
//   $env:TAURI_CONFIG='{"identifier":"space.ora.desktop.e2e.foreach"}'
//   cargo build --locked -p ora-desktop -p ora-reaper
//   Copy-Item target/debug/ora-reaper.exe apps/desktop/src-tauri/binaries/ora-reaper-x86_64-pc-windows-msvc.exe
//   node e2e/native/foreach-interactive.mjs target/debug/ora-desktop.exe
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { copyFile, mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const executable = process.argv[2];
assert.ok(
  executable &&
    process.platform === "win32" &&
    path.basename(path.dirname(path.resolve(executable))) === "debug",
  "pass a Windows debug Desktop executable",
);
const repo = fileURLToPath(new URL("../../", import.meta.url));
const temporaryParent = path.resolve(tmpdir());
const fixtureRoot = await mkdtemp(
  path.join(temporaryParent, "ora-foreach-ui-"),
);
assert.equal(path.dirname(fixtureRoot), temporaryParent);
const repair = "[fake-pass-after-retry] native UI repair";
let desktop;
let exited;
let socket;

async function poll(description, read, timeout = 30_000) {
  const deadline = Date.now() + timeout;
  do {
    const value = await read();
    if (value) return value;
    await delay(150);
  } while (Date.now() < deadline);
  throw new Error(`Timed out: ${description}`);
}

async function unusedPort() {
  const reserve = createServer().listen(0, "127.0.0.1");
  await once(reserve, "listening");
  const { port } = reserve.address();
  await new Promise((resolve, reject) =>
    reserve.close((error) => (error ? reject(error) : resolve())),
  );
  return port;
}

let id = 0;
function cdp(method, params) {
  const requestId = ++id;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      socket.removeEventListener("message", receive);
      reject(new Error(`WebView did not respond to ${method}`));
    }, 12_000);
    function receive({ data }) {
      const response = JSON.parse(data);
      if (response.id !== requestId) return;
      clearTimeout(timer);
      socket.removeEventListener("message", receive);
      const problem = response.error ?? response.result?.exceptionDetails;
      if (problem) {
        reject(
          new Error(
            problem.exception?.description ?? problem.message ?? problem.text,
          ),
        );
      } else {
        resolve(response.result);
      }
    }
    socket.addEventListener("message", receive);
    socket.send(JSON.stringify({ id: requestId, method, params }));
  });
}

async function page(fn, ...args) {
  const { result } = await cdp("Runtime.evaluate", {
    expression: `(${fn})(...${JSON.stringify(args)})`,
    awaitPromise: true,
    returnByValue: true,
  });
  return result.value;
}

function invoke(command, request) {
  return page(
    async (method, request) => {
      try {
        return {
          value: await window.__TAURI_INTERNALS__.invoke(method, { request }),
        };
      } catch (error) {
        return { error };
      }
    },
    command,
    request,
  ).then(({ value, error }) => {
    if (error) throw new Error(`${command}: ${JSON.stringify(error)}`);
    return value;
  });
}

function point(selector, text, useAccessibleName) {
  const element = [...document.querySelectorAll(selector)].find((candidate) => {
    const label = useAccessibleName
      ? candidate.getAttribute("aria-label")
      : candidate.textContent;
    return (
      candidate.getClientRects().length &&
      !candidate.disabled &&
      candidate.getAttribute("aria-disabled") !== "true" &&
      (!text || new RegExp(text).test(label?.trim()))
    );
  });
  if (!element) return null;
  element.scrollIntoView({ block: "nearest", inline: "nearest" });
  const rect = element.getBoundingClientRect();
  return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
}

async function click(label, selector, text, accessible = false) {
  const position = await poll(label, () =>
    page(point, selector, text, accessible),
  );
  await cdp("Input.dispatchMouseEvent", {
    type: "mousePressed",
    ...position,
    button: "left",
    clickCount: 1,
  });
  await cdp("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    ...position,
    button: "left",
    clickCount: 1,
  });
}

function contains(text) {
  return page((text) => document.body.innerText.includes(text), text);
}

/** Check the active transcript only. The inspector may still show the configured instruction. */
async function checkNodeTranscript(sessionId, expectedMessages) {
  await poll("the selected node transcript is mounted", () =>
    page((id) => {
      const pane = document.querySelector("[data-session-transcript]");
      return (
        pane?.dataset.sessionTranscript === id &&
        !!pane.querySelector('[data-testid="message-list"]')
      );
    }, sessionId),
  );
  const transcript = await page(() => {
    const pane = document.querySelector("[data-session-transcript]");
    const list = pane.querySelector('[data-testid="message-list"]');
    return {
      userRows: [...pane.querySelectorAll("[data-turn-user]")].map(
        (row) => row.textContent,
      ),
      overflow: list.scrollWidth - list.clientWidth,
    };
  });
  assert.ok(
    transcript.overflow <= 1,
    "the node transcript should fit the viewport",
  );
  assert.equal(
    transcript.userRows.length,
    expectedMessages.length,
    "the automatic opening prompt must not become a user bubble",
  );
  expectedMessages.forEach((message, index) =>
    assert.ok(
      transcript.userRows[index].includes(message),
      "retain the human follow-up",
    ),
  );
}

function verdict(row) {
  return JSON.parse(row.payload ?? "{}").completion?.taskVerdict?.status;
}

try {
  const seed = spawn(
    "cargo",
    [
      "test",
      "--locked",
      "-p",
      "ora-desktop-tests",
      "--test",
      "desktop",
      "seed_foreach_interactive_verdict_ui",
      "--",
      "--ignored",
    ],
    {
      cwd: repo,
      env: { ...process.env, ORA_FOREACH_UI_ROOT: fixtureRoot },
      stdio: "inherit",
    },
  );
  const [seedCode] = await once(seed, "exit");
  assert.equal(seedCode, 0, "could not prepare the Desktop fixture");
  const {
    runId,
    package: agentPackage,
    fakeAgent,
  } = JSON.parse(
    await readFile(path.join(fixtureRoot, "fixture.json"), "utf8"),
  );
  const bin = path.join(fixtureRoot, "bin");
  await mkdir(bin);
  await copyFile(fakeAgent, path.join(bin, "deno.exe"));
  const port = await unusedPort();
  desktop = spawn(path.resolve(executable), [], {
    cwd: bin,
    env: {
      ...process.env,
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ORA_DATA_DIR: path.join(fixtureRoot, "app_data"),
      ORA_DESKTOP_TEST_HOME: path.join(fixtureRoot, "home"),
      WEBVIEW2_USER_DATA_FOLDER: path.join(fixtureRoot, "profile"),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}`,
    },
    stdio: "ignore",
    windowsHide: true,
  });
  exited = once(desktop, "exit");
  const debuggerUrl = await poll(
    "Desktop WebView",
    async () => {
      assert.equal(desktop.exitCode, null, "Desktop exited during startup");
      const tabs = await fetch(`http://127.0.0.1:${port}/json/list`)
        .then((response) => response.json())
        .catch(() => []);
      return tabs.find(
        (tab) =>
          tab.type === "page" && tab.url.startsWith("http://127.0.0.1:1420"),
      )?.webSocketDebuggerUrl;
    },
    60_000,
  );
  socket = new WebSocket(debuggerUrl);
  const handshake = new AbortController();
  // Keep the process alive for cleanup even if the Desktop and socket both exit.
  const handshakeTimer = setTimeout(() => handshake.abort(), 12_000);
  try {
    await once(socket, "open", { signal: handshake.signal });
  } finally {
    clearTimeout(handshakeTimer);
  }
  await poll(
    "Desktop shell initialization",
    () => contains("Session E2E"),
    60_000,
  );
  const detail = () => invoke("get_workflow_run", { runId });
  await invoke("start_workflow_run", { runId });
  const first = await poll(
    "first item parked with a failed verdict",
    async () => {
      const run = await detail();
      assert.notEqual(run.run.status, "failed", run.run.error);
      return run.nodes.find(
        (row) =>
          row.nodeId === "agent" &&
          row.iteration === 0 &&
          row.status === "pending" &&
          verdict(row) === "failed",
      );
    },
  );
  assert.ok(first.sessionId);
  assert.equal(
    (await detail()).nodes.some(
      (row) => row.nodeId === "consumer" || row.iteration === 1,
    ),
    false,
  );

  await click(
    "run in workspace sidebar",
    "button,[role=button]",
    "^Foreach verdict UI smoke",
  );
  await click("iteration region", "button", "Review items");
  await click(
    "first waiting Agent",
    `[data-waiting-node-run-id="${first.id}"]`,
  );
  await click(
    "open node conversation",
    "button",
    "View node conversation|查看节点会话",
    true,
  );
  await poll(
    "failed verdict in node conversation",
    async () =>
      (await contains("Task criteria not met")) || contains("任务未达标"),
  );
  assert.equal(
    await page(
      () =>
        !!document.querySelector(
          '[data-testid="confirm-agent-completion"]:not([disabled])',
        ),
    ),
    false,
  );
  await checkNodeTranscript(first.sessionId, []);
  await poll("continue action is available", () =>
    page(
      () => !!document.querySelector('[data-testid="continue-current-step"]'),
    ),
  );
  await click(
    "editable continuation composer",
    '[role="textbox"][contenteditable="true"]',
  );
  await page(() => {
    document.querySelector('[role="textbox"][contenteditable="true"]')?.focus();
  });
  await cdp("Input.insertText", { text: repair });
  await poll("repair text in composer", () =>
    page(
      (message) => document.activeElement?.textContent.includes(message),
      repair,
    ),
  );
  for (const type of ["rawKeyDown", "keyUp"]) {
    await cdp("Input.dispatchKeyEvent", {
      type,
      key: "Enter",
      code: "Enter",
      windowsVirtualKeyCode: 13,
    });
  }
  await poll("repair prompt reached the Agent", async () =>
    (
      await readFile(path.join(agentPackage, "acp_prompts.jsonl"), "utf8")
    ).includes(repair),
  );
  const passed = await poll(
    "passed verdict on the original attempt",
    async () => {
      const row = (await detail()).nodes.find((node) => node.id === first.id);
      return row?.status === "pending" && verdict(row) === "passed" && row;
    },
  );
  assert.equal(passed.sessionId, first.sessionId);
  await checkNodeTranscript(first.sessionId, [repair]);
  assert.equal(
    (await detail()).nodes.some(
      (row) => row.nodeId === "consumer" || row.iteration === 1,
    ),
    false,
  );
  await click(
    "confirm the accepted repair",
    '[data-testid="confirm-agent-completion"]',
  );
  const second = await poll("next item after confirmation", async () => {
    const run = await detail();
    return run.nodes.find(
      (row) =>
        row.nodeId === "agent" &&
        row.iteration === 1 &&
        row.status === "pending" &&
        verdict(row) === "failed",
    );
  });
  assert.notEqual(second.sessionId, first.sessionId);
  const after = await detail();
  assert.equal(
    after.nodes.find((row) => row.id === first.id)?.status,
    "succeeded",
  );
  assert.equal(
    after.nodes.filter(
      (row) =>
        row.nodeId === "consumer" &&
        row.iteration === 0 &&
        row.status === "succeeded",
    ).length,
    1,
  );

  await click(
    "locate the second waiting Agent",
    `[data-waiting-node-run-id="${second.id}"]`,
  );
  await click(
    "go back to the first iteration item",
    "[data-iteration-region] button",
    "Previous|上一",
    true,
  );
  if (!(await page(() => !!document.querySelector('[role="textbox"]')))) {
    await click(
      "open the historical conversation",
      "button",
      "View node conversation|查看节点会话",
      true,
    );
  }
  await poll("previous item shows its repair transcript", () =>
    contains(repair),
  );
  await checkNodeTranscript(first.sessionId, [repair]);
  assert.equal(
    await page(() => {
      const box = document.querySelector(
        '[role="textbox"][contenteditable="false"][aria-disabled="true"]',
      );
      return (
        !!box &&
        !document.querySelector(
          '[data-testid="continue-current-step"],[data-testid="confirm-agent-completion"]',
        )
      );
    }),
    true,
    "historical item must have a disabled composer and no completion controls",
  );

  const prompts = (
    await readFile(path.join(agentPackage, "acp_prompts.jsonl"), "utf8")
  )
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  assert.equal(
    prompts.filter(({ prompt }) => prompt.includes(repair)).length,
    1,
  );
  assert.equal(prompts[0].sessionId, prompts[1].sessionId);
  console.log(
    "PASS foreach Desktop WebView: blocked, repaired in the same session, confirmed, advanced, and historical item is read-only",
  );
} catch (error) {
  if (socket?.readyState === WebSocket.OPEN) {
    console.error(
      await page(() => ({
        screen: document.body.innerText.slice(-1_800),
        composers: [...document.querySelectorAll('[role="textbox"]')].map(
          (box) => ({
            editable: box.contentEditable,
            disabled: box.getAttribute("aria-disabled"),
            text: box.textContent.slice(0, 90),
          }),
        ),
        controls: [...document.querySelectorAll("button")]
          .filter((button) => button.getClientRects().length)
          .map(
            (button) =>
              button.getAttribute("aria-label") || button.innerText.trim(),
          )
          .filter(Boolean)
          .map((label) => label.slice(0, 100))
          .slice(-30),
      })).catch(() => null),
    );
  }
  throw error;
} finally {
  socket?.close();
  if (desktop?.exitCode === null) desktop.kill();
  await exited?.catch(() => {});
  await rm(fixtureRoot, {
    recursive: true,
    force: true,
    maxRetries: 8,
    retryDelay: 250,
  });
}
