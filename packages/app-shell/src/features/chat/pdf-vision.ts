import type { Attachment } from "./attachment-content";

// Only this provider has completed the mixed-document smoke test so far.
export const testedProvider = "official/ora-space.codex";
export type VisionTarget = {
  key: string;
  agent?: string;
  support: "yes" | "no" | "unknown";
};
export const unknownTarget: VisionTarget = { key: "", support: "unknown" };
export function visionTarget(
  agent: string | null,
  model: string | undefined,
  session: Record<string, unknown> | null | undefined,
  metadata: Record<string, unknown> | null | undefined,
): VisionTarget {
  const transport = session?.["space.ora/promptImage"];
  const inputs = metadata?.inputModalities ?? metadata?.input_modalities;
  const vision = Array.isArray(inputs)
    ? inputs.includes("image")
    : metadata?.supportsVision;
  const support =
    transport === false || vision === false
      ? "no"
      : transport === true && vision === true && model && agent
        ? "yes"
        : "unknown";
  return {
    agent: agent ?? undefined,
    key: JSON.stringify([agent, model, support]),
    support,
  };
}
export type PageImage = { page: number; data: string; size: number };
export type RenderPlan = {
  id: string;
  source: File;
  pages: readonly string[];
  start: number;
  end: number;
  mode: "mixed" | "vision";
  allFigures?: boolean;
};
// Keep pages with no readable text; dropping them could silently omit the entire page.
export function chooseFigures(
  candidates: number[],
  pages: readonly string[],
  all = false,
) {
  if (all || candidates.length <= 4) return candidates;
  const rank = (n: number) =>
    !pages[n - 1]
      ? 3
      : /(?:figure|fig\.|图)\s*\d+\s*[:：.]/i.test(pages[n - 1])
        ? 2
        : pages[n - 1].includes("�")
          ? 1
          : 0;
  const sorted = [...candidates].sort((a, b) => rank(b) - rank(a));
  const keep = new Set(sorted.slice(0, 4));
  return candidates.filter((n) => keep.has(n) || !pages[n - 1]);
}
export function resolvedMode(item: Attachment, target: VisionTarget) {
  return !item.mode || item.mode === "auto"
    ? target.support === "yes" && target.agent === testedProvider
      ? "mixed"
      : "text"
    : item.mode;
}

// A restored full-image approval cannot authorize a newly reduced set.
export function approvalKey(target: VisionTarget, omitted: number[]) {
  return omitted.length ? JSON.stringify([target.key, omitted]) : target.key;
}

export function preparePdf(
  item: Attachment,
  target: VisionTarget,
  images: PageImage[],
  offset: number,
  omitted: number[] = [],
): Attachment {
  const result = item.result;
  if (!result?.pdf) return item;
  const mode = resolvedMode(item, target);
  const visualOnly = mode === "vision";
  const confirmed =
    item.confirmed === true &&
    item.approvedTarget === approvalKey(target, omitted);
  if (mode === "text") return { ...item, confirmed };
  const pdf = result.pdf;
  const imagePages = images.map((image, i) => ({
    image: offset + i + 1,
    page: image.page,
  }));
  const warnings = [...result.warnings];
  if (target.support !== "yes" || target.agent !== testedProvider)
    warnings.push("unverifiedVision");
  if (omitted.length) warnings.push("Images omitted: " + omitted.join(","));
  return {
    ...item,
    confirmed,
    result: {
      ...result,
      visualOnly,
      imagePages,
      text: visualOnly ? "" : result.text,
      pdf: visualOnly ? { ...pdf, selected: 0 } : pdf,
      warnings,
    },
  };
}

export class ImageLimit extends RangeError {
  constructor(
    readonly id: string,
    readonly page: number,
    readonly kind: "pageCount" | "pageBytes" | "totalBytes",
    readonly actual: number,
    readonly limit: number,
  ) {
    super(kind);
  }
}
export function checkPageBudget(
  plan: Pick<RenderPlan, "id">,
  page: number,
  bytes: number,
  remaining: { bytes: number; count: number },
) {
  const mib = 1024 * 1024;
  if (remaining.count <= 0)
    throw new ImageLimit(plan.id, page, "pageCount", 33 - remaining.count, 32);
  if (bytes > 5 * mib)
    throw new ImageLimit(plan.id, page, "pageBytes", bytes, 5 * mib);
  if (bytes > remaining.bytes)
    throw new ImageLimit(
      plan.id,
      page,
      "totalBytes",
      10 * mib - remaining.bytes + bytes,
      10 * mib,
    );
}
