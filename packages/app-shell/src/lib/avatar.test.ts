import { describe, expect, it } from "vitest";
import { firstCharacter, getInitials } from "./avatar";

describe("firstCharacter", () => {
  it("takes the first character of the whole name, not of each word", () => {
    expect(firstCharacter("Eric Wang")).toBe("E");
    expect(firstCharacter("张三")).toBe("张");
    expect(firstCharacter("  ada lovelace ")).toBe("A");
    expect(firstCharacter("")).toBe("");
  });

  it("keeps a character outside the BMP whole", () => {
    expect(firstCharacter("𠮷野家")).toBe("𠮷");
  });
});

describe("getInitials", () => {
  it("still gives two initials for a multi-word name", () => {
    expect(getInitials("Eric Wang")).toBe("EW");
  });
});
