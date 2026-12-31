import { expect, it } from "vitest";
import {
  endedCommand,
  serverCommand,
} from "../../test/memory/remote-operations";
import { backgroundTasks, formatDuration } from "./background-tasks";

const FOREGROUND = {
  kind: "command",
  command: "make",
  directory: "/srv/app",
  background: false,
} as const;

it("lists what outlived its call, the running ones first", () => {
  const at = 100_000;
  const operations = [
    endedCommand({ id: "ended", createdAt: 1000 }),
    serverCommand({ id: "running", createdAt: 2000 }),
    serverCommand({ id: "short", subject: FOREGROUND, createdAt: at - 5000 }),
    serverCommand({ id: "early", subject: FOREGROUND, createdAt: at - 4000 }),
    serverCommand({ id: "long", subject: FOREGROUND, createdAt: at - 45_000 }),
    endedCommand({ id: "over", subject: FOREGROUND, createdAt: 1000 }),
    endedCommand({
      id: "left-something",
      subject: FOREGROUND,
      createdAt: 1500,
      mayRun: true,
    }),
    serverCommand({
      id: "lost",
      state: { kind: "unknown", cause: "recordDamaged" },
      createdAt: 1200,
      finishedAt: 3000,
    }),
    serverCommand({ id: "edit", subject: { kind: "edit", path: "/a" } }),
  ];
  const { running, ended } = backgroundTasks(operations, ["early"], at);
  expect(running.map((task) => task.id)).toEqual([
    "early",
    "long",
    "running",
    "left-something",
    "lost",
  ]);
  expect(ended.map((task) => task.id)).toEqual(["ended"]);
});

it("keeps durations short", () => {
  expect([45_900, 185_000, 7_800_000].map(formatDuration)).toEqual([
    "45s",
    "3m 05s",
    "2h 10m",
  ]);
});
