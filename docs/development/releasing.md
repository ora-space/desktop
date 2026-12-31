# Releasing Desktop

English | [中文](releasing.zh.md)

How to publish a stable Desktop version. Follow the steps in order. The format of the notes and the checks
on them are in [Release notes](release-notes.md).

Pushing the tag needs explicit approval from a Desktop maintainer. A request to build, package or prepare a
version is not that approval. Publishing the Release is done by the person releasing (step 7). The maintainers are the people listed for
`desktop` in [MAINTAINERS.md](https://github.com/ora-space/circus/blob/main/MAINTAINERS.md) of
`ora-space/circus`. If you are an agent working with one of them, their explicit answer in the conversation
is enough; otherwise ask a maintainer where the release is tracked and wait for the reply.

## 1. Choose the range

Fetch `main` and the tags of `ora-space/desktop`, called `upstream` below. The range runs from the previous
stable tag to the commit you plan to release:

```sh
git fetch upstream main --tags
deno run -A scripts/release.ts pending <version> upstream/main
```

Each line is one change that entered `main` and is not accounted for yet, usually a pull request. A commit
without a pull request counts too. The command uses the same rules as CI, so commits that only change
`release-notes/` are not listed.

Check that `release-notes/` on `main` has the notes of every earlier stable version from v0.3.0 on. The app and the
update manifest only show the files in the released commit, so add a missing one before you continue. From
v0.7.0 on, a missing one also stops the release.

## 2. Write the notes

Go through every commit in the range. For each one, decide which entry covers it, or why users do not need
to know about it. Do not work from the latest commits only, and do not write notes just to satisfy the
packaging check.

- Read the pull request, and check the wording against the code, the documentation and the interface text.
- Describe what a user can notice, without internal terms. Do not list a fix for a feature that is new in
  the same version.
- Use `important` for anything a user must know before updating, such as lost data, a blocked downgrade or
  a step they have to take. Look at the database migrations in the range for this.

Record each decision in `release-notes/coverage/<version>.json`, the
[coverage list](release-notes.md#coverage-list), and set its `through` to the last commit you went through.
Run the command of step 1 again: it must list nothing.

## 3. Merge the notes into `main`

An AI tool may draft the notes and the list, but the person preparing the release checks, corrects and
confirms them before the pull request is opened, as the
[release notes decision](https://github.com/ora-space/specs/blob/main/decisions/desktop/release-notes/0-release-notes-in-main-bundled-at-packaging.md)
requires (D2). If you are an agent, show that person the draft and the list, and wait for their confirmation.

Then merge the latest `main` into the branch, account for what it brings, and open a pull request with both
files. CI fails while a commit that the branch contains is unaccounted for. Another person reviews the notes
against the list, because CI cannot judge whether a reason or a text is right.
Do not commit the notes only on a local branch or a tag: the next version would then miss them.

## 4. Choose the commit to tag

Check out the commit you want to tag and run the check that CI runs before a release:

```sh
git fetch upstream main --tags
git switch --detach <full commit SHA>
deno run -A scripts/release.ts check-release v<version> upstream/main
```

It fails when the commit is not a first-parent commit of `main`, when notes are missing, or when a commit
merged after the notes is unaccounted for. In the last case, add it to the list, and to the notes if a user
can notice it, with another pull request, then use the commit that merges it. A commit from a merged pull
request branch is also an ancestor of `main`, but it is not a state `main` was ever in. Changes merged after
the commit you tag belong to the next version.

## 5. Push the tag

Tell the maintainer the version, the full commit SHA and the notes, and wait for approval. Then push an
annotated tag:

```sh
git tag -a v<version> <commit> -m "Ora Desktop <version>"
git push upstream v<version>
```

The tag starts the `desktop-build` workflow. It repeats the check of step 4 and builds nothing if that fails;
otherwise it builds Windows and Linux and creates a draft Release. Fix the cause of a failure; do not work
around a failed check. Running the workflow by hand with `release` checked needs the same approval: it creates
the tag at the built commit when the tag does not exist yet. If you give up on a version that was never published, delete its tag, or the next
release will require its notes. Never move or reuse the tag of a
published version.

## 6. Check the draft

- The draft has six assets: the Windows installer and its `.sig`, the AppImage and its `.sig`, the `.deb`,
  and `latest.json`.
- `latest.json` has the new version and both platforms, and its `ora_release_notes` includes this version,
  within the limit described in [Release notes](release-notes.md).
- The signatures verify with the public key in `apps/desktop/src-tauri/tauri.conf.json`.
- The installer from the draft, installed over the previous version, starts with the existing data. Use test
  data, and check each package on its own: the Windows installer, the AppImage and the `.deb`. Say plainly
  which packages you did not test. Automatic updates cannot be tested yet, because
  the app does not see a draft.
- The Release text shows the Chinese and English notes. The workflow writes it from
  `release-notes/<version>.json` when it creates the draft; correct a mistake there, not in the draft. A rerun
  replaces the packages but never the text, and refuses a draft of another commit. Check that the tag points at the commit you want
  before you delete that draft.

## 7. Publish

The person releasing looks at the draft on the Releases page and clicks **Publish release**. No further
approval is needed. If you are an agent, give that person the link to the draft, the results of step 6 and
anything not tested, and leave the publishing to them. Afterwards,
check that `https://github.com/ora-space/desktop/releases/latest/download/latest.json` returns the new
version, that the Release page shows the notes, and that the previous version,
installed on Windows or as an AppImage, finds, downloads and installs the update. A `.deb` installation is
updated by hand, so its only test is the one in step 6.

## Local and custom packages

Build a package that carries a stable version number from the tag of that version, and pass the same version,
so that its code and notes match the public package. For example, after checking out `v0.7.0`:

```sh
task package:desktop -- --tag v0.7.0
```

Without `--tag`, the package keeps the version in the source and skips the notes checks.

To try a package before the tag exists, build the candidate commit with a prerelease version such as
`--tag v<version>-rc.1`. It uses the notes of the stable version, so they must be on `main` first. If they
are not, go back to step 2 instead of adding a local file.

### Internal packages

An internal distribution updates from its own Ora Cloud server instead of GitHub. Build it with the
server's update endpoint, and with any data a new installation should start with:

```sh
ORA_DEFAULT_CLOUD_SERVER=https://ora.example.com \
task package:desktop -- --tag v0.9.1 \
  --update-endpoint "https://ora.example.com/api/v2/desktop-updates/latest?target={{target}}&arch={{arch}}&current={{current_version}}&install={{install_id}}" \
  --first-install-sql first-install.sql
```

- `--update-endpoint` replaces the updater endpoints in `tauri.conf.json` with exactly this one URL. A
  second, public endpoint would let a computer with Internet access install the public package over the
  internal one. The address is fixed at build time and does not follow the Cloud server chosen in
  Settings, so an installation can still update after that setting is cleared; moving the server to
  another domain therefore needs one release from the old domain that carries the new endpoint. The
  updater fills in `{{target}}`, `{{arch}}` and `{{current_version}}`; Ora replaces `{{install_id}}`
  with the installation id before each check (see [Desktop updates](../desktop/desktop-host.md#desktop-updates)).
- `--first-install-sql` embeds the file into `FIRST_INSTALL_SQL` in `crates/db/src/migration/schema.rs`
  for this build. Only a newly created database runs it, once.
- `ORA_DEFAULT_CLOUD_SERVER` is the Cloud address a new installation starts with.
- The update server's object-storage endpoint must use https. When downloads need a ticket, the
  package URL redirects to a presigned object-storage link; Desktop refuses an https→http redirect,
  and the Cloud server rejects a storage endpoint that is not https unless it is a loopback address.

Both flags edit the working copy temporarily and are restored afterwards, also when the build fails,
like the version. An installation built before it had `--update-endpoint` still asks GitHub; install
one internal package by hand to move it to the server.

### Default agents by marketplace source

Standard and customized builds share the [read-only distribution rules](../../crates/backend/src/plugin/defaults/distribution.rs). Review new grants as release changes. Publishers on the selected branch can cause agents to start automatically on matching machines. Verify ownership and publishing permissions first. Keep internal addresses, credentials and signatures out of the repository. Replace each placeholder below with the lowercase SHA-256 hex digest of the normalized HTTPS URL encoded as UTF-8 without a newline. Lowercase the host, omit the default port, strip trailing slashes and one final `.git`, and preserve path case. A digest does not conceal a guessable address.

```rust
Rule {
    repository_sha256: "<sha256 of https://git.example.org/team/agents>",
    branch: "main",
    identifiers: &["team.assistant", "team.reviewer"],
},
Rule {
    repository_sha256: "<sha256 of https://git.example.org/labs/tools>",
    branch: "stable",
    identifiers: &["labs.helper"],
},
```

Rules take effect after the next successful refresh of that source. New and upgraded profiles install missing agents, skipping existing marketplace versions and local imports with the same identifier. Explicit uninstall choices survive removing and adding the source in the same profile. An older release without an uninstall record may install the agent once again. Automatic installation leaves broken packages for manual repair. A checksum mismatch retries after the next sync. For invalid content with a matching checksum, install manually or wait for the version or digest to change.
