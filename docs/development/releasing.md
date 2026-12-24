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
git log --first-parent --oneline v<previous>..upstream/main
```

Each line is one change that entered `main`, usually a pull request. A commit without a pull request counts
too.

Check that `release-notes/` on `main` has the notes of every earlier stable version from v0.3.0 on. The app and the
update manifest only show the files in the released commit, so add a missing one before you continue.

## 2. Write the notes

Go through every commit in the range. For each one, decide which entry covers it, or why users do not need
to know about it. Do not work from the latest commits only, and do not write notes just to satisfy the
packaging check.

- Read the pull request, and check the wording against the code, the documentation and the interface text.
- Describe what a user can notice, without internal terms. Do not list a fix for a feature that is new in
  the same version.
- Use `important` for anything a user must know before updating, such as lost data, a blocked downgrade or
  a step they have to take. Look at the database migrations in the range for this.

Put the list of commits and decisions where the release is tracked, and link it from the pull request. It
does not go into the notes file or the repository.

## 3. Merge the notes into `main`

An AI tool may draft the notes and the list, but the person preparing the release checks, corrects and
confirms them before the pull request is opened, as the
[release notes decision](https://github.com/ora-space/specs/blob/main/decisions/desktop/release-notes/0-release-notes-in-main-bundled-at-packaging.md)
requires (D2). If you are an agent, show that person the draft and the list, and wait for their confirmation.

Then open a pull request with `release-notes/<version>.json` and have another person review it against the
list.
Do not commit the notes only on a local branch or a tag: the next version would then miss them.

## 4. Choose the commit to tag

After the notes are merged, list what entered `main` since you checked the range. If a user can notice any
of it, update the notes with another pull request first. Tag a commit that is on `main`, contains the merged
notes, and has no unchecked change before it:

```sh
git fetch upstream main
git rev-list --first-parent upstream/main | grep -Fx <full commit SHA>
git show <full commit SHA>:release-notes/<version>.json
```

All three commands must succeed. The first-parent check matters: a commit from a merged pull request branch
is also an ancestor of `main`, but it is not a state `main` was ever in. Changes merged after that commit belong to the next version.

## 5. Push the tag

Tell the maintainer the version, the full commit SHA and the notes, and wait for approval. Then push an
annotated tag:

```sh
git tag -a v<version> <commit> -m "Ora Desktop <version>"
git push upstream v<version>
```

The tag starts the `desktop-build` workflow, which builds Windows and Linux and creates a draft Release. If
the build fails, fix the cause; do not work around a failed notes check. Never move or reuse the tag of a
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

The workflow leaves the Release text empty. Fill it with the Chinese and English notes from
`release-notes/<version>.json`.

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
