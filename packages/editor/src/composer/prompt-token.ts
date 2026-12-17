import { Node, mergeAttributes } from "@tiptap/core";

export type PromptTokenKind = "skill" | "command" | "role" | "variable";

declare module "@tiptap/core" {
  interface Commands<ReturnType> {
    promptToken: {
      /** Inserts a skill, slash-command, or role mention at the caret. */
      setPromptToken: (
        kind: PromptTokenKind,
        name: string,
        label?: string,
        /** Opaque JSON payload a caller's NodeView can use to enrich rendering. */
        meta?: string,
      ) => ReturnType;
      /** Inserts a mention of one exact Skill, kept apart from its namesakes by `id`. */
      setSkillToken: (skill: { id: string; name: string }) => ReturnType;
    };
  }
}

function tokenText(kind: PromptTokenKind, name: string): string {
  if (kind === "variable") return `{{#${name}#}}`;
  if (kind === "command") return `/${name}`;
  if (kind === "role") return `@${name}`;
  return `$${name}`;
}

/**
 * Inline mention for `$skill` / `/command` / `@role`. Atom so the token deletes
 * as one unit. Color comes from soft mint wash + forest ink in app-shell CSS
 * (Cursor-style), not `--primary` (Ora primary is grayscale).
 */
export const PromptToken = Node.create({
  name: "promptToken",
  group: "inline",
  inline: true,
  atom: true,
  selectable: true,

  addAttributes() {
    return {
      kind: { default: "skill" },
      name: { default: "" },
      label: { default: "" },
      meta: { default: "", rendered: false },
      // Catalog identity of a picked Skill, empty when only the name is known. The text form
      // cannot carry it, so it is rendered to survive a copy between composers.
      skillId: {
        default: "",
        parseHTML: (element) => element.getAttribute("data-skill-id") ?? "",
        renderHTML: (attributes) =>
          attributes.skillId === ""
            ? {}
            : { "data-skill-id": String(attributes.skillId) },
      },
    };
  },

  parseHTML() {
    return [{ tag: "span[data-prompt-token]" }];
  },

  renderHTML({ node, HTMLAttributes }) {
    const kind = node.attrs.kind as PromptTokenKind;
    const name = String(node.attrs.name);
    const label = String(node.attrs.label);
    return [
      "span",
      mergeAttributes(HTMLAttributes, {
        "data-prompt-token": kind,
        class: "composer-mention",
        contenteditable: "false",
      }),
      kind === "variable" && label !== "" ? label : tokenText(kind, name),
    ];
  },

  renderText({ node }) {
    return tokenText(
      node.attrs.kind as PromptTokenKind,
      String(node.attrs.name),
    );
  },

  addCommands() {
    return {
      setPromptToken:
        (kind, name, label = "", meta = "") =>
        ({ commands }) => {
          const chip = {
            type: this.name,
            attrs: { kind, name, label, meta },
          };
          return commands.insertContent([chip, { type: "text", text: " " }]);
        },
      setSkillToken:
        ({ id, name }) =>
        ({ commands }) => {
          const chip = {
            type: this.name,
            attrs: { kind: "skill", name, skillId: id },
          };
          return commands.insertContent([chip, { type: "text", text: " " }]);
        },
    };
  },
});
