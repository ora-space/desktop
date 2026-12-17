import type { Node as PmNode } from "@tiptap/pm/model";
import { documentPlainText, typedPromptToken } from "./composer-plain-text.ts";

/** What a message that mentions picked Skills sends beside the text its author sees. */
export interface SkillPicks {
  /** One entry per mention, in document order. */
  skills: { skillId: string; name: string }[];
  /**
   * The trimmed message with every picked mention written as `[skill 1: name]`, numbered as in
   * `skills`.
   *
   * The backend lists the paths under the same markers, so a pick cannot be confused with a typed
   * `$name`, an ordinary word, or a namesake. The `$` has to go because Codex expands `$name` from
   * its own Skill folders first and then follows that namesake, whatever the rest of the prompt says.
   */
  agentText: string;
}

/**
 * Reads the Skills picked in a composer document, or `undefined` when it has none.
 *
 * A mention rebuilt from plain text has no identity and keeps its `$`: nothing says which of
 * several namesakes its author meant.
 */
export function documentSkillPicks(doc: PmNode): SkillPicks | undefined {
  const skills: SkillPicks["skills"] = [];
  const agentText = documentPlainText(doc, (token) => {
    if (!isPickedSkill(token)) return typedPromptToken(token);
    const name = String(token.attrs.name);
    skills.push({ skillId: String(token.attrs.skillId), name });
    // The backend looks for this exact form (`selected_skills.rs`).
    return `[skill ${skills.length}: ${name}]`;
  });
  return skills.length === 0
    ? undefined
    : { skills, agentText: agentText.trim() };
}

/** Reports whether a prompt token is a Skill mention that carries a catalog identity. */
function isPickedSkill(token: PmNode): boolean {
  return token.attrs.kind === "skill" && Boolean(token.attrs.skillId);
}
