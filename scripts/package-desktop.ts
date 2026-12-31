// Local equivalent of the `bundle` job in .github/workflows/desktop-build.yml.
//
// Both CI and local builds use this script. A developer's checkout is not
// disposable, so it snapshots every file it touches and restores it
// once `task build:desktop` finishes (success, failure, or interruption) unless
// --keep-config is passed.
//
// Usage:
//   deno run -A scripts/package-desktop.ts [--tag v0.1.0] [--signing-key <path-or-key>]
//     [--signing-key-password <password>] [--update-endpoint <url>]
//     [--first-install-sql <file>] [--keep-config]
//
// Signed updater artifacts are produced when a signing key is supplied, via
// --signing-key or the TAURI_SIGNING_PRIVATE_KEY environment variable it
// mirrors, exactly like the CI job.
//
// --update-endpoint and --first-install-sql build an internal distribution:
// the updater asks only that endpoint, and a new database runs the given SQL
// once. Both edits are restored afterwards like the version.
import { fileURLToPath } from "node:url";
import { readFile, writeFile } from "node:fs/promises";
import { spawn, type ChildProcess } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { replaceCargoPackageVersion } from "./package-desktop-version.ts";
import { checkToolchain } from "./check-toolchain.ts";
import { requireReleaseNotes } from "./release-notes.ts";
import {
  embedFirstInstallSql,
  parseUpdateEndpoint,
  replaceUpdateEndpoints,
} from "./package-desktop-distribution.ts";

export interface PackageOptions {
  root?: string;
  args?: string[];
  environment?: NodeJS.ProcessEnv;
  runBuild?: (environment: NodeJS.ProcessEnv) => Promise<void>;
}

