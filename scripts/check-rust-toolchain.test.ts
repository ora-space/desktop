import assert from "node:assert/strict";
import path from "node:path";
import { checkRustToolchain } from "./check-rust-toolchain.ts";
import { withTempDirectory } from "./test-support.ts";

Deno.test("Rust toolchain check rejects missing inheritance, local overrides and version drift", () =>
  withTempDirectory(async (root) => {
    const result = await new Deno.Command("rustc", { args: ["--version"] })
      .output();
    assert.ok(result.success);
    const version = new TextDecoder().decode(result.stdout).split(" ")[1];
    const write = (name: string, content: string) =>
      Deno.writeTextFile(path.join(root, name), content);
    await Deno.mkdir(path.join(root, "docker"));
    await Deno.mkdir(path.join(root, "member", "src"), { recursive: true });
    await write("rust-toolchain.toml", `[toolchain]\nchannel = "${version}"\n`);
    await write(
      "Cargo.toml",
      `[workspace]\nmembers = ["member"]\ndefault-members = []\nresolver = "2"\n[workspace.package]\nrust-version = "${version}"\n`,
    );
    const docker =
      `FROM rust:${version}-bookworm AS build\nENV RUSTUP_TOOLCHAIN=${version}\n`;
    await write("docker/Dockerfile", docker);
    await write("member/src/lib.rs", "");
    const member = (declaration: string) =>
      write(
        "member/Cargo.toml",
        `[package]\nname = "fixture"\nversion = "0.1.0"\nedition = "2021"\n${declaration}\n`,
      );
    await member("rust-version.workspace = true");
    const lock = await new Deno.Command("cargo", {
      cwd: root,
      args: ["generate-lockfile", "--offline"],
    }).output();
    assert.ok(lock.success, new TextDecoder().decode(lock.stderr));
    await checkRustToolchain(root);
    for (
      const declaration of [
        "",
        `rust-version = "${version}"`,
        'rust-version = "1.89.0"',
      ]
    ) {
      await member(declaration);
      await assert.rejects(
        checkRustToolchain(root),
        /must inherit rust-version/,
      );
    }
    await member("rust-version.workspace = true");
    await write(
      "docker/Dockerfile",
      docker.replace("RUSTUP_TOOLCHAIN=" + version, "RUSTUP_TOOLCHAIN=1.89.0"),
    );
    await assert.rejects(
      checkRustToolchain(root),
      /Dockerfile RUSTUP_TOOLCHAIN must match/,
    );
  }));
