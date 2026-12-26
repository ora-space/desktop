import assert from "node:assert/strict";
import path from "node:path";
import process from "node:process";
import { packageDesktop } from "./package-desktop.ts";
import { commitAll, releaseNote, withTempDirectory } from "./test-support.ts";

/** Installs distinct snapshots so restoration tests detect accidental rewrites. */
async function packagingFixture(root: string): Promise<Map<string, string>> {
  const files = new Map([
    [
      path.join(root, "apps", "desktop", "src-tauri", "tauri.conf.json"),
      '{"version":"0.1.0","bundle":{"externalBin":[],"createUpdaterArtifacts":false},"app":{"keep":"value"}}\n',
    ],
    [
      path.join(root, "apps", "desktop", "src-tauri", "Cargo.toml"),
      '[package]\nname = "ora"\nversion = "0.1.0"\n',
    ],
    [
      path.join(root, "apps", "desktop", "package.json"),
      '{"version":"0.1.0","private":true}\n',
    ],
    [path.join(root, "Cargo.lock"), "original lock\n"],
  ]);
  for (const [file, text] of files) {
    await Deno.mkdir(path.dirname(file), { recursive: true });
    await Deno.writeTextFile(file, text);
  }
  return files;
}

/** Commits the fixture together with the notes that a versioned package requires. */
async function commitReleaseNotes(
  root: string,
  version: string,
): Promise<void> {
  await Deno.mkdir(path.join(root, "release-notes"), { recursive: true });
  await Deno.writeTextFile(
    path.join(root, "release-notes", `${version}.json`),
    JSON.stringify(releaseNote(version)),
  );
  await commitAll(root);
}

for (const fails of [false, true]) {
  Deno.test(
    `packaging restores snapshots after ${fails ? "failure" : "success"}`,
    () =>
      withTempDirectory(async (root) => {
        const files = await packagingFixture(root);
        await commitReleaseNotes(root, "1.2.3");
        const environment = { TAURI_SIGNING_PRIVATE_KEY: "fixture-key" };
        const listeners = [
          process.listenerCount("SIGINT"),
          process.listenerCount("SIGTERM"),
        ];
        const operation = packageDesktop({
          root,
          args: ["--tag", "refs/tags/v1.2.3", "--signing-key", "override-key"],
          environment,
          runBuild: async (env) => {
            const config = JSON.parse(
              await Deno.readTextFile([...files.keys()][0]),
            );
            assert.deepEqual(config, {
              version: "1.2.3",
              bundle: {
                externalBin: [
                  "binaries/rg",
                  "binaries/deno",
                  "binaries/ora-reaper",
                ],
                createUpdaterArtifacts: true,
              },
              app: { keep: "value" },
            });
            assert.equal(env.TAURI_SIGNING_PRIVATE_KEY, "override-key");
            assert.match(
              await Deno.readTextFile([...files.keys()][1]),
              /version = "1.2.3"/,
            );
            assert.deepEqual(
              JSON.parse(await Deno.readTextFile([...files.keys()][2])),
              { version: "1.2.3", private: true },
            );
            await Deno.writeTextFile(
              path.join(root, "Cargo.lock"),
              "changed by build",
            );
            if (fails) throw new Error("build failed");
          },
        });
        if (fails) await assert.rejects(operation, /build failed/);
        else await operation;
        const actual = new Map<string, string>();
        for (const file of files.keys())
          actual.set(file, await Deno.readTextFile(file));
        assert.deepEqual(actual, files);
        assert.deepEqual(environment, {
          TAURI_SIGNING_PRIVATE_KEY: "fixture-key",
        });
        assert.deepEqual(
          [process.listenerCount("SIGINT"), process.listenerCount("SIGTERM")],
          listeners,
        );
      }),
  );
}

Deno.test("packaging preserves edits only when keep-config is explicit", () =>
  withTempDirectory(async (root) => {
    const files = await packagingFixture(root);
    await packageDesktop({
      root,
      args: ["--keep-config"],
      environment: {},
      runBuild: () => Promise.resolve(),
    });
    assert.deepEqual(
      JSON.parse(await Deno.readTextFile([...files.keys()][0])).bundle,
      {
        externalBin: ["binaries/rg", "binaries/deno", "binaries/ora-reaper"],
        createUpdaterArtifacts: false,
      },
    );
  }),
);

Deno.test("invalid release tags restore files without invoking the build", () =>
  withTempDirectory(async (root) => {
    const files = await packagingFixture(root);
    await assert.rejects(
      packageDesktop({
        root,
        args: ["--tag", "not-a-version"],
        environment: {},
        runBuild: () => {
          throw new Error("must not build");
        },
      }),
      /Invalid --tag/,
    );
    assert.deepEqual(
      await Promise.all(
        [...files.keys()].map((file) => Deno.readTextFile(file)),
      ),
      [...files.values()],
    );
  }),
);

