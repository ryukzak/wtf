---
name: release
description: Release wtf - bump the version (major, minor or patch), tag and push with scripts/release.sh, wait for the Release workflow to finish, then rewrite the release notes with better-release-note. Use for /release [major|minor|patch] or when asked to cut, make or publish a release.
---

# Release

## 1. Pick the level

The argument is `major`, `minor` or `patch`. Without one, read the current version from `Cargo.toml` (`[workspace.package]`) and ask with AskUserQuestion. Each option shows the version it gives, for example:

- `patch`: 0.0.10 → 0.0.11 (Recommended)
- `minor`: 0.0.10 → 0.1.0
- `major`: 0.0.10 → 1.0.0

## 2. Run the release script

Show what goes out since the last tag (`git log --oneline $(git describe --tags --abbrev=0)..HEAD`).

The script stops by itself unless:

- you are on a clean `master`;
- `master` matches `origin/master`;
- the new tag doesn't exist yet;
- fmt, clippy and tests pass.

When it stops, report its message and stop too. Don't fix anything unasked.

The script asks for confirmation on stdin. The user's choice of level counts as that confirmation, so answer it:

```sh
echo y | scripts/release.sh <level>
```

It commits "Release X.Y.Z", tags `vX.Y.Z` and pushes both. The tag starts the Release workflow, which builds, publishes the GitHub release and bumps the Homebrew tap.

## 3. Wait for CI

Find the run the tag started. It can take a few seconds to appear, so retry until it does:

```sh
gh run list --workflow release.yml --branch vX.Y.Z --limit 1 --json databaseId,status,url
```

Tell the user the run's URL. Then watch it with `run_in_background: true`, since a release takes several minutes:

```sh
gh run watch <id> --exit-status --interval 30
```

If it fails, show the end of `gh run view <id> --log-failed`, report that, and stop. The tag is already pushed, so a re-run or a new patch release is the user's call.

## 4. Rewrite the notes

When the run succeeds, check that `gh release view vX.Y.Z` exists. Then invoke the `better-release-note` skill with the tag (`args: "vX.Y.Z"`) and follow it. It shows the rewritten notes and asks before publishing them.

Finish with the release URL, and with the Homebrew upgrade command if the tap was bumped.
