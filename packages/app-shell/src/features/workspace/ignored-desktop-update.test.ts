import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  ignoreDesktopUpdate,
  clearDeferredDesktopUpdate,
  consumeDeferredDesktopUpdate,
  deferDesktopUpdate,
  useDeferredDesktopUpdate,
  useIgnoredDesktopUpdate,
} from "./ignored-desktop-update";

describe("ignored Desktop updates", () => {
  it("consumes an explicit deferred version once and replaces an earlier ignore", () => {
    window.localStorage.clear();
    ignoreDesktopUpdate("1.0.2");
    deferDesktopUpdate("1.0.2");
    const { result, unmount } = renderHook(() => [
      useDeferredDesktopUpdate(),
      useIgnoredDesktopUpdate("1.0.2"),
    ]);
    expect(result.current).toEqual(["waiting:1.0.2", false]);
    unmount();
    expect(consumeDeferredDesktopUpdate("1.0.2")).toBe(true);
    expect(consumeDeferredDesktopUpdate("1.0.2")).toBe(false);
    const next = renderHook(useDeferredDesktopUpdate);
    expect(next.result.current).toBe("reminded:1.0.2");
    next.unmount();
    clearDeferredDesktopUpdate("1.0.3");
    expect(renderHook(useDeferredDesktopUpdate).result.current).toBeNull();
  });
  it("remembers the 20 most recently ignored versions across mounts", () => {
    window.localStorage.clear();
    for (let index = 1; index <= 20; index++) {
      ignoreDesktopUpdate(`1.0.${index}`);
    }
    ignoreDesktopUpdate("1.0.1");
    ignoreDesktopUpdate("1.0.21");

    const { result } = renderHook(() => [
      useIgnoredDesktopUpdate("1.0.1"),
      useIgnoredDesktopUpdate("1.0.2"),
      useIgnoredDesktopUpdate("1.0.3"),
      useIgnoredDesktopUpdate("1.0.21"),
    ]);

    expect(result.current).toEqual([true, false, true, true]);
    const stored: unknown = JSON.parse(
      window.localStorage.getItem("ora.desktopUpdate.ignoredVersions") ?? "[]",
    );
    expect(stored).toHaveLength(20);
  });
});