Deno.test("a tagged package without its release notes is never built", () =>
  withTempDirectory(async (root) => {
    const files = await packagingFixture(root);
    await commitReleaseNotes(root, "1.2.2");
    const runBuild = () => Promise.reject(new Error("must not build"));
    await assert.rejects(
      packageDesktop({
        root,
        args: ["--tag", "v1.2.3", "--keep-config"],
        environment: {},
        runBuild,
      }),
      /requires release-notes\/1\.2\.3\.json/,
    );
    assert.deepEqual(
      await Promise.all(
        [...files.keys()].map((file) => Deno.readTextFile(file)),
      ),
      [...files.values()],
    );
  }),
);

Deno.test("an untagged package ignores release notes", () =>
  withTempDirectory(async (root) => {
    await packagingFixture(root);
    await Deno.mkdir(path.join(root, "release-notes"));
    await Deno.writeTextFile(
      path.join(root, "release-notes", "0.1.0.json"),
      "broken",
    );
    let built = false;
    await packageDesktop({
      root,
      args: [],
      environment: {},
      runBuild: () => {
        built = true;
        return Promise.resolve();
      },
    });
    assert.equal(built, true);
  }),
);

Deno.test("missing option values fail before writing any files", () =>
  withTempDirectory(async (root) => {
    for (const option of [
      "--tag",
      "--signing-key",
      "--signing-key-password",
      "--update-endpoint",
      "--first-install-sql",
    ]) {
      await assert.rejects(
        packageDesktop({ root, args: [option], environment: {} }),
        /requires a value/,
      );
    }
    assert.deepEqual([...Deno.readDirSync(root)], []);
  }),
);

const internalEndpoint =
  "https://ora.example.com/api/v2/desktop-updates/latest?target={{target}}&arch={{arch}}&current={{current_version}}&install={{install_id}}";

/** Adds the updater section and the empty first-install declaration an internal build edits. */
async function distributionFixture(root: string): Promise<Map<string, string>> {
  const files = await packagingFixture(root);
  const [tauriConfigPath] = files.keys();
  const tauriConfig =
    '{"version":"0.1.0","bundle":{"externalBin":[],"createUpdaterArtifacts":false},"plugins":{"updater":{"pubkey":"key","endpoints":["https://github.example/latest.json"]}}}\n';
  const schemaPath = path.join(
    root,
    "crates",
    "db",
    "src",
    "migration",
    "schema.rs",
  );
  const schema =
    "/// Distribution data.\npub(super) const FIRST_INSTALL_SQL: &[&str] = &[];\n\nfn migrations() {}\n";
  await Deno.mkdir(path.dirname(schemaPath), { recursive: true });
  await Deno.writeTextFile(tauriConfigPath, tauriConfig);
  await Deno.writeTextFile(schemaPath, schema);
  files.set(tauriConfigPath, tauriConfig);
  files.set(schemaPath, schema);
  return files;
}

for (const fails of [false, true]) {
  Deno.test(
    `an internal package restores its endpoint and first-install SQL after ${fails ? "failure" : "success"}`,
    () =>
      withTempDirectory(async (root) => {
        const files = await distributionFixture(root);
        const sqlPath = path.join(root, "first-install.sql");
        await Deno.writeTextFile(
          sqlPath,
          "INSERT INTO marketplace_sources (url) VALUES ('https://market.example.com');\n",
        );
        const [tauriConfigPath] = files.keys();
        const schemaPath = [...files.keys()].at(-1)!;
        const operation = packageDesktop({
          root,
          args: [
            "--update-endpoint",
            internalEndpoint,
            "--first-install-sql",
            sqlPath,
          ],
          environment: {},
          runBuild: async () => {
            const config = JSON.parse(await Deno.readTextFile(tauriConfigPath));
            assert.deepEqual(config.plugins.updater, {
              pubkey: "key",
              endpoints: [internalEndpoint],
            });
            assert.equal(
              await Deno.readTextFile(schemaPath),
              "/// Distribution data.\npub(super) const FIRST_INSTALL_SQL: &[&str] = &[r#\"INSERT INTO marketplace_sources (url) VALUES ('https://market.example.com');\"#];\n\nfn migrations() {}\n",
            );
            if (fails) throw new Error("build failed");
          },
        });
        if (fails) await assert.rejects(operation, /build failed/);
        else await operation;
        for (const [file, text] of files) {
          assert.equal(await Deno.readTextFile(file), text);
        }
      }),
  );
}

Deno.test(
  "an insecure update endpoint is refused before any file changes",
  () =>
    withTempDirectory(async (root) => {
      const files = await distributionFixture(root);
      await assert.rejects(
        packageDesktop({
          root,
          args: ["--update-endpoint", "http://ora.example.com/latest"],
          environment: {},
          runBuild: () => Promise.reject(new Error("must not build")),
        }),
        /must use https/,
      );
      for (const [file, text] of files) {
        assert.equal(await Deno.readTextFile(file), text);
      }
    }),
);

Deno.test("a missing first-install SQL file fails before the build", () =>
  withTempDirectory(async (root) => {
    const files = await distributionFixture(root);
    await assert.rejects(
      packageDesktop({
        root,
        args: ["--first-install-sql", path.join(root, "missing.sql")],
        environment: {},
        runBuild: () => Promise.reject(new Error("must not build")),
      }),
      /ENOENT|No such file/,
    );
    for (const [file, text] of files) {
      assert.equal(await Deno.readTextFile(file), text);
    }
  }),
);
