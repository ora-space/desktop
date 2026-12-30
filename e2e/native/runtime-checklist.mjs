// Opt-in Windows Desktop WebView smoke test for the runtime deliverable checklist (Node 22+).
// Covers the e2e gaps of the checklist ADR: the editor checklist switch and the step card
// checklist block (confirmation, the refused plain completion with its retry, and force), driven
// through the real window over CDP.
// From the repository root, install dependencies and run Vite in its own terminal:
//   deno install --frozen
//   deno task --filter @ora/desktop dev
// In another PowerShell terminal, build a distinct debug app and run the smoke test:
//   $env:TAURI_CONFIG='{"identifier":"space.ora.desktop.e2e.checklist"}'
//   cargo build --locked -p ora-desktop -p ora-reaper
//   Copy-Item target/debug/ora-reaper.exe apps/desktop/src-tauri/binaries/ora-reaper-x86_64-pc-windows-msvc.exe
//   node e2e/native/runtime-checklist.mjs target/debug/ora-desktop.exe
// When 1420 is taken, serve another port and point both the app and the script at it:
//   deno task --filter @ora/desktop dev --port 1421
//   $env:TAURI_CONFIG='{"identifier":"space.ora.desktop.e2e.checklist","build":{"devUrl":"http://127.0.0.1:1421"}}'
//   node e2e/native/runtime-checklist.mjs target/debug/ora-desktop.exe 1421
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import {
  copyFile,
  mkdir,
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const executable = process.argv[2];
const devPort = process.argv[3] ?? "1420";
assert.ok(
  executable &&
    process.platform === "win32" &&
    path.basename(path.dirname(path.resolve(executable))) === "debug",
  "pass a Windows debug Desktop executable",
);
const repo = fileURLToPath(new URL("../../", import.meta.url));
const temporaryParent = path.resolve(tmpdir());
const fixtureRoot = await mkdtemp(
  path.join(temporaryParent, "ora-checklist-ui-"),
);
assert.equal(path.dirname(fixtureRoot), temporaryParent);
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
  // The conversation panel keeps re-laying out while it settles; only press once the target has
  // stopped moving, otherwise the press lands on whatever slid under the cursor.
  const position = await poll(label, async () => {
    const first = await page(point, selector, text, accessible);
    if (!first) return null;
    await delay(120);
    const second = await page(point, selector, text, accessible);
    return second &&
      Math.abs(first.x - second.x) < 1 &&
      Math.abs(first.y - second.y) < 1
      ? second
      : null;
  });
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

function bodyMatches(pattern) {
  return page(
    (source) => new RegExp(source).test(document.body.innerText),
    pattern.source,
  );
}

function textOf(selector) {
  return page(
    (selector) => document.querySelector(selector)?.textContent ?? null,
    selector,
  );
}

// Base UI renders the visible `<span role="switch">` next to a visually hidden input that carries
// the `id`, so switches are addressed through the label they announce themselves with.
function switchSelector(id) {
  return `[role="switch"][aria-labelledby="${id}-label"]`;
}

function switchState(id) {
  return page((selector) => {
    const element = document.querySelector(selector);
    return (
      element && {
        checked: element.getAttribute("aria-checked") === "true",
        disabled:
          element.getAttribute("aria-disabled") === "true" ||
          element.hasAttribute("data-disabled"),
      }
    );
  }, switchSelector(id));
}

function exists(selector) {
  return page((selector) => !!document.querySelector(selector), selector);
}

function checklistSection() {
  return page(() => {
    const section = document.querySelector(
      '[data-testid="deliverable-checklist"]',
    );
    return (
      section && {
        status: section.getAttribute("data-status"),
        text: section.innerText,
      }
    );
  });
}

function confirmationAt() {
  return page(
    () =>
      document.querySelector('[data-testid="checklist-confirmation-at"]')
        ?.textContent ?? null,
  );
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
      "seed_runtime_checklist_ui",
      "--",
      "--ignored",
    ],
    {
      cwd: repo,
      env: { ...process.env, ORA_CHECKLIST_UI_ROOT: fixtureRoot },
      stdio: "inherit",
    },
  );
  const [seedCode] = await once(seed, "exit");
  assert.equal(seedCode, 0, "could not prepare the Desktop fixture");
  const fixture = JSON.parse(
    await readFile(path.join(fixtureRoot, "fixture.json"), "utf8"),
  );
  const { runId, nodeRunId, editorWorkflowId } = fixture;
  const bin = path.join(fixtureRoot, "bin");
  await mkdir(bin);
  await copyFile(fixture.fakeAgent, path.join(bin, "deno.exe"));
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
          tab.type === "page" &&
          tab.url.startsWith(`http://127.0.0.1:${devPort}`),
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
  const agentRow = async () =>
    (await detail()).nodes.find((row) => row.id === nodeRunId);
  const agentConfig = async () => {
    const { draft } = await invoke("get_workflow", {
      workflowId: editorWorkflowId,
    });
    return JSON.parse(draft.graph).nodes.find((node) => node.id === "agent")
      .data.agentConfig;
  };

  // Step card: the unconfirmed revision offers only the confirmation and the force entry.
  await click(
    "run in workspace sidebar",
    "button,[role=button]",
    "^Checklist UI smoke",
  );
  // Flat graphs list the waiting Agent on the stage; container runs add a region entry first.
  if (await exists(`[data-waiting-node-run-id="${nodeRunId}"]`)) {
    await click("waiting Agent", `[data-waiting-node-run-id="${nodeRunId}"]`);
  }
  await click(
    "open node conversation",
    "button",
    "View node conversation|查看节点会话",
    true,
  );
  const unconfirmed = await poll(
    "unconfirmed checklist block in the node conversation",
    async () => {
      const section = await checklistSection();
      return section?.status === "unconfirmed" && section;
    },
  );
  assert.match(unconfirmed.text, /reports\/summary\.md/);
  assert.equal(
    await confirmationAt(),
    null,
    "an unconfirmed revision shows no confirmation time",
  );
  assert.equal(
    await exists('[data-testid="confirm-deliverable-checklist"]'),
    true,
    "the unconfirmed revision offers the checklist confirmation",
  );
  assert.equal(
    await exists('[data-testid="confirm-agent-completion"]'),
    false,
    "the unconfirmed revision does not offer confirm-and-complete",
  );
  assert.equal(
    await exists('[data-testid="complete-ready-node"]'),
    false,
    "the unconfirmed revision does not enable the plain completion entry",
  );
  await click("open force dialog", '[data-testid="force-complete-node"]');
  const consequence = await poll(
    "force dialog names the unconfirmed checklist",
    () => textOf('[data-testid="force-checklist-consequence"]'),
  );
  assert.match(consequence, /not confirmed yet|当前修订尚未确认/);
  assert.match(
    consequence,
    /does not mark the checklist as confirmed|这不会把清单标记为已确认/,
  );
  await click("cancel force dialog", "button", "^(Cancel|取消)$");
  await poll(
    "force dialog closed",
    async () =>
      (await textOf('[data-testid="force-checklist-consequence"]')) === null,
  );
  assert.equal((await agentRow()).status, "pending");

  // Confirming the revision through the card unlocks confirm-and-complete.
  await click(
    "confirm the checklist revision",
    '[data-testid="confirm-deliverable-checklist"]',
  );
  const confirmed = await poll(
    "confirmed checklist block in the node conversation",
    async () => {
      const section = await checklistSection();
      return section?.status === "confirmed" && section;
    },
  );
  assert.ok(await confirmationAt(), "the confirmed revision shows when");
  assert.equal(
    await exists('[data-testid="confirm-deliverable-checklist"]'),
    false,
    "a confirmed revision no longer offers the checklist confirmation",
  );
  await poll("confirm-and-complete becomes available", () =>
    page(
      () =>
        !!document.querySelector(
          '[data-testid="confirm-agent-completion"]:not([disabled])',
        ),
    ),
  );
  assert.equal(
    (await agentRow()).status,
    "pending",
    "confirming the checklist does not complete the node",
  );

  // A confirmed checklist still checks its items: with the declared file gone, the real card
  // refuses the plain completion, explains the missing item and keeps the ordinary retry.
  const declaredFile = path.join(
    fixtureRoot,
    "workspace",
    "reports",
    "summary.md",
  );
  await rm(declaredFile);
  await click(
    "confirm and complete",
    '[data-testid="confirm-agent-completion"]',
  );
  await poll("card explains the refused completion", () =>
    bodyMatches(/The last completion was rejected|上次完成被拒绝/),
  );
  assert.match(
    await textOf('[data-testid="node-step-bar"]'),
    /Checklist items did not pass the completion check|清单项未通过完成检查/,
  );
  await poll("card names the missing declared item", () =>
    bodyMatches(
      /Runtime checklist: reports\/summary\.md is missing\.|运行时交付物清单：缺少 reports\/summary\.md。/,
    ),
  );
  assert.equal(
    await exists('[data-testid="retry-complete-node"]'),
    true,
    "the refused completion keeps the ordinary retry entry",
  );
  assert.equal(
    await exists('[data-testid="complete-ready-node"]'),
    false,
    "the refused completion replaces the status bar completion entry",
  );
  assert.equal(
    await exists('[data-testid="force-complete-node"]'),
    true,
    "the refused completion still offers force",
  );
  assert.equal(
    (await agentRow()).status,
    "pending",
    "the refused completion leaves the node pending",
  );

  // Producing the missing item and retrying with the ordinary request completes the node; the
  // returned result replaces the old refusal explanation.
  await writeFile(declaredFile, "summary");
  await click("complete again", '[data-testid="retry-complete-node"]');
  await poll(
    "Agent completed after the retry",
    async () => (await agentRow()).status === "succeeded",
  );
  await poll(
    "the old refusal explanation is gone",
    async () =>
      !(await bodyMatches(/The last completion was rejected|上次完成被拒绝/)),
  );
  assert.equal(
    (await detail()).run.status,
    "succeeded",
    "the output step runs after the Agent",
  );

  // The refusal also raised an error toast in the bottom corner where the inspector scrolls its
  // controls; let it dismiss before driving the editor.
  await poll("refusal toast dismissed", () =>
    page(() => !document.querySelector("[data-sonner-toast]")),
  );

  // Editor: the checklist switch writes schemaVersion 10 and the opt-in, and disabling removes it.
  await click(
    "open the workflow library",
    "button",
    "^(Workflows|工作流)\\s+Alpha$",
  );
  await click(
    "draft workflow in workspace sidebar",
    "button,[role=button]",
    "^Checklist editor smoke",
  );
  await click("Agent node on the canvas", '[data-workflow-node-id="agent"]');
  const checklistSwitch = "workflow-agent-completion-checklist";
  const interactiveSwitch = "workflow-agent-interactive";
  await poll("checklist switch is available", async () => {
    const state = await switchState(checklistSwitch);
    return state && !state.disabled && !state.checked;
  });
  assert.match(await textOf(`#${checklistSwitch}-hint`), /schemaVersion 10/);
  await click("enable the runtime checklist", switchSelector(checklistSwitch));
  const enabled = await poll(
    "draft records schemaVersion 10 with the checklist opt-in",
    async () => {
      const config = await agentConfig();
      return config.schemaVersion === 10 && config;
    },
  );
  assert.deepEqual(enabled.completion, {
    files: [{ path: "reports/summary.md" }],
    checklist: true,
  });
  assert.equal(enabled.completionSignal, "agent");
  assert.match(
    await textOf("#workflow-agent-completion-signal-checklist-hint"),
    /turn off the checklist first|请先关闭交付物清单/,
  );
  await click("open the completion rule", "#workflow-agent-completion-signal");
  await poll("end_turn option is disabled while the checklist is on", () =>
    page(
      () =>
        [...document.querySelectorAll('[role="option"]')]
          .find((option) =>
            /normally ended turn|回合正常结束即可/.test(
              option.textContent ?? "",
            ),
          )
          ?.hasAttribute("data-disabled") === true,
    ),
  );
  await click("close the completion rule", "#workflow-agent-completion-signal");
  // Base UI keeps the closed listbox mounted; a closed menu has no visible option.
  await poll("completion rule menu closed", () =>
    page(() =>
      [...document.querySelectorAll('[role="option"]')].every(
        (option) => option.getClientRects().length === 0,
      ),
    ),
  );

  await click("disable the runtime checklist", switchSelector(checklistSwitch));
  const disabled = await poll(
    "draft drops the opt-in and falls back to the lowest capability version",
    async () => {
      const config = await agentConfig();
      return config.schemaVersion === 4 && config;
    },
  );
  assert.deepEqual(disabled.completion, {
    files: [{ path: "reports/summary.md" }],
  });
  assert.equal(
    await textOf("#workflow-agent-completion-signal-checklist-hint"),
    null,
  );

  // The legacy end_turn rule cannot carry the checklist: the switch explains why.
  await click("open the completion rule", "#workflow-agent-completion-signal");
  await click(
    "choose end_turn",
    '[role="option"]',
    "normally ended turn|回合正常结束即可",
  );
  await poll(
    "end_turn disables the checklist switch",
    async () => (await switchState(checklistSwitch))?.disabled,
  );
  assert.match(
    await textOf(`#${checklistSwitch}-hint`),
    /requires the completion rule|需要完成判定为/,
  );
  await poll(
    "draft records end_turn",
    async () => (await agentConfig()).completionSignal === "end_turn",
  );
  await click("open the completion rule", "#workflow-agent-completion-signal");
  await click(
    "choose the agent signal",
    '[role="option"]',
    "reports completion explicitly|智能体显式上报完成",
  );
  await poll("agent signal re-enables the checklist switch", async () => {
    const state = await switchState(checklistSwitch);
    return state && !state.disabled;
  });

  // Turning interactive off drops the opt-in and explains the unsupported shape.
  await click(
    "enable the runtime checklist again",
    switchSelector(checklistSwitch),
  );
  await poll(
    "draft records the opt-in",
    async () => (await agentConfig()).schemaVersion === 10,
  );
  await click("turn off interactive mode", switchSelector(interactiveSwitch));
  await poll(
    "non-interactive disables the checklist switch",
    async () => (await switchState(checklistSwitch))?.disabled,
  );
  assert.match(
    await textOf(`#${checklistSwitch}-hint`),
    /only supported on interactive Agent nodes|仅支持交互式 Agent 节点/,
  );
  const automatic = await poll(
    "draft drops the checklist with interactive mode",
    async () => {
      const config = await agentConfig();
      return config.interactive === false && config;
    },
  );
  assert.equal("checklist" in automatic.completion, false);
  assert.equal(automatic.schemaVersion, 4);

  // Removing the last static completion file keeps the checklist opt-in and version 10.
  await click("turn on interactive mode", switchSelector(interactiveSwitch));
  await poll("interactive mode re-enables the checklist switch", async () => {
    const state = await switchState(checklistSwitch);
    return state && !state.disabled;
  });
  await click(
    "enable the runtime checklist once more",
    switchSelector(checklistSwitch),
  );
  await poll(
    "draft records the opt-in beside the static file",
    async () => (await agentConfig()).schemaVersion === 10,
  );
  await click(
    "remove the last static file",
    "button",
    "^(Remove file|移除文件) 1$",
    true,
  );
  const checklistOnly = await poll(
    "draft keeps the checklist without static files",
    async () => {
      const config = await agentConfig();
      return (
        config.schemaVersion === 10 &&
        !("files" in (config.completion ?? {})) &&
        config
      );
    },
  );
  assert.deepEqual(checklistOnly.completion, { checklist: true });
  console.log(
    "PASS checklist Desktop WebView: unconfirmed card offers confirm/force only, force dialog names the override, confirmation unlocks confirm-and-complete, a missing declared item refuses the plain completion with a retry entry and the retry after producing it completes the node and drops the refusal; editor switch writes and removes schemaVersion 10, keeps the checklist when the last static file is removed, and is disabled with a reason on end_turn and non-interactive nodes",
  );
} catch (error) {
  if (socket?.readyState === WebSocket.OPEN) {
    console.error(
      await page(() => ({
        screen: document.body.innerText.slice(-1_800),
        checklist: document.querySelector(
          '[data-testid="deliverable-checklist"]',
        )?.innerText,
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
