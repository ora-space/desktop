import { describe, expect, it } from "vitest";
import { workspaceFileVisual } from "./workspace-file-visuals";

describe("workspaceFileVisual", () => {
  it.each([
    ["src/main.rs", "rust", "RUST"],
    ["web/App.tsx", "tsx", "TSX"],
    ["Cargo.lock", "toml", "TOML"],
    ["assets/logo.png", "text", "PNG"],
    ["Dockerfile", "docker", "DOCKER"],
    ["Makefile", "make", "MAKE"],
    ["docs\\README.MARKDOWN", "markdown", "MD"],
    ["readme.mdown", "markdown", "MD"],
    ["notes.mdx", "mdx", "MDX"],
    [".env.md", "markdown", "MD"],
    [".env.yaml", "yaml", "YAML"],
    [".env.kt", "kt", "KT"],
    [".env.local", "dotenv", "ENV"],
    ["test.CXX", "cpp", "CXX"],
    ["app.exs", "elixir", "EXS"],
    ["app.pl", "perl", "PL"],
    ["App.mm", "objective-cpp", "MM"],
    ["index.cjs", "cjs", "CJS"],
    ["main.kt", "kt", "KT"],
    ["build.ps1", "ps1", "PS1"],
    ["file.constructor", "text", "CODE"],
    ["file.__proto__", "text", "CODE"],
    ["file.unknown-suffix", "text", "CODE"],
    ["LICENSE", "text", "TEXT"],
  ])("maps %s to a consistent language and label", (path, language, label) => {
    const visual = workspaceFileVisual(path);
    expect({ language: visual.language, label: visual.label }).toEqual({
      language,
      label,
    });
  });
});
