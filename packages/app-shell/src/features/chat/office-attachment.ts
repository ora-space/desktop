import { Unzip, UnzipInflate } from "fflate";
import { SaxesParser } from "saxes";
import {
  checkedText,
  MAX_CHARACTERS,
  TextLimit,
  type Extracted,
} from "./attachment-content";

function invalid(): never {
  throw new Error("Invalid or unsupported Office package");
}

/** Inflate only text-bearing parts in bounded chunks. Never extract paths to disk. */
function unpack(input: Uint8Array) {
  const parts = new Map<string, string>();
  const names = new Set<string>();
  let remaining = 24 * 1024 * 1024;
  const archive = new Unzip((file) => {
    const path = file.name;
    if (
      names.has(path) ||
      path.startsWith("/") ||
      path.includes("\\") ||
      path.split("/").includes("..") ||
      /vbaProject\.bin$/i.test(path)
    )
      invalid();
    names.add(path);
    if (names.size > 2048) throw new RangeError();
    if (
      !/^(word\/document|ppt\/(presentation|slides\/slide\d+)|xl\/(workbook|sharedStrings|worksheets\/sheet\d+))\.xml$|^(ppt\/_rels\/presentation|xl\/_rels\/workbook)\.xml\.rels$/.test(
        path,
      )
    )
      return;
    const decoder = new TextDecoder("utf-8", { fatal: true });
    let xml = "";
    file.ondata = (error, chunk, final) => {
      if (error) throw error;
      remaining -= chunk.length;
      if (remaining < 0) throw new RangeError();
      xml += decoder.decode(chunk, { stream: !final });
      if (final) parts.set(path, xml);
    };
    file.start();
  });
  archive.register(UnzipInflate);
  for (let offset = 0; offset < input.length; offset += 4096)
    archive.push(
      input.subarray(offset, offset + 4096),
      offset + 4096 >= input.length,
    );
  return parts;
}

function parse(
  xml: string | undefined,
  open: (name: string, a: Record<string, string>) => void,
  close?: (name: string) => void,
  text?: (value: string) => void,
) {
  if (!xml) return invalid();
  const parser = new SaxesParser();
  let depth = 0;
  parser.on("doctype", invalid);
  parser.on("opentag", (tag) => {
    if (++depth > 100) throw new RangeError();
    open(tag.name.split(":").pop()!, tag.attributes);
  });
  parser.on("closetag", (tag) => {
    depth--;
    close?.(tag.name.split(":").pop()!);
  });
  if (text) {
    parser.on("text", text);
    parser.on("cdata", text);
  }
  parser.write(xml).close();
}

/** Presentation order and worksheet names come from relationships, not ZIP ordering. */
function ordered(parts: Map<string, string>, slides: boolean) {
  const root = slides ? "ppt" : "xl",
    base = slides ? "presentation" : "workbook";
  const targets = new Map<string, string>();
  parse(parts.get(root + "/_rels/" + base + ".xml.rels"), (tag, a) => {
    if (tag === "Relationship" && a.TargetMode !== "External" && a.Target)
      targets.set(
        a.Id,
        a.Target.startsWith("/") ? a.Target.slice(1) : root + "/" + a.Target,
      );
  });
  const result: { name: string; xml: string }[] = [];
  parse(parts.get(root + "/" + base + ".xml"), (tag, a) => {
    if (tag !== (slides ? "sldId" : "sheet")) return;
    const path = targets.get(a["r:id"]);
    if (
      !path ||
      !(
        slides
          ? /^ppt\/slides\/slide\d+\.xml$/
          : /^xl\/worksheets\/sheet\d+\.xml$/
      ).test(path)
    )
      invalid();
    result.push({
      name: slides ? String(result.length + 1) : a.name,
      xml: parts.get(path) ?? invalid(),
    });
  });
  return result;
}

export function extractOffice(bytes: Uint8Array, ext: string): Extracted {
  const parts = unpack(bytes);
  const warnings = new Set<string>();
  let output = "";
  let count = 0;
  const line = (value: string) => {
    const trimmed = value.trimEnd();
    const actual = count + (output ? 1 : 0) + Array.from(trimmed).length;
    if (actual > MAX_CHARACTERS) throw new TextLimit(actual);
    // Only the final line loses trailing whitespace in the delivered text.
    count = actual + (value.length - trimmed.length);
    output += (output ? "\n" : "") + value;
  };
  if (ext === "xlsx") {
    const strings: string[] = [];
    let value = "",
      reading = false;
    if (parts.has("xl/sharedStrings.xml"))
      parse(
        parts.get("xl/sharedStrings.xml"),
        (tag) => {
          if (tag === "si") value = "";
          if (tag === "t") reading = true;
        },
        (tag) => {
          if (tag === "t") reading = false;
          if (tag === "si") strings.push(value);
        },
        (t) => {
          if (reading) value += t;
        },
      );
    for (const sheet of ordered(parts, false)) {
      let ref = "",
        type = "",
        formula = false;
      parse(
        sheet.xml,
        (tag, a) => {
          if (tag === "c") {
            ref = a.r;
            type = a.t;
            formula = false;
            value = "";
          }
          if (tag === "f") formula = true;
          if (tag === "v" || tag === "t") reading = true;
          if (tag === "mergeCell")
            line(sheet.name + "!" + a.ref + " (merged; value at top left)");
        },
        (tag) => {
          if (tag === "v" || tag === "t") reading = false;
          if (tag !== "c" || (!value && !formula)) return;
          if (!ref) invalid();
          const label = sheet.name + "!" + ref;
          if (formula) warnings.add(value ? "cached" : "missing");
          const cell =
            type === "s" ? (strings[Number(value)] ?? invalid()) : value;
          line(
            label +
              ": " +
              (formula
                ? cell
                  ? "[cached; possibly stale] " + cell
                  : "[no cached value]"
                : cell),
          );
        },
        (t) => {
          if (reading) value += t;
        },
      );
    }
  } else {
    const slides = ext === "pptx";
    const sections = slides
      ? ordered(parts, true)
      : [{ name: "", xml: parts.get("word/document.xml") ?? invalid() }];
    for (const section of sections) {
      let reading = false,
        paragraph = 0,
        body = "",
        hasText = false;
      parse(
        section.xml,
        (tag) => {
          if (tag === "p") paragraph++;
          if (tag === "t") reading = true;
          if (tag === "tab") body += "\t";
          if (tag === "br") body += "\n";
          if (tag === "drawing" || tag === "pic" || tag === "graphicFrame")
            warnings.add("visual");
        },
        (tag) => {
          if (tag === "t") reading = false;
          if (tag === "p") {
            if (body.trim()) {
              line(
                (slides ? "Slide " + section.name : "Paragraph " + paragraph) +
                  ": " +
                  body,
              );
              hasText = true;
            }
            body = "";
          }
        },
        (t) => {
          if (reading) body += t;
        },
      );
      if (slides && !hasText) warnings.add("Slide " + section.name);
    }
  }
  return { text: checkedText(output.trimEnd()), warnings: [...warnings] };
}
