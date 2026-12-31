import assert from "node:assert/strict";
import path from "node:path";
import { buildSshPrograms } from "./build-ssh-programs.ts";
import { withTempDirectory } from "./test-support.ts";

/** Runs the script with a Cargo that only creates the files a build would. */
async function build(
  root: string,
  args: string[],
  environment: Record<string, string>,
  outputs: string[][],
) {
  const calls: Array<{ command: string; args: string[]; linker?: string }> = [];
  await buildSshPrograms({
    root,
    args,
    environment,
    hostTarget: () => Promise.resolve("x86_64-unknown-linux-gnu"),
    run: async (command, args, env) => {
      calls.push({
        command,
        args,
        linker: env.CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER,
      });
      for (const output of outputs) {
        const file = path.join(root, ...output);
        await Deno.mkdir(path.dirname(file), { recursive: true });
        await Deno.writeTextFile(file, output.join("/"));
      }
    },
  });
  const binaries = path.join(root, "apps", "desktop", "src-tauri", "binaries");
  const installed: Record<string, string> = {};
  for await (const entry of Deno.readDir(binaries)) {
    installed[entry.name] = await Deno.readTextFile(
      path.join(binaries, entry.name),
    );
  }
  return { calls, installed };
}

const helper = (target: string) => ["target", target, "release"];
const HELPERS = [
  [...helper("x86_64-unknown-linux-musl"), "ora-remote-helper"],
  [...helper("aarch64-unknown-linux-musl"), "ora-remote-helper"],
];

Deno.test("builds the server program for both architectures", () =>
  withTempDirectory(async (root) => {
    const { calls, installed } = await build(root, [], {}, [
      ["target", "debug", "ora-askpass"],
      ...HELPERS,
    ]);
    assert.deepEqual(calls, [
      {
        command: "cargo",
        args: ["build", "--package", "ora-remote", "--bin", "ora-askpass"],
        linker: undefined,
      },
      {
        command: "rustup",
        args: [
          "target",
          "add",
          "x86_64-unknown-linux-musl",
          "aarch64-unknown-linux-musl",
        ],
        linker: undefined,
      },
      {
        command: "cargo",
        args: [
          "build",
          "--package",
          "ora-remote-helper",
          "--release",
          "--target",
          "x86_64-unknown-linux-musl",
          "--target",
          "aarch64-unknown-linux-musl",
        ],
        linker: "rust-lld",
      },
    ]);
    assert.deepEqual(installed, {
      "ora-askpass-x86_64-unknown-linux-gnu": "target/debug/ora-askpass",
      "ora-remote-helper-x86_64-unknown-linux-musl": HELPERS[0].join("/"),
      "ora-remote-helper-aarch64-unknown-linux-musl": HELPERS[1].join("/"),
    });
  }),
);

Deno.test("builds the askpass program for the packaged system", () =>
  withTempDirectory(async (root) => {
    const windows = "x86_64-pc-windows-msvc";
    const { installed } = await build(
      root,
      ["--release"],
      { TARGET_TRIPLE: windows },
      [["target", windows, "release", "ora-askpass.exe"], ...HELPERS],
    );
    assert.equal(
      installed[`ora-askpass-${windows}.exe`],
      `target/${windows}/release/ora-askpass.exe`,
    );
  }),
);
