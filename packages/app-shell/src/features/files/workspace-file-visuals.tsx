import {
  IconBrandGolang,
  IconBrandPython,
  IconBrandSvelte,
  IconBraces,
  IconFileCode,
  IconFileText,
  IconFileTypeCss,
  IconFileTypeHtml,
  IconFileTypeJs,
  IconFileTypeJsx,
  IconFileTypeRs,
  IconFileTypeSql,
  IconFileTypeSvg,
  IconFileTypeTs,
  IconFileTypeTsx,
  IconFileTypeVue,
  IconFileTypeXml,
  IconFolder,
  IconMarkdown,
  IconPhoto,
  IconSettings,
} from "@tabler/icons-react";
import { bundledLanguages } from "shiki/langs";
import type { BundledLanguage } from "shiki";

export interface WorkspaceFileVisual {
  Icon: typeof IconFileCode;
  iconClassName: string;
  language: BundledLanguage | "text";
  label: string;
}

const DEFAULT_VISUAL: WorkspaceFileVisual = {
  Icon: IconFileText,
  iconClassName: "text-muted-foreground",
  language: "text",
  label: "TEXT",
};

const CODE_VISUAL: WorkspaceFileVisual = {
  Icon: IconFileCode,
  iconClassName: "text-slate-500 dark:text-slate-400",
  language: "text",
  label: "CODE",
};

const VISUALS_BY_EXTENSION: Readonly<Record<string, WorkspaceFileVisual>> = {
  c: {
    Icon: IconFileCode,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "c",
    label: "C",
  },
  cc: {
    Icon: IconFileCode,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "cpp",
    label: "C++",
  },
  cpp: {
    Icon: IconFileCode,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "cpp",
    label: "C++",
  },
  css: {
    Icon: IconFileTypeCss,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "css",
    label: "CSS",
  },
  go: {
    Icon: IconBrandGolang,
    iconClassName: "text-cyan-600 dark:text-cyan-400",
    language: "go",
    label: "GO",
  },
  h: {
    Icon: IconFileCode,
    iconClassName: "text-violet-600 dark:text-violet-400",
    language: "c",
    label: "C",
  },
  hpp: {
    Icon: IconFileCode,
    iconClassName: "text-violet-600 dark:text-violet-400",
    language: "cpp",
    label: "C++",
  },
  html: {
    Icon: IconFileTypeHtml,
    iconClassName: "text-orange-600 dark:text-orange-400",
    language: "html",
    label: "HTML",
  },
  js: {
    Icon: IconFileTypeJs,
    iconClassName: "text-amber-600 dark:text-amber-400",
    language: "javascript",
    label: "JS",
  },
  json: {
    Icon: IconBraces,
    /* Brighter orange braces next to teal file ink. */
    iconClassName: "text-orange-400 dark:text-orange-300",
    language: "json",
    label: "JSON",
  },
  jsonc: {
    Icon: IconBraces,
    iconClassName: "text-orange-400 dark:text-orange-300",
    language: "jsonc",
    label: "JSONC",
  },
  jsx: {
    Icon: IconFileTypeJsx,
    iconClassName: "text-amber-600 dark:text-amber-400",
    language: "jsx",
    label: "JSX",
  },
  md: {
    Icon: IconMarkdown,
    iconClassName: "text-blue-400 dark:text-blue-300",
    language: "markdown",
    label: "MD",
  },
  mdx: {
    Icon: IconMarkdown,
    iconClassName: "text-blue-400 dark:text-blue-300",
    language: "mdx",
    label: "MDX",
  },
  mjs: {
    Icon: IconFileTypeJs,
    iconClassName: "text-amber-600 dark:text-amber-400",
    language: "javascript",
    label: "JS",
  },
  py: {
    Icon: IconBrandPython,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "python",
    label: "PY",
  },
  rs: {
    Icon: IconFileTypeRs,
    iconClassName: "text-orange-700 dark:text-orange-400",
    language: "rust",
    label: "RUST",
  },
  sass: {
    Icon: IconFileTypeCss,
    iconClassName: "text-pink-600 dark:text-pink-400",
    language: "sass",
    label: "SASS",
  },
  scss: {
    Icon: IconFileTypeCss,
    iconClassName: "text-pink-600 dark:text-pink-400",
    language: "scss",
    label: "SCSS",
  },
  sql: {
    Icon: IconFileTypeSql,
    iconClassName: "text-violet-600 dark:text-violet-400",
    language: "sql",
    label: "SQL",
  },
  svelte: {
    Icon: IconBrandSvelte,
    iconClassName: "text-orange-600 dark:text-orange-400",
    language: "svelte",
    label: "SVELTE",
  },
  svg: {
    Icon: IconFileTypeSvg,
    iconClassName: "text-emerald-600 dark:text-emerald-400",
    language: "xml",
    label: "SVG",
  },
  toml: {
    Icon: IconSettings,
    iconClassName: "text-slate-600 dark:text-slate-400",
    language: "toml",
    label: "TOML",
  },
  ts: {
    Icon: IconFileTypeTs,
    iconClassName: "text-blue-600 dark:text-blue-400",
    language: "typescript",
    label: "TS",
  },
  tsx: {
    Icon: IconFileTypeTsx,
    iconClassName: "text-cyan-600 dark:text-cyan-400",
    language: "tsx",
    label: "TSX",
  },
  vue: {
    Icon: IconFileTypeVue,
    iconClassName: "text-emerald-600 dark:text-emerald-400",
    language: "vue",
    label: "VUE",
  },
  xml: {
    Icon: IconFileTypeXml,
    iconClassName: "text-orange-600 dark:text-orange-400",
    language: "xml",
    label: "XML",
  },
  yaml: {
    Icon: IconSettings,
    iconClassName: "text-violet-600 dark:text-violet-400",
    language: "yaml",
    label: "YAML",
  },
  yml: {
    Icon: IconSettings,
    iconClassName: "text-violet-600 dark:text-violet-400",
    language: "yaml",
    label: "YAML",
  },
};

