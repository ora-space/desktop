/** Presentation metadata is independent of executable node data and container IDs. */
export const stageColors = {
  blue: "#3478d4",
  orange: "#dc7823",
  teal: "#0d9488",
  violet: "#8955cc",
  rose: "#e34972",
  lime: "#78a52a",
  cyan: "#089dbd",
  amber: "#d49a10",
  indigo: "#5964d8",
  emerald: "#16a36e",
  fuchsia: "#bd46b7",
  sky: "#409ecd",
  red: "#dc4949",
  green: "#409342",
  purple: "#a76adb",
  slate: "#728198",
};
export interface Stage {
  id: string;
  name: string;
  color: string;
}
export interface StageLayout {
  stages: Stage[];
  byNode: Record<string, string>;
}
export function stageColor(key: string) {
  return Object.hasOwn(stageColors, key)
    ? stageColors[key as keyof typeof stageColors]
    : stageColors.blue;
}
// Spread early defaults across hues without reordering the manual picker.
const automaticStageColors = [
  "blue",
  "orange",
  "emerald",
  "fuchsia",
  "slate",
  "red",
  "cyan",
  "lime",
  "purple",
  "amber",
  "violet",
  "teal",
  "indigo",
  "green",
  "rose",
  "sky",
] as const satisfies readonly (keyof typeof stageColors)[];

export function nextStageColor(stages: Stage[]) {
  const used = new Set(stages.map((s) => stageColor(s.color)));
  return automaticStageColors.find((k) => !used.has(stageColors[k])) ?? "blue";
}
function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}
/** Reserve the original keys, including assignments omitted by readStages. */
export function stageAssignmentKeys(raw: unknown): string[] {
  return record(raw) && record(raw.byNode) ? Object.keys(raw.byNode) : [];
}

/** Invalid foreign layouts stay in the source, never replace them with the empty projection. */
export function readStages(raw: unknown, nodes: readonly { id: string }[]) {
  const empty: StageLayout = { stages: [], byNode: {} };
  const invalid = (path: string) => ({
    layout: empty,
    invalid: true,
    warnings: [path],
  });
  if (raw === undefined)
    return { layout: empty, invalid: false, warnings: [] as string[] };
  if (!record(raw) || !Array.isArray(raw.stages) || !record(raw.byNode))
    return invalid("stageLayout");
  const ids = new Set<string>(),
    nodeIds = new Set(nodes.map((n) => n.id)),
    warnings: string[] = [];
  const stages: Stage[] = [];
  for (const [i, s] of raw.stages.entries()) {
    const path = "stageLayout.stages[" + i + "]";
    if (!record(s)) return invalid(path);
    if (typeof s.id !== "string" || !s.id.trim() || ids.has(s.id))
      return invalid(path + ".id");
    if (typeof s.name !== "string" || !s.name.trim())
      return invalid(path + ".name");
    if (typeof s.color !== "string") return invalid(path + ".color");
    if (!Object.hasOwn(stageColors, s.color)) warnings.push(path + ".color");
    ids.add(s.id);
    stages.push({ ...s, id: s.id, name: s.name, color: s.color });
  }
  const members: [string, string][] = [];
  for (const [id, stage] of Object.entries(raw.byNode)) {
    const path = "stageLayout.byNode." + id;
    if (typeof stage !== "string") return invalid(path);
    if (!nodeIds.has(id) || !ids.has(stage)) warnings.push(path);
    else members.push([id, stage]);
  }
  return {
    layout: { ...raw, stages, byNode: Object.fromEntries(members) },
    warnings,
    invalid: false,
  };
}
export function assignStage(
  layout: StageLayout,
  nodeIds: string[],
  stageId: string,
) {
  const members = new Map(Object.entries(layout.byNode));
  if (stageId && !layout.stages.some((s) => s.id === stageId)) return layout;
  for (const id of nodeIds)
    if (stageId) members.set(id, stageId);
    else members.delete(id);
  return { ...layout, byNode: Object.fromEntries(members) };
}
export function removeStage(layout: StageLayout, id: string) {
  const stages = layout.stages.filter((s) => s.id !== id);
  return stages.length
    ? {
        ...layout,
        stages,
        byNode: Object.fromEntries(
          Object.entries(layout.byNode).filter(([, stage]) => stage !== id),
        ),
      }
    : undefined;
}
export function copyStages(
  raw: unknown,
  source: unknown,
  nodes: readonly { id: string }[],
  idMap: Map<string, string>,
) {
  const current = readStages(raw, nodes);
  if (!raw || current.invalid) return raw;
  const copied = readStages(
    source,
    Array.from(idMap.keys(), (id) => ({ id })),
  );
  // Duplicate only valid assignments, retaining unrelated foreign references.
  const members = new Map(Object.entries((raw as StageLayout).byNode));
  const valid = new Set(current.layout.stages.map((s) => s.id));
  for (const [id, stage] of Object.entries(copied.layout.byNode)) {
    const target = idMap.get(id);
    if (target && valid.has(stage)) members.set(target, stage);
  }
  return { ...current.layout, byNode: Object.fromEntries(members) };
}
