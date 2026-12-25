import { describe, expect, it } from "vitest";
import {
  chosenDirectory,
  directoryQuery,
  enterDirectory,
  parentInput,
} from "./directory-input";

describe("directoryQuery", () => {
  it.each([
    ["", { kind: "suggest", filter: "" }],
    ["  app ", { kind: "suggest", filter: "app" }],
    ["~", { kind: "list", path: "~", namePrefix: "" }],
    [" ~ ", { kind: "list", path: "~", namePrefix: "" }],
    ["~/", { kind: "list", path: "~", namePrefix: "" }],
    ["~/co", { kind: "list", path: "~", namePrefix: "co" }],
    ["~/code/o", { kind: "list", path: "~/code", namePrefix: "o" }],
    ["/", { kind: "list", path: "/", namePrefix: "" }],
    ["/da", { kind: "list", path: "/", namePrefix: "da" }],
    ["/data/app", { kind: "list", path: "/data", namePrefix: "app" }],
    ["/data/app/", { kind: "list", path: "/data/app", namePrefix: "" }],
  ])("reads %j", (text, expected) => {
    expect(directoryQuery(text)).toEqual(expected);
  });
});

describe("moving between levels", () => {
  it("goes into a directory", () => {
    expect([
      enterDirectory("/", "data"),
      enterDirectory("/data", "app"),
      enterDirectory("~", "code"),
    ]).toEqual(["/data/", "/data/app/", "~/code/"]);
  });

  it("goes up, past the home directory and no further than the root", () => {
    expect([
      parentInput("/data/app", null),
      parentInput("/data", null),
      parentInput("/", null),
      parentInput("~/code", "/home/alice"),
      parentInput("~", "/home/alice"),
      parentInput("~", null),
    ]).toEqual(["/data/", "/", null, "/home/alice/", "/home/", null]);
  });
});

describe("chosenDirectory", () => {
  it.each([
    ["/data/app/", "/data/app"],
    [" /data/app ", "/data/app"],
    ["~/code", "~/code"],
    ["~", "~"],
    ["~/", "~"],
    // A whole server is never what a project means.
    ["/", null],
    ["~other", null],
    ["app", null],
    ["C:\\app", null],
  ])("reads %j as %j", (text, expected) => {
    expect(chosenDirectory(text)).toBe(expected);
  });
});
