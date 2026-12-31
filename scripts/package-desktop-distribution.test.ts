import assert from "node:assert/strict";
import {
  embedFirstInstallSql,
  parseUpdateEndpoint,
  replaceUpdateEndpoints,
} from "./package-desktop-distribution.ts";

const emptyDeclaration = "pub(super) const FIRST_INSTALL_SQL: &[&str] = &[];";

Deno.test(
  "first-install SQL becomes one raw string the SQL cannot close",
  () => {
    assert.equal(
      embedFirstInstallSql(
        `// head\n${emptyDeclaration}\n// tail\n`,
        `\nINSERT INTO t VALUES ('a"#b');\n`,
      ),
      `// head\npub(super) const FIRST_INSTALL_SQL: &[&str] = &[r##"INSERT INTO t VALUES ('a"#b');"##];\n// tail\n`,
    );
  },
);

Deno.test("first-install SQL keeps replacement patterns literal", () => {
  assert.equal(
    embedFirstInstallSql(emptyDeclaration, "SELECT '$&';"),
    `pub(super) const FIRST_INSTALL_SQL: &[&str] = &[r#"SELECT '$&';"#];`,
  );
});

Deno.test(
  "first-install SQL refuses an edited declaration or empty SQL",
  () => {
    assert.throws(
      () =>
        embedFirstInstallSql(
          `pub(super) const FIRST_INSTALL_SQL: &[&str] = &["x"];`,
          "SELECT 1;",
        ),
      /empty FIRST_INSTALL_SQL declaration/,
    );
    assert.throws(
      () => embedFirstInstallSql(emptyDeclaration, " \n"),
      /is empty/,
    );
  },
);

Deno.test(
  "update endpoints keep updater placeholders and require https",
  () => {
    const endpoint =
      "https://ora.example.com/api/v2/desktop-updates/latest?target={{target}}&install={{install_id}}";
    assert.equal(parseUpdateEndpoint(endpoint), endpoint);
    assert.throws(() => parseUpdateEndpoint("ftp://ora.example.com"), /https/);
    assert.throws(() => parseUpdateEndpoint("not a url"), /Invalid/);
    const config = {
      plugins: {
        updater: { endpoints: ["https://a.example", "https://b.example"] },
      },
    };
    replaceUpdateEndpoints(config, endpoint);
    assert.deepEqual(config.plugins.updater.endpoints, [endpoint]);
    assert.throws(
      () => replaceUpdateEndpoints({}, endpoint),
      /plugins.updater/,
    );
  },
);
