# Repository rules

## Release policy

This project uses [Semantic Versioning](https://semver.org/).

| Change | Bump |
| --- | --- |
| Bug fix or backward-compatible correction | PATCH |
| Backward-compatible feature or addition | MINOR |
| Breaking change, incompatible migration, full redesign, or a large feature the operator designates as such | MAJOR |

Docs-only and internal test-only changes do not change the version.

Before every release:

1. Choose the bump and record the rationale in the body of the commit that carries the release.
2. Update the authoritative version files and release metadata. These are `.version-bump.json` and every file and artifact it lists (currently `package.json`). Use `bash .deploy/bump-version.sh X.Y.Z`. If a lockfile appears, update it too.
3. Make sure the tag, the package version, and the release version match: tag `vX.Y.Z` for version `X.Y.Z`. `npm run check` verifies the version files.
4. State the selected bump and the reason in the release notes, on every forge that publishes the release.

## How the release workflow applies this policy

A push to `main` on Forgejo releases automatically unless the head commit message contains `[skip ci]` (`.forgejo/workflows/ci.yml`, `.deploy/ci-bump-and-tag.sh`).

- If the current version has no tag, the workflow releases that version. If its tag points to an earlier commit, the workflow bumps PATCH only.
- For MINOR or MAJOR, bump the version yourself and include it in the same push as the change. Otherwise the change is released as PATCH.
- For docs-only and test-only changes, put `[skip ci]` in the head commit message and run `npm run check` locally, because `[skip ci]` also skips validation.
- The workflow writes a generic release body, and the GitHub mirror generates its notes. Add the bump and the reason to both after publication.

## Sidecars in the release tag

OpenCode installs a Git plugin without building it, so the tagged commit must hold `dist/sidecar/darwin-arm64` and `dist/sidecar/linux-x64`. After any change in `rust/`, run `node .deploy/tag-sidecars.mjs build` on a Mac and commit the staged files. The release stops at `node .deploy/tag-sidecars.mjs check` when a sidecar is missing or older than the Rust sources.
