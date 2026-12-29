import { describe, expect, it } from "vitest";
import type { Edge } from "@xyflow/react";
import {
  candidateEndpointOf,
  connectionForCandidate,
  reconnectDraft,
} from "./connection-gesture";

describe("workflow connection gestures", () => {
  it("preserves the iteration entry handle on a whole-card drop", () => {
    expect(
      connectionForCandidate(
        {
          kind: "new",
          endpoint: "source",
          source: "iter",
          sourceHandle: "iteration-entry",
        },
        "body",
        null,
      ),
    ).toEqual({
      source: "iter",
      target: "body",
      sourceHandle: "iteration-entry",
      targetHandle: null,
    });
  });

  it("reverses a whole-card drop that started at an input handle", () => {
    expect(
      connectionForCandidate(
        {
          kind: "new",
          endpoint: "target",
          target: "origin",
          targetHandle: "origin-input",
        },
        "other",
        null,
      ),
    ).toEqual({
      source: "other",
      target: "origin",
      sourceHandle: null,
      targetHandle: "origin-input",
    });
  });

  it("commits the branch port the candidate card highlighted", () => {
    expect(
      connectionForCandidate(
        {
          kind: "new",
          endpoint: "target",
          target: "origin",
          targetHandle: null,
        },
        "condition",
        "else",
      ),
    ).toEqual({
      source: "condition",
      target: "origin",
      sourceHandle: "else",
      targetHandle: null,
    });
  });

  it("keeps the fixed entry source while reconnecting its target", () => {
    const edge: Edge = {
      id: "entry",
      source: "iter",
      sourceHandle: "iteration-entry",
      target: "old-body",
    };

    expect(
      connectionForCandidate(reconnectDraft(edge, "source"), "new-body", null),
    ).toEqual({
      source: "iter",
      target: "new-body",
      sourceHandle: "iteration-entry",
      targetHandle: null,
    });
  });

  it("names the branch port when a reconnect moves the source onto a condition card", () => {
    const edge: Edge = {
      id: "edge",
      source: "old",
      target: "origin",
    };

    expect(
      connectionForCandidate(
        reconnectDraft(edge, "target"),
        "condition",
        "case-1",
      ),
    ).toEqual({
      source: "condition",
      target: "origin",
      sourceHandle: "case-1",
      targetHandle: null,
    });
  });

  it("names the end of the connection the candidate card must provide", () => {
    expect(
      candidateEndpointOf({
        kind: "new",
        endpoint: "source",
        source: "a",
        sourceHandle: null,
      }),
    ).toBe("target");
    expect(
      candidateEndpointOf({
        kind: "new",
        endpoint: "target",
        target: "a",
        targetHandle: null,
      }),
    ).toBe("source");
    expect(
      candidateEndpointOf(
        reconnectDraft({ id: "e", source: "a", target: "b" }, "target"),
      ),
    ).toBe("source");
  });
});
