import { fileURLToPath } from "node:url";
import { copyFile, mkdir } from "node:fs/promises";
import path from "node:path";
import process from "node:process";
import { hostTargetTriple, runCommand } from "./build-reaper.ts";

/** The servers Ora can prepare. Static programs need nothing the server may lack. */
export const SERVER_TARGETS = [
  "x86_64-unknown-linux-musl",
  "aarch64-unknown-linux-musl",
];

export interface SshProgramsOptions {
  root?: string;
  args?: string[];
  environment?: NodeJS.ProcessEnv;
  run?: (
    command: string,
    args: string[],
    environment: NodeJS.ProcessEnv,
  ) => Promise<void>;
  hostTarget?: () => Promise<string>;
}

/**
 * Builds the programs Desktop carries inside itself for SSH connections: the one `ssh` starts to
 * ask for a password, and the one Ora uploads to servers. Desktop's build script embeds them.
 */
export async function buildSshPrograms(
  options: SshProgramsOptions = {},
): Promise<void> {
  const root = options.root ?? fileURLToPath(new URL("..", import.meta.url));
  const environment = options.environment ?? process.env;
  const release = (options.args ?? Deno.args).includes("--release");
  const run =
    options.run ??
    ((command, args, env) => runCommand(command, args, root, env));
  const configuredTarget =
    environment.TARGET_TRIPLE ??
    environment.TAURI_ENV_TARGET_TRIPLE ??
    environment.RUST_TARGET;
  const target =
    configuredTarget ??
    (await (
      options.hostTarget ?? (() => hostTargetTriple(root, environment))
    )());
  const suffix = target.includes("windows") ? ".exe" : "";
  const targetDirectory = path.resolve(
    root,
    environment.CARGO_TARGET_DIR ?? "target",
  );
  const binaries = path.join(root, "apps", "desktop", "src-tauri", "binaries");
  await mkdir(binaries, { recursive: true });

  await run(
    "cargo",
    [
      "build",
      "--package",
      "ora-remote",
      "--bin",
      "ora-askpass",
      ...(release ? ["--release"] : []),
      ...(configuredTarget ? ["--target", configuredTarget] : []),
    ],
    environment,
  );
  await copyFile(
    path.join(
      targetDirectory,
      ...(configuredTarget ? [configuredTarget] : []),
      release ? "release" : "debug",
      `ora-askpass${suffix}`,
    ),
    path.join(binaries, `ora-askpass-${target}${suffix}`),
  );

  await run("rustup", ["target", "add", ...SERVER_TARGETS], environment);
  // The linker that comes with Rust, so no cross toolchain is needed on any system.
  const linkers = Object.fromEntries(
    SERVER_TARGETS.map((server) => [
      `CARGO_TARGET_${server.toUpperCase().replaceAll("-", "_")}_LINKER`,
      "rust-lld",
    ]),
  );
  // Always a release build: it is uploaded, and debug builds contain fault points for tests.
  await run(
    "cargo",
    [
      "build",
      "--package",
      "ora-remote-helper",
      "--release",
      ...SERVER_TARGETS.flatMap((server) => ["--target", server]),
    ],
    { ...environment, ...linkers },
  );
  for (const server of SERVER_TARGETS) {
    await copyFile(
      path.join(targetDirectory, server, "release", "ora-remote-helper"),
      path.join(binaries, `ora-remote-helper-${server}`),
    );
  }
  console.log(`Installed the SSH programs in ${binaries}`);
}
if (import.meta.main) await buildSshPrograms();
