import { parse } from "@std/toml";
import path from "node:path";

interface CargoMetadata {
  workspace_members: string[];
  packages: {
    id: string;
    manifest_path: string;
    rust_version: string | null;
  }[];
}

/** Checks all Cargo members, including packages outside default-members. */
export async function checkRustToolchain(root: string): Promise<void> {
  const read = (name: string) => Deno.readTextFile(path.join(root, name));
  const toolchain = parse(await read("rust-toolchain.toml")) as {
    toolchain?: { channel?: string };
  };
  const manifest = parse(await read("Cargo.toml")) as {
    workspace?: { package?: { "rust-version"?: string } };
  };
  const expected = toolchain.toolchain?.channel;
  if (typeof expected !== "string" || !/^\d+\.\d+\.\d+$/.test(expected)) {
    throw new Error("rust-toolchain.toml must pin an exact Rust release.");
  }
  const docker = await read("docker/Dockerfile");
  const versions = {
    "Cargo.toml workspace MSRV": manifest.workspace?.package?.["rust-version"],
    "Dockerfile Rust image": docker.match(
      /^FROM rust:(\d+\.\d+\.\d+)(?:[-\s]|$)/m,
    )?.[1],
    "Dockerfile RUSTUP_TOOLCHAIN": docker.match(/^ENV RUSTUP_TOOLCHAIN=(\S+)/m)
      ?.[1],
  };
  for (const [source, version] of Object.entries(versions)) {
    if (version !== expected) {
      throw new Error(
        `${source} must match Rust ${expected}; found ${version}.`,
      );
    }
  }

  const rustc = await new Deno.Command("rustc", {
    cwd: root,
    args: ["--version"],
  }).output();
  const actual = new TextDecoder().decode(rustc.stdout).split(" ")[1];
  if (!rustc.success || actual !== expected) {
    throw new Error(`Expected rustc ${expected}; found ${actual}.`);
  }
  const result = await new Deno.Command("cargo", {
    cwd: root,
    args: ["metadata", "--locked", "--no-deps", "--format-version", "1"],
  }).output();
  if (!result.success) {
    throw new Error(new TextDecoder().decode(result.stderr));
  }
  const metadata: CargoMetadata = JSON.parse(
    new TextDecoder().decode(result.stdout),
  );
  for (const id of metadata.workspace_members) {
    const member = metadata.packages.find((pkg) => pkg.id === id);
    if (!member) throw new Error(`Missing Cargo metadata for ${id}.`);
    const memberManifest = parse(
      await Deno.readTextFile(member.manifest_path),
    ) as {
      package?: { "rust-version"?: { workspace?: boolean } };
    };
    if (memberManifest.package?.["rust-version"]?.workspace !== true) {
      throw new Error(
        `${member.manifest_path} must inherit rust-version.workspace = true.`,
      );
    }
    if (member.rust_version !== expected) {
      throw new Error(
        `${member.manifest_path} must resolve to Rust ${expected}; found ${member.rust_version}.`,
      );
    }
  }
}
