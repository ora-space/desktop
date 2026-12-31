/** Opening width of the companion inspector rail. */
export const DEFAULT_INSPECTOR_WIDTH = 320;
/** Narrowest settled inspector width; below it a resize collapses the rail. */
export const MIN_INSPECTOR_WIDTH = 240;
/** Widest the inspector rail may grow. */
export const MAX_INSPECTOR_WIDTH = 480;

/**
 * Narrowest stage column the theater keeps for the act card: the stage's p-6
 * gutter (48px) plus the 320px card floor that still reads as a paragraph
 * instead of one character per line. The inspector only takes room above it.
 */
export const MIN_STAGE_WIDTH = 368;

/**
 * Fits the companion inspector into the room left beside the stage floor.
 * A stage width of 0 means the host has not been measured yet (tests), so the
 * preferred width passes through unchanged. When less than the inspector's own
 * minimum remains, the rail yields entirely instead of squeezing the stage.
 */
export function fitInspectorWidth(
  preferred: number,
  stageWidth: number,
): number {
  const bounded = Math.max(0, Math.min(MAX_INSPECTOR_WIDTH, preferred));
  if (stageWidth <= 0) return bounded;
  const room = stageWidth - MIN_STAGE_WIDTH;
  if (room < MIN_INSPECTOR_WIDTH) return 0;
  return Math.min(bounded, room);
}
