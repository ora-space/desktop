# Releasing Desktop

English | [中文](releasing.zh.md)

How to publish a stable Desktop version. Follow the steps in order. The format of the notes and the checks
on them are in [Release notes](release-notes.md).

Pushing the tag and publishing the Release each need explicit approval from a Desktop maintainer. A request
to build, package or prepare a version is not that approval.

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

Open a pull request with `release-notes/<version>.json` and have another person review it against the list.
Do not commit the notes only on a local branch or a tag: the next version would then miss them.

## 4. Choose the commit to tag

After the notes are merged, list what entered `main` since you checked the range. If a user can notice any
of it, update the notes with another pull request first. Tag a commit that is on `main`, contains the merged
notes, and has no unchecked change before it:

```sh
git merge-base --is-ancestor <commit> upstream/main
git show <commit>:release-notes/<version>.json
```

Both commands must succeed. Changes merged after that commit belong to the next version.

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
- `latest.json` has the new version, both platforms, and in `ora_release_notes` the notes of this version
  and the earlier ones.
- The signatures verify with the public key in `apps/desktop/src-tauri/tauri.conf.json`.
- An installation of the previous version updates and starts with its existing data. Say plainly which
  platforms you did not test.

The workflow leaves the Release text empty. Fill it with the Chinese and English notes from
`release-notes/<version>.json`.

## 7. Publish

Report the results and anything not tested, and wait for approval before publishing the draft. Afterwards,
check that `https://github.com/ora-space/desktop/releases/latest/download/latest.json` returns the new
version and that the Release page shows the notes.

## Local and custom packages

Build a package that carries a released version from the tag of that version, so that its notes match the
public package. If a version has no notes on `main` yet, go back to step 2 instead of adding a local file.
