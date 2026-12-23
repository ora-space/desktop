import { selectPages, readPdfPages } from "./pdf-pages";
import {
  testedProvider,
  checkPageBudget,
  approvalKey,
  chooseFigures,
  preparePdf,
  resolvedMode,
  visionTarget,
} from "./pdf-vision";
import { describe, it, expect } from "vitest";
import { strToU8, zipSync } from "fflate";
import {
  MAX_CHARACTERS,
  TextLimit,
  extractText,
  checkedText,
  attachmentPayload,
} from "./attachment-content";
import { extractOffice } from "./office-attachment";

function pack(entries: Record<string, string>) {
  return zipSync(
    Object.fromEntries(
      Object.entries(entries).map(([name, body]) => [
        name,
        strToU8(body, true),
      ]),
    ),
  );
}
describe("workspace attachment extraction", () => {
  it("preserves UTF-8 line positions and rejects malformed, empty and oversized inputs", () => {
    expect(extractText(strToU8("标题\r\nrow,27")).text).toBe(
      "1: 标题\n2: row,27",
    );
    expect(() => extractText(new Uint8Array([255]))).toThrow();
    expect(() => checkedText(" ")).toThrow();
    expect(() => checkedText("a".repeat(128001))).toThrow(RangeError);
  });
  it("reads Windows logs in UTF-16 with either byte order", () => {
    for (const bytes of [
      [255, 254, 65, 0, 13, 0, 10, 0, 45, 78],
      [254, 255, 0, 65, 0, 13, 0, 10, 78, 45],
    ])
      expect(extractText(Uint8Array.from(bytes), "log")).toEqual({
        text: "1: A\n2: 中",
        warnings: [],
      });
  });
  it("requires preview confirmation for inferred Windows log encodings", () => {
    const gbk = Uint8Array.from([214, 208, 206, 196]);
    expect(extractText(gbk, "log")).toEqual({
      text: "1: 中文",
      warnings: ["GB18030"],
    });
    expect(() => extractText(gbk, "json")).toThrow("encoding");
    const bytes = Uint8Array.from([66, 0, 117, 0, 105, 0, 108, 0, 100, 0]);
    expect(extractText(bytes, "log")).toEqual({
      text: "1: Build",
      warnings: ["UTF-16LE"],
    });
  });
  it("distinguishes empty logs, binary data and malformed BOMs", () => {
    expect(() => extractText(new Uint8Array(), "log")).toThrow("empty");
    for (const bytes of [
      [0, 0, 0, 0],
      [255, 254, 65],
      [239, 187, 191, 214, 208],
    ])
      expect(() => extractText(Uint8Array.from(bytes), "log")).toThrow(
        "encoding",
      );
  });
  it("keeps PDF page numbers, missing text and unknown glyph warnings in scope", () => {
    const pages = ["omit", "", "x�", "last"];
    expect(selectPages(pages, 2, 3)).toMatchObject({
      text: "Page 3: x�",
      warnings: ["PDF p.2–3 / 4", "PDF p.2", "PDF p.3 (�)"],
    });
    expect(selectPages(pages, 4, 4).warnings).toEqual(["PDF p.4–4 / 4"]);
    expect(() => selectPages(pages, 0, 2)).toThrow();
    expect(() => selectPages(pages, 2, 1)).toThrow();
  });
  it("never delivers an oversized or unreadable PDF range", () => {
    for (const pages of [["x".repeat(128000)], [""]]) {
      const result = selectPages(pages);
      expect(result.text).toBe("");
      expect(() =>
        attachmentPayload([
          {
            result,
            confirmed: true,
            name: "a.pdf",
            id: "a",
            extension: "pdf",
            size: 20,
          },
        ]),
      ).toThrow();
    }
  });
  it("rejects excessive page counts before reading and honors cancellation", async () => {
    const doc = { numPages: 301 } as Parameters<typeof readPdfPages>[0];
    await expect(
      readPdfPages(doc, new AbortController().signal),
    ).rejects.toMatchObject({ kind: "pdfPages", actual: 301 });
    await expect(
      readPdfPages({ ...doc, numPages: 1 } as typeof doc, AbortSignal.abort()),
    ).rejects.toMatchObject({ name: "AbortError" });
  });
  it("reads Word text runs and preserves paragraph numbers", () => {
    const file = pack({
      "word/document.xml":
        "<w:body><w:p/><w:p><w:t>A &amp; </w:t><w:t>B</w:t></w:p></w:body>",
    });
    expect(extractOffice(file, "docx")).toEqual({
      text: "Paragraph 2: A & B",
      warnings: [],
    });
  });
  it("counts Office text in Unicode code points and reports the actual limit crossing", () => {
    const read = (count: number, suffix = "") => {
      const body = "😀".repeat(count - "Paragraph 1: ".length);
      return extractOffice(
        zipSync(
          {
            "word/document.xml": new Uint8Array(
              strToU8("<body><p><t>" + body + suffix + "</t></p></body>"),
            ),
          },
          { level: 0 },
        ),
        "docx",
      );
    };
    expect(Array.from(read(MAX_CHARACTERS).text)).toHaveLength(MAX_CHARACTERS);
    expect(read(MAX_CHARACTERS, "  ").text).toEqual(read(MAX_CHARACTERS).text);
    expect(() => read(MAX_CHARACTERS, "  </t></p><p><t>x")).toThrow(
      expect.objectContaining({
        actual: MAX_CHARACTERS + 2 + 1 + "Paragraph 2: x".length,
      }),
    );
    expect(() => read(MAX_CHARACTERS + 1)).toThrow(
      expect.objectContaining({ actual: MAX_CHARACTERS + 1 }),
    );
    expect(() => read(MAX_CHARACTERS + 1)).toThrow(TextLimit);
  });
  it("rejects unsafe archives and XML declarations", () => {
    for (const file of [
      pack({ "../foo": "bad" }),
      pack({ "word/document.xml": "<!DOCTYPE x><p><t>data</t></p>" }),
      new Uint8Array([0]),
    ])
      expect(() => extractOffice(file, "docx")).toThrow();
  });
  it("uses the presentation relationship order rather than slide part names", () => {
    const file = pack({
      "ppt/presentation.xml": '<p:sldIdLst><p:sldId r:id="r2"/></p:sldIdLst>',
      "ppt/_rels/presentation.xml.rels":
        '<Relationship Id="r2" Target="slides/slide7.xml"/>',
      "ppt/slides/slide7.xml": "<a:p><a:t>Seven</a:t></a:p>",
    });
    expect(extractOffice(file, "pptx").text).toBe("Slide 1: Seven");
  });
  it("marks cached and missing formula results and requires partial delivery consent", () => {
    const file = pack({
      "xl/workbook.xml": '<sheet name="Audit" r:id="s"/>',
      "xl/_rels/workbook.xml.rels":
        '<Relationship Id="s" Target="/xl/worksheets/sheet3.xml"/>',
      "xl/sharedStrings.xml": "<si><t>hello</t></si>",
      "xl/worksheets/sheet3.xml":
        '<sheet><c r="A1" t="s"><v>0</v></c><c r="B1"><f>1+2</f><v>3</v></c><c r="C2"><f>1+3</f></c><mergeCell ref="A1:A2"/></sheet>',
    });
    const result = extractOffice(file, "xlsx");
    expect(result.text).toContain("Audit!A1: hello");
    expect(result.text).toContain("Audit!B1: [cached; possibly stale] 3");
    expect(result.text).toContain("Audit!C2: [no cached value]");
    expect(result.text).toContain("Audit!A1:A2");
    const item = {
      result,
      name: "test.xlsx",
      id: "1",
      size: file.length,
      extension: "xlsx",
    };
    expect(() => attachmentPayload([item])).toThrow();
    expect(attachmentPayload([{ ...item, confirmed: true }])).toContain(
      "Audit!A1",
    );
  });
});