const IMAGE_EXTENSIONS = new Set([
  "avif",
  "bmp",
  "gif",
  "ico",
  "jpeg",
  "jpg",
  "png",
  "webp",
]);
const CODE_FILENAMES = new Map<string, WorkspaceFileVisual>([
  [
    "dockerfile",
    {
      Icon: IconFileCode,
      iconClassName: "text-cyan-600 dark:text-cyan-400",
      language: "docker",
      label: "DOCKER",
    },
  ],
  [
    "makefile",
    {
      Icon: IconFileCode,
      iconClassName: "text-violet-600 dark:text-violet-400",
      language: "make",
      label: "MAKE",
    },
  ],
]);

// Only file suffixes that aren't themselves Shiki ids or aliases.
const extensionAliases = new Map<string, BundledLanguage>([
  ["cxx", "cpp"],
  ["hxx", "cpp"],
  ["m", "objective-c"],
  ["mm", "objective-cpp"],
  ["pl", "perl"],
  ["ex", "elixir"],
  ["exs", "elixir"],
  ["sol", "solidity"],
  ["psm1", "powershell"],
  ["psd1", "powershell"],
  ["fsx", "fsharp"],
  ["hrl", "erlang"],
  ["gradle", "groovy"],
  ["htm", "html"],
  ["xaml", "xml"],
  ["csproj", "xml"],
  ["fsproj", "xml"],
  ["vbproj", "xml"],
  ["nuspec", "xml"],
  ["env", "dotenv"],
]);

function isBundledLanguage(id: string): id is BundledLanguage {
  return Object.hasOwn(bundledLanguages, id);
}

/** Returns the shared icon, color, label, and Shiki language for a workspace path. */
// eslint-disable-next-line react-refresh/only-export-components
export function workspaceFileVisual(path: string): WorkspaceFileVisual {
  const filename = path.split(/[\\/]/).at(-1)?.toLowerCase() ?? "";
  const namedVisual = CODE_FILENAMES.get(filename);
  if (namedVisual !== undefined) return namedVisual;

  if (filename === "cargo.lock") return VISUALS_BY_EXTENSION.toml;
  const extension = filename.includes(".")
    ? (filename.split(".").at(-1) ?? "")
    : "";
  if (IMAGE_EXTENSIONS.has(extension)) {
    return {
      Icon: IconPhoto,
      iconClassName: "text-emerald-600 dark:text-emerald-400",
      language: "text",
      label: extension.toUpperCase(),
    };
  }
  if (extension === "") return DEFAULT_VISUAL;
  if (["markdown", "mdown", "mkd", "mkdn", "mdwn"].includes(extension))
    return VISUALS_BY_EXTENSION.md;
  if (Object.hasOwn(VISUALS_BY_EXTENSION, extension))
    return VISUALS_BY_EXTENSION[extension];
  const language = extensionAliases.get(extension) ?? extension;
  if (isBundledLanguage(language))
    return { ...CODE_VISUAL, language, label: extension.toUpperCase() };
  return filename.startsWith(".env.")
    ? { ...CODE_VISUAL, language: "dotenv", label: "ENV" }
    : CODE_VISUAL;
}

/** Renders the compact file-type glyph used by explorer and search rows. */
export function WorkspaceFileIcon({
  path,
  kind = "file",
  className = "size-4",
}: {
  path: string;
  kind?: "file" | "directory";
  className?: string;
}) {
  if (kind === "directory") {
    return (
      <IconFolder
        aria-hidden="true"
        className={`${className} shrink-0 text-amber-600 dark:text-amber-400`}
      />
    );
  }
  const visual = workspaceFileVisual(path);
  return (
    <visual.Icon
      aria-hidden="true"
      className={`${className} shrink-0 ${visual.iconClassName}`}
    />
  );
}
