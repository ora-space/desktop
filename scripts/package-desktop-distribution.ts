// Edits that turn a public checkout into an internal distribution for one package build.

/** The checked-in, empty declaration a distribution may fill; any other shape is refused. */
const firstInstallDeclarationPattern =
  /^pub\(super\) const FIRST_INSTALL_SQL: &\[&str\] = &\[\];$/m;

/**
 * Embeds first-install SQL into the database crate's catalog source, or throws when the source no
 * longer carries the empty public declaration (so a stale patch is never applied silently).
 */
export function embedFirstInstallSql(schemaSource: string, sql: string) {
  const trimmed = sql.trim();
  if (trimmed === "") {
    throw new Error("--first-install-sql file is empty");
  }
  if (!firstInstallDeclarationPattern.test(schemaSource)) {
    throw new Error(
      "Could not find the empty FIRST_INSTALL_SQL declaration in the database schema source",
    );
  }
  // A raw string literal needs a delimiter that the SQL itself never contains.
  let hashes = "#";
  while (trimmed.includes(`"${hashes}`)) hashes += "#";
  const literal = `r${hashes}"${trimmed}"${hashes}`;
  return schemaSource.replace(
    firstInstallDeclarationPattern,
    () => `pub(super) const FIRST_INSTALL_SQL: &[&str] = &[${literal}];`,
  );
}

/**
 * Validates an updater endpoint for an internal build. Only `https` is accepted because the Tauri
 * updater refuses plain HTTP endpoints in release builds.
 */
export function parseUpdateEndpoint(endpoint: string): string {
  let url: URL;
  try {
    url = new URL(endpoint);
  } catch {
    throw new Error(`Invalid --update-endpoint URL: ${endpoint}`);
  }
  if (url.protocol !== "https:") {
    throw new Error(`--update-endpoint must use https: ${endpoint}`);
  }
  // `URL` would percent-encode the `{{…}}` placeholders, which the updater matches literally.
  return endpoint;
}

/**
 * Points the updater at exactly one endpoint. A second, public endpoint would let a machine with
 * Internet access replace an internal installation with the public package.
 */
export function replaceUpdateEndpoints(
  tauriConfig: { plugins?: { updater?: { endpoints?: string[] } } },
  endpoint: string,
) {
  const updater = tauriConfig.plugins?.updater;
  if (!updater) {
    throw new Error("tauri.conf.json has no plugins.updater section");
  }
  updater.endpoints = [endpoint];
}