describe("PDF delivery modes", () => {
  const agent = { "space.ora/promptImage": true };
  const vision = visionTarget(testedProvider, "A", agent, {
    inputModalities: ["text", "image"],
  });
  const text = visionTarget(testedProvider, "B", agent, {
    input_modalities: ["text"],
  });
  const item = {
    name: "report.pdf",
    id: "one",
    extension: "pdf",
    size: 8,
    result: selectPages(["page one", "page two"]),
  };
  const pictures = [{ page: 2, data: "omittedbytes", size: 8 }];
  it("uses both the active model and the connection, never the name alone", () => {
    expect(resolvedMode(item, vision)).toBe("mixed");
    expect(resolvedMode(item, text)).toBe("text");
    expect(visionTarget(testedProvider, "A", agent, undefined).support).toBe(
      "unknown",
    );
    expect(
      visionTarget(
        "agent",
        "A",
        { "space.ora/promptImage": false },
        { supportsVision: true },
      ).support,
    ).toBe("no");
    expect(resolvedMode({ ...item, mode: "text" }, vision)).toBe("text");
  });
  it("blocks PDF text with missing glyphs in explicit and automatic modes", () => {
    const result = selectPages(["paper �"]);
    for (const mode of ["text", "auto"] as const) {
      const pdf = preparePdf({ ...item, mode, result }, text, [], 0);
      expect(pdf.confirmed).toBe(false);
      expect(() => attachmentPayload([pdf])).toThrow();
      pdf.confirmed = true;
      expect(attachmentPayload([pdf])).toContain("PDF p.1 (�)");
      const off = preparePdf({ ...pdf, confirmed: false }, text, [], 0);
      expect(() => attachmentPayload([off])).toThrow();
    }
  });
  it("requires approval for omitted candidate pages", () => {
    const mixed = preparePdf(item, vision, pictures, 0, [1]);
    expect(mixed.confirmed).toBe(false);
    expect(() => attachmentPayload([mixed])).toThrow();
    const accepted = preparePdf(
      { ...item, confirmed: true, approvedTarget: approvalKey(vision, [1]) },
      vision,
      pictures,
      0,
      [1],
    );
    expect(() => attachmentPayload([accepted])).not.toThrow();
    const off = preparePdf(
      { ...item, confirmed: false },
      vision,
      pictures,
      0,
      [1],
    );
    expect(off.confirmed).toBe(false);
    expect(() => attachmentPayload([off])).toThrow();
  });
  it("maps PDF page numbers after user images and requires approval for a new model", () => {
    const mixed = preparePdf(
      { ...item, confirmed: true, approvedTarget: vision.key },
      vision,
      pictures,
      3,
    );
    const data = attachmentPayload([mixed]);
    expect(data).toContain('"image":4,"page":2');
    expect(data).toContain("page one");
    expect(data).not.toContain("omittedbytes");
    const next = visionTarget(testedProvider, "C", agent, {
      supportsVision: true,
    });
    expect(() =>
      attachmentPayload([
        preparePdf(
          { ...item, confirmed: true, approvedTarget: vision.key },
          next,
          pictures,
          3,
          [1],
        ),
      ]),
    ).toThrow();
  });
  it("sends only page images in vision mode even for pages without text", () => {
    const prepared = preparePdf(
      {
        ...item,
        mode: "vision",
        confirmed: true,
        approvedTarget: vision.key,
        result: selectPages(["private", ""], 2, 2),
      },
      vision,
      pictures,
      0,
    );
    expect(attachmentPayload([prepared])).not.toContain("private");
    expect(attachmentPayload([prepared])).toContain('"image":1,"page":2');
  });
  it("sends complete documents without a checkbox and gates unknown image delivery", () => {
    for (const target of [vision, text]) {
      const doc = preparePdf(
        item,
        target,
        target === vision ? pictures : [],
        0,
      );
      expect(doc.result?.warnings).toEqual([]);
      expect(attachmentPayload([doc])).toContain("page one");
    }
    const other = visionTarget("other", "A", agent, { supportsVision: true });
    expect(resolvedMode(item, other)).toBe("text");
    expect(() =>
      attachmentPayload([
        preparePdf({ ...item, mode: "mixed" }, other, pictures, 0),
      ]),
    ).toThrow();
  });
  it("reports the offending image dimension and exact limit", () => {
    const mib = 1024 * 1024;
    for (const [count, bytes, size, kind, actual, limit] of [
      [0, 10 * mib, 1, "pageCount", 33, 32],
      [1, 10 * mib, 5 * mib + 1, "pageBytes", 5 * mib + 1, 5 * mib],
      [1, 20, 21, "totalBytes", 10 * mib + 1, 10 * mib],
    ] as const) {
      expect(() => checkPageBudget(item, 9, size, { count, bytes })).toThrow(
        expect.objectContaining({ kind, actual, limit, page: 9, id: item.id }),
      );
    }
    expect(() =>
      checkPageBudget(item, 8, 5 * mib, { count: 1, bytes: 5 * mib }),
    ).not.toThrow();
  });
  it("rejects over-budget PDF even with pictures and permits reviewed ranges", () => {
    const pages = ["x".repeat(65000), "y".repeat(65000)];
    expect(() =>
      attachmentPayload([
        preparePdf(
          { ...item, result: selectPages(pages) },
          vision,
          pictures,
          0,
        ),
      ]),
    ).toThrow(RangeError);
    for (const n of [1, 2]) {
      const part = { ...item, result: selectPages(pages, n, n) };
      expect(() =>
        attachmentPayload([preparePdf(part, text, [], 0)]),
      ).toThrow();
      expect(
        attachmentPayload([
          preparePdf(
            { ...part, confirmed: true, approvedTarget: text.key },
            text,
            [],
            0,
          ),
        ]),
      ).toContain("Page " + n);
    }
  });
  it("accepts the 104417-character paper and enforces a combined 128000-code-point budget", () => {
    expect(checkedText("x".repeat(104417))).toHaveLength(104417);
    const half = { ...item, result: selectPages(["x".repeat(64000)]) };
    expect(() => attachmentPayload([half, half])).toThrow(RangeError);
  });
});

it("keeps scan pages and prioritizes captioned figures without changing the selected text", () => {
  const pages = ["a", "b", "c", "d", "Figure 5: chart", ""];
  const candidates = [1, 2, 3, 4, 5, 6];
  expect(chooseFigures(candidates, pages)).toEqual([1, 2, 5, 6]);
  expect(chooseFigures(candidates, pages, true)).toEqual(candidates);
  expect(chooseFigures(candidates, Array(6).fill(""))).toEqual(candidates);
  const result = selectPages(pages);
  const target = visionTarget(
    testedProvider,
    "A",
    { "space.ora/promptImage": true },
    { supportsVision: true },
  );
  const prepared = preparePdf(
    {
      id: "a",
      name: "a.pdf",
      size: 1,
      extension: "pdf",
      result,
      confirmed: true,
      approvedTarget: target.key,
    },
    target,
    [{ page: 5, size: 50, data: "img" }],
    0,
    [1, 2, 3, 4],
  );
  expect(prepared.result?.text).toEqual(result.text);
  expect(prepared.result?.warnings).toContain("Images omitted: 1,2,3,4");
  expect(() => attachmentPayload([prepared])).toThrow();
});
