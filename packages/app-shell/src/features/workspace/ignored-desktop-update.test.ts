import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  ignoreDesktopUpdate,
  useIgnoredDesktopUpdate,
} from "./ignored-desktop-update";

describe("ignored Desktop updates", () => {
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
