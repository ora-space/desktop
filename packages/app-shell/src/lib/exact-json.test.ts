import { describe, expect, it } from "vitest";
import { isSameJson, rewriteJson } from "./exact-json";

describe("rewriteJson", () => {
  it.each([
    "9007199254740993",
    "-9223372036854775808",
    "18446744073709551615",
    "1.0",
    "1e400",
    "-0",
    "0.1000000000000000055",
    "42",
  ])("keeps the number %s while another field changes", (number) => {
    expect(
      rewriteJson<{ name: string }>(
        `{ "name": "a", "values": [${number}, {"id": ${number}}] }`,
        (value) => ({ ...value, name: "b" }),
      ),
    ).toBe(`{"name":"b","values":[${number},{"id":${number}}]}`);
  });

  it("leaves text that looks like a number or like the marker alone", () => {
    const text = JSON.stringify({
      digits: "9007199254740993",
      quoted: 'say "9007199254740993" \\',
      marker: "exact-number:1",
      id: 0,
    }).replace('"id":0', '"id":9007199254740993');
    expect(rewriteJson(text, (value) => value)).toBe(text);
  });
});

it("compares content, not formatting, and tells large integers apart", () => {
  expect(isSameJson('{"id": 1}', '{"id":1}')).toBe(true);
  expect(
    isSameJson('{"id": 9007199254740993}', '{"id":9007199254740993}'),
  ).toBe(true);
  expect(isSameJson('{"id":9007199254740993}', '{"id":9007199254740992}')).toBe(
    false,
  );
});
