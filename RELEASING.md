# Releasing Agent Board

For maintainers. One tag publishes everything: the GitHub release, the npm package, the crate
and the container image. Nothing is published from a laptop, except the very first version.

## Version numbers

Agent Board follows [semantic versioning](https://semver.org). While it is 0.x:

- **0.Y.0** may break something. The changelog says what, and what to do about it.
- **0.y.Z** never does. It is safe to update without reading anything.

These are the parts that people and programs build on. Breaking one of them takes a 0.Y.0:

| Part | Breaking | Fine in any release |
|---|---|---|
| Command line | Removing or renaming a command or flag, a new meaning for an exit code | New commands and flags, other wording |
| Output with `--json` | Removing or renaming a field, changing its type or meaning | New fields |
| HTTP and MCP ([docs/api.md](docs/api.md)) | Removing or renaming a route, operation, tool or field; a new required argument; another error code for the same failure | New operations, optional arguments and fields |
| Database and `~/.agentboard` | Any change of the schema; moving a file | New files |
| Environment variables, `config.json` | Removing or renaming one | New ones |

A new version always opens the board of every older one, and upgrades it. An older version then
refuses to open it, so every change of the schema takes a 0.Y.0, and its changelog says two things:
make a copy of the board first, and run `npx @petroud/agentboard setup` again afterwards, because the agents'
hooks use their own copy of the program in `~/.agentboard/bin`.

Text for people (output without `--json`, the web UI, messages in Slack and Discord) can change
at any time. Raising the oldest supported Rust version takes a 0.Y.0, but doesn't count as breaking.

Only the newest version gets fixes.

## Making a release

1. Set the version. This changes `Cargo.toml`, `Cargo.lock` and `npm/package.json`, and gives
   the "Unreleased" section of `CHANGELOG.md` its number and date. Read that section again:
   it becomes the text of the release.

   ```sh
   git switch main && git pull
   scripts/bump.sh --dry-run 0.2.0
   scripts/bump.sh 0.2.0
   git switch -c release-0.2.0
   git commit -am "Release 0.2.0"
   git push -u origin release-0.2.0
   gh pr create --fill
   ```

2. When CI has passed, merge it. For a change to the build, the launcher or the workflow
   itself, do a dry run now: it builds and tries everything and publishes nothing.

   ```sh
   gh workflow run release.yml --ref main
   ```

3. Tag the merged commit.

   ```sh
   git switch main && git pull
   git tag -a v0.2.0 -m "Agent Board 0.2.0"
   git push origin v0.2.0
   gh run watch "$(gh run list --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
   ```

4. Try what people will get.

   ```sh
   npx @petroud/agentboard@0.2.0 --version
   curl -fsSL https://raw.githubusercontent.com/petroud/agentboard/main/install.sh | sh
   docker run --rm --entrypoint agentboard ghcr.io/petroud/agentboard:0.2.0 --version
   ```

A pre-release works the same way with a version like `0.2.0-rc.1`. It takes the "Unreleased"
notes as they are, is marked as a pre-release on GitHub, goes to npm as `next`, and never
becomes `latest` anywhere.

### What the workflow does

`.github/workflows/release.yml`, in this order. A failure stops everything after it.

1. **Checks** that the tag, the three version files and the changelog agree, that the tag is on
   `main` or a `release/` branch, that the tests pass, and that the crate builds from its own package.
2. **Builds** for Linux (x64 and arm64, static), macOS (x64 and arm64) and Windows (x64).
3. **Tries** the archives on five kinds of machine, through the npm launcher and `install.sh`.
4. **Creates the GitHub release** with the archives and `SHA256SUMS`, and signs a statement
   (a build-provenance attestation) that this workflow built them from this commit.
5. **Publishes** to npm, crates.io and ghcr.io, each only if its repository variable is `true`.
   The npm package gets the checksums of the archives, so the launcher runs nothing else.

### When it fails

- **Before the GitHub release exists**, nothing is out. Delete the tag
  (`git push --delete origin v0.2.0 && git tag -d v0.2.0`), fix the problem, tag again. Tag
  protection may first need an exception for you.
- **After that**, the version is taken. If the failure was a passing one, use "Re-run failed
  jobs". Otherwise fix it and release the next patch version. Never move a published tag.

## Setting it up, once

npm and crates.io accept releases from this workflow without any stored token ("trusted
publishing"). Both need the package to exist before they can be told to trust it, so the first
version, a release candidate, is published by hand.

1. **Make the repository public.** Until then nobody can download a release, npm refuses to
   publish with provenance, and attestations are not available.

2. **Protect it.** In the settings:
   - Rules, `main`: require a pull request and the check "CI passed".
   - Rules, tags `v*`: only maintainers may create them, nobody may change or delete them.
   - General, Releases: turn on immutable releases.
   - Environments `npm` and `crates-io`: only tags `v*` may use them. Add yourself as a required
     reviewer if you want to confirm each release.
   - Security: turn on private vulnerability reporting. General: turn on Discussions.

   And the labels that the issue forms and CI use:

   ```sh
   gh label create full-ci --description "Run CI on macOS and Windows too"
   gh label create connector --description "Slack, Discord and other chat apps"
   gh label create agent --description "Support for a coding agent"
   ```

3. **Release `0.1.0-rc.1`** as described above. The variables are not set yet, so the workflow
   stops after the GitHub release.

4. **Publish that version by hand**, from exactly that tag. `--provenance=false` is needed
   because a laptop can't prove where it built.

   ```sh
   git switch --detach v0.1.0-rc.1
   gh release download v0.1.0-rc.1 --pattern SHA256SUMS --dir dist
   node scripts/prepare-npm.mjs dist/SHA256SUMS
   npm login
   (cd npm && npm publish --tag next --provenance=false)
   cargo login
   cargo publish --locked
   ```

5. **Tell npm and crates.io to trust the workflow.** npm drops this again unless a release goes
   through it **within 48 hours**, so do it when `0.1.0` is ready to go. It needs npm 11.15 or
   later and two-factor authentication on your account.

   ```sh
   npm trust github @petroud/agentboard --repo petroud/agentboard --file release.yml --env npm --allow-publish
   ```

   On crates.io, open the crate, then Settings, Trusted Publishing, Add: owner `petroud`,
   repository `agentboard`, workflow `release.yml`, environment `crates-io`.

6. **Switch publishing on.**

   ```sh
   gh variable set PUBLISH_NPM --body true
   gh variable set PUBLISH_CRATES --body true
   gh variable set PUBLISH_IMAGE --body true
   ```

7. **Release `0.1.0`.** Then make the image public (the package `agentboard` on your GitHub
   profile, Package settings, Change visibility). Close the other way in: on npm, under the
   package's publishing access, require two-factor authentication and disallow tokens; on
   crates.io, allow only trusted publishing, and revoke the token from step 4.

Sources: [npm trusted publishers](https://docs.npmjs.com/trusted-publishers),
[`npm trust`](https://docs.npmjs.com/cli/v11/commands/npm-trust),
[crates.io trusted publishing](https://crates.io/docs/trusted-publishing).

## Checking a download

```sh
gh release download v0.2.0 --repo petroud/agentboard \
  --pattern agentboard-x86_64-unknown-linux-musl.tar.gz --pattern SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify agentboard-x86_64-unknown-linux-musl.tar.gz --repo petroud/agentboard
```

The checksum shows that the file arrived whole. The attestation shows that this repository's
release workflow built it. On macOS, use `shasum -a 256` in place of `sha256sum`. The image
can be checked too:

```sh
gh attestation verify oci://ghcr.io/petroud/agentboard:0.2.0 --repo petroud/agentboard
```

## When a release is bad

**Fix it with a new patch version** whenever that takes hours, not days. If `main` already has
work that isn't ready, branch from the release instead:

```sh
git switch -c release/0.2 v0.2.0
git push -u origin release/0.2
```

Bring the fix there with a pull request (`git cherry-pick -x` if it is on `main` already),
run `scripts/bump.sh 0.2.1` in it, and tag the merged commit of `release/0.2`. Afterwards copy
the changelog section to `main`.

**Until the fix is out**, send people back to the last good version, here 0.1.9:

```sh
npm deprecate @petroud/agentboard@0.2.0 "Loses messages, use 0.1.9"
npm dist-tag add @petroud/agentboard@0.1.9 latest
cargo yank --version 0.2.0 agentboard
gh release edit v0.1.9 --latest
docker buildx imagetools create -t ghcr.io/petroud/agentboard:latest ghcr.io/petroud/agentboard:0.1.9
```

Say so at the top of the release's notes (`gh release edit v0.2.0 --notes-file …`). Leave the
release and its files where they are: everyone who already has that npm version downloads from it.
If the bad release changed the database, say how to get back to the copy made before it.

**If it is a security problem**, publish an advisory together with the fix (Security, Advisories).
Only if the files themselves are harmful, remove them: delete the release and the image version,
and run `npm unpublish @petroud/agentboard@0.2.0` (npm allows it for 72 hours, after that ask its support).
crates.io can only yank.