/** Normalizes a release tag to the app version, or throws when it does not name one. */
function parseVersionTag(versionTag: string): string {
  const version = versionTag.replace(/^refs\/tags\//, "").replace(/^v/, "");
  if (
    !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(version)
  ) {
    throw new Error(`Invalid --tag version: ${versionTag}`);
  }
  return version;
}

/** Packages a checkout as a reversible transaction, including failed build and setup paths. */
export async function packageDesktop(
  options: PackageOptions = {},
): Promise<void> {
  const environment = { ...(options.environment ?? process.env) };
  const repositoryRoot =
    options.root ?? fileURLToPath(new URL("..", import.meta.url));
  const tauriConfigPath = path.join(
    repositoryRoot,
    "apps",
    "desktop",
    "src-tauri",
    "tauri.conf.json",
  );
  const desktopCargoPath = path.join(
    repositoryRoot,
    "apps",
    "desktop",
    "src-tauri",
    "Cargo.toml",
  );
  const desktopPackagePath = path.join(
    repositoryRoot,
    "apps",
    "desktop",
    "package.json",
  );
  const cargoLockPath = path.join(repositoryRoot, "Cargo.lock");
  const schemaSourcePath = path.join(
    repositoryRoot,
    "crates",
    "db",
    "src",
    "migration",
    "schema.rs",
  );

  const args = options.args ?? Deno.args;
  const keepConfig = args.includes("--keep-config");
  const tagIndex = args.indexOf("--tag");
  const tag = tagIndex !== -1 ? args[tagIndex + 1] : undefined;
  const signingKeyIndex = args.indexOf("--signing-key");
  const signingKey =
    signingKeyIndex !== -1 ? args[signingKeyIndex + 1] : undefined;
  const signingKeyPasswordIndex = args.indexOf("--signing-key-password");
  const signingKeyPassword =
    signingKeyPasswordIndex !== -1
      ? args[signingKeyPasswordIndex + 1]
      : undefined;
  const updateEndpointIndex = args.indexOf("--update-endpoint");
  const updateEndpointArgument =
    updateEndpointIndex !== -1 ? args[updateEndpointIndex + 1] : undefined;
  const firstInstallSqlIndex = args.indexOf("--first-install-sql");
  const firstInstallSqlPath =
    firstInstallSqlIndex !== -1 ? args[firstInstallSqlIndex + 1] : undefined;
  if (args.includes("--help") || args.includes("-h")) {
    console.log(
      "Usage: deno run -A scripts/package-desktop.ts [options]\n\n" +
        "Builds the Tauri desktop bundle(s) for the current platform, the same\n" +
        "way .github/workflows/desktop-build.yml does. Bundles land in\n" +
        "target/release/bundle/.\n\n" +
        "Options:\n" +
        "  --tag <v0.1.0>                 Set the app version for this build\n" +
        "                                 (tauri.conf.json, Cargo.toml, package.json).\n" +
        "                                 Defaults to the checked-in version.\n" +
        "                                 Requires committed release-notes/0.1.0.json.\n" +
        "  --signing-key <path-or-key>    Private key for signed updater artifacts.\n" +
        "                                 Accepts a path to a .key file or the key's\n" +
        "                                 raw contents. Must match the pubkey baked\n" +
        "                                 into tauri.conf.json. Same as setting\n" +
        "                                 TAURI_SIGNING_PRIVATE_KEY; the flag wins if\n" +
        "                                 both are set. Omit for an unsigned build.\n" +
        "  --signing-key-password <pass>  Password for an encrypted --signing-key.\n" +
        "                                 Same as TAURI_SIGNING_PRIVATE_KEY_PASSWORD;\n" +
        "                                 the flag wins if both are set.\n" +
        "  --update-endpoint <url>        Make the updater ask only this https URL\n" +
        "                                 (an internal update server) instead of the\n" +
        "                                 public GitHub manifest. The updater fills in\n" +
        "                                 {{target}}, {{arch}} and {{current_version}};\n" +
        "                                 Ora fills in {{install_id}}.\n" +
        "  --first-install-sql <file>     SQL that a newly created database runs once,\n" +
        "                                 embedded into crates/db for this build only.\n" +
        "  --keep-config                  Leave the working-copy edits (tauri.conf.json,\n" +
        "                                 Cargo.toml, package.json, Cargo.lock, and the\n" +
        "                                 schema source with first-install SQL) in place\n" +
        "                                 afterward instead of restoring them.\n" +
        "  --help, -h                     Show this message.",
    );
    return;
  }
  if (tagIndex !== -1 && !tag) {
    throw new Error("--tag requires a value, e.g. --tag v0.1.0");
  }
  if (signingKeyIndex !== -1 && !signingKey) {
    throw new Error(
      "--signing-key requires a value (a path or the key contents)",
    );
  }
  if (signingKeyPasswordIndex !== -1 && !signingKeyPassword) {
    throw new Error("--signing-key-password requires a value");
  }
  if (updateEndpointIndex !== -1 && !updateEndpointArgument) {
    throw new Error(
      "--update-endpoint requires a value, e.g. --update-endpoint https://ora.example.com/api/v2/desktop-updates/latest?…",
    );
  }
  if (firstInstallSqlIndex !== -1 && !firstInstallSqlPath) {
    throw new Error("--first-install-sql requires a value (a SQL file path)");
  }
  const updateEndpoint =
    updateEndpointArgument === undefined
      ? undefined
      : parseUpdateEndpoint(updateEndpointArgument);
  // Read before any file is touched, so a missing file cannot leave a half-edited checkout.
  const firstInstallSql =
    firstInstallSqlPath === undefined
      ? undefined
      : await readFile(path.resolve(firstInstallSqlPath), "utf8");
  if (firstInstallSql !== undefined && firstInstallSql.trim() === "") {
    throw new Error("--first-install-sql file is empty");
  }
  const version = tag === undefined ? undefined : parseVersionTag(tag);
  // Checked before any file is touched, so a version without notes cannot leave a package behind.
  if (version !== undefined) await requireReleaseNotes(repositoryRoot, version);
  if (signingKey) environment.TAURI_SIGNING_PRIVATE_KEY = signingKey;
  if (signingKeyPassword)
    environment.TAURI_SIGNING_PRIVATE_KEY_PASSWORD = signingKeyPassword;

  let activeChild: ChildProcess | undefined;
  let interruptedSignal: NodeJS.Signals | undefined;

  /** Runs one build step with its output attached to this process. */
  function run(
    command: string,
    commandArgs: string[],
    env: NodeJS.ProcessEnv = {},
  ): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      const child = spawn(command, commandArgs, {
        cwd: repositoryRoot,
        stdio: "inherit",
        env: { ...environment, ...env },
      });
      activeChild = child;
      child.once("error", (error) => {
        activeChild = undefined;
        reject(error);
      });
      child.once("exit", (code, signal) => {
        activeChild = undefined;
        if (code === 0) {
          resolve();
        } else {
          reject(
            new Error(
              `${command} exited with ${code ?? `signal ${signal ?? "unknown"}`}`,
            ),
          );
        }
      });
    });
  }

  /** Stops the active build so the outer cleanup can restore its snapshots. */
  function handleTerminationSignal(signal: NodeJS.Signals) {
    if (interruptedSignal) return;

    interruptedSignal = signal;
    console.error(`\nReceived ${signal}; stopping the build before cleanup.`);
    activeChild?.kill(signal);
  }

  const terminationHandlers = new Map(
    (["SIGINT", "SIGTERM"] as const).map((signal) => [
      signal,
      () => handleTerminationSignal(signal),
    ]),
  );
  for (const [signal, handler] of terminationHandlers) {
    process.on(signal, handler);
  }

  /** Prevents an interrupted setup phase from starting the expensive build. */
  function throwIfInterrupted() {
    if (interruptedSignal) {
      throw new Error(`Packaging interrupted by ${interruptedSignal}`);
    }
  }

  const originalFiles = new Map<string, string>();

  /** Reads a file's current contents so it can be restored later. */
  async function snapshot(filePath: string): Promise<void> {
    originalFiles.set(filePath, await readFile(filePath, "utf8"));
  }

  /** Restores every snapshotted file to its pre-build contents. */
  async function restoreSnapshots() {
    if (keepConfig) {
      console.log("--keep-config set; leaving working-copy edits in place.");
      return;
    }
    for (const [filePath, contents] of originalFiles) {
      await writeFile(filePath, contents);
    }
    const restored = [...originalFiles.keys()].map((filePath) =>
      path.relative(repositoryRoot, filePath),
    );
    console.log(`Restored ${restored.join(", ")}.`);
  }

  // Sets the desktop app version across tauri.conf.json, Cargo.toml, and
  // package.json, run in-process so we can snapshot the files it edits before
  // touching them.
  async function applyVersion(version: string): Promise<void> {
    const tauriConfig = JSON.parse(originalFiles.get(tauriConfigPath)!);
    tauriConfig.version = version;
    await writeFile(
      tauriConfigPath,
      `${JSON.stringify(tauriConfig, null, 2)}\n`,
    );

    const cargoManifest = originalFiles.get(desktopCargoPath)!;
    const updatedCargoManifest = replaceCargoPackageVersion(
      cargoManifest,
      version,
    );
    await writeFile(desktopCargoPath, updatedCargoManifest);

    const desktopPackage = JSON.parse(originalFiles.get(desktopPackagePath)!);
    desktopPackage.version = version;
    await writeFile(
      desktopPackagePath,
      `${JSON.stringify(desktopPackage, null, 2)}\n`,
    );

    console.log(`Set desktop version to ${version} from ${tag}.`);
  }

  // Mirrors the "Configure Tauri sidecars" and "Configure Tauri updater
  // artifacts" steps in desktop-build.yml.
  async function configureBundle() {
    const config = JSON.parse(await readFile(tauriConfigPath, "utf8"));
    config.bundle.externalBin = [
      "binaries/rg",
      "binaries/deno",
      "binaries/ora-reaper",
    ];
    const hasSigningKey = Boolean(
      environment.TAURI_SIGNING_PRIVATE_KEY?.trim(),
    );
    config.bundle.createUpdaterArtifacts = hasSigningKey;
    if (updateEndpoint !== undefined) {
      replaceUpdateEndpoints(config, updateEndpoint);
      console.log(`Set the updater endpoint to ${updateEndpoint}.`);
    }
    if (!hasSigningKey) {
      console.log(
        "TAURI_SIGNING_PRIVATE_KEY is not set; building without updater artifacts.",
      );
    }
    await writeFile(tauriConfigPath, `${JSON.stringify(config, null, 2)}\n`);
  }

  let buildError;
  try {
    await snapshot(tauriConfigPath);
    await snapshot(desktopCargoPath);
    await snapshot(desktopPackagePath);
    // Changing a workspace package version makes Cargo update this generated
    // entry during the build, so it belongs to the same temporary transaction.
    await snapshot(cargoLockPath);
    if (firstInstallSql !== undefined) await snapshot(schemaSourcePath);

    throwIfInterrupted();
    if (version) await applyVersion(version);
    await configureBundle();
    if (firstInstallSql !== undefined) {
      await writeFile(
        schemaSourcePath,
        embedFirstInstallSql(
          originalFiles.get(schemaSourcePath)!,
          firstInstallSql,
        ),
      );
      console.log("Embedded first-install SQL into the database catalog.");
    }

    throwIfInterrupted();
    if (options.runBuild) await options.runBuild(environment);
    else await run("task", ["build:desktop"]);

    console.log("\nBundle(s) written to target/release/bundle/");
  } catch (error) {
    buildError = error;
  } finally {
    try {
      await restoreSnapshots();
    } finally {
      for (const [signal, handler] of terminationHandlers) {
        process.off(signal, handler);
      }
    }
  }

  if (interruptedSignal) {
    process.kill(process.pid, interruptedSignal);
  }
  if (buildError) {
    throw buildError;
  }
}
if (import.meta.main) {
  await checkToolchain();
  await packageDesktop();
}
