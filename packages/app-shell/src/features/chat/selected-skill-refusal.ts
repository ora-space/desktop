import { RemoteContractError } from "@ora/contracts";

/** Reports whether a send was refused before reaching the agent because of a picked Skill. */
export function isSelectedSkillRefusal(error: unknown): boolean {
  return (
    error instanceof RemoteContractError &&
    error.code === "selected_skill_unavailable"
  );
}
