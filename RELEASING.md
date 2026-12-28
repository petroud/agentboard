# Release Agent Board

This page is for maintainers. One tag publishes everything: the GitHub release, the npm package, the
crate, the container image and the entry in the MCP registry. The release workflow publishes every
version except the very first one.

## Version numbers

Agent Board follows [semantic versioning](https://semver.org). While it is 0.x:

- **0.Y.0** can break something. The changelog says what breaks and what to do about it.
- **0.y.Z** never breaks anything. People can update without reading the changelog first.

People and programs build on the parts below. A change that breaks one of them needs a 0.Y.0.

| Part | Breaks something | Fine in any release |
|---|---|---|
| Command line | Remove or rename a command or flag, give an exit code a new meaning | New commands and flags, other wording |
| Output with `--json` | Remove or rename a field, change its type or meaning | New fields |
| HTTP and MCP ([docs/api.md](docs/api.md)) | Remove or rename a route, operation, tool or field. Add a required argument. Return another error code for the same failure | New operations, optional arguments and fields |
| Database and `~/.agentboard` | Any change of the schema, or a moved file | New files |
| Environment variables, `config.json` | Remove or rename one | New ones |

A new version always opens the board of every older version and upgrades it. After that, an older
version refuses to open the board. So every change of the schema needs a 0.Y.0, and its changelog
must tell people two things:

1. Make a copy of the board before you update.
2. Run `npx @petroud/agentboard setup` again after you update. The agents' hooks use their own copy of
   the program in `~/.agentboard/bin`.

Text for people can change at any time. That covers the web UI, the messages in Slack and Discord,
and any output without `--json`. A higher minimum Rust version needs a 0.Y.0, but it does not count
as a break.

Only the newest version gets fixes.

## Make a release

1. Set the version. Look at the changes first with `--dry-run`.

   ```sh
   git switch main && git pull
   scripts/bump.sh --dry-run 0.2.0
   scripts/bump.sh 0.2.0
   ```

   The script changes `Cargo.toml`, `Cargo.lock`, `npm/package.json`, `server.json` and the plugin. It
   also gives the "Unreleased" section of `CHANGELOG.md` its number and date.

2. Read that section of the changelog again. It becomes the text of the release.

3. Open a pull request.

   ```sh
   git switch -c release-0.2.0
   git commit -am "Release 0.2.0"
   git push -u origin release-0.2.0
   gh pr create --fill
   ```

4. Wait until CI passes. Then merge the pull request.

5. If you changed the build, the launcher or the workflow itself, do a dry run. It builds and tries
   everything, and it publishes nothing.

   ```sh
   gh workflow run release.yml --ref main
   ```

6. Tag the merged commit.

   ```sh
   git switch main && git pull
   git tag -a v0.2.0 -m "Agent Board 0.2.0"
   git push origin v0.2.0
   gh run watch "$(gh run list --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
   ```

7. Try what people will get.

   ```sh
   npx @petroud/agentboard@0.2.0 --version
   curl -fsSL https://raw.githubusercontent.com/petroud/agentboard/main/install.sh | sh
   docker run --rm --entrypoint agentboard ghcr.io/petroud/agentboard:0.2.0 --version
   ```

A pre-release works the same way with a version like `0.2.0-rc.1`. It uses the "Unreleased" notes and
leaves them where they are. GitHub marks it as a pre-release, npm gets it under the tag `next`, and it
never becomes `latest`. The MCP registry does not get it.

### What the workflow does

`.github/workflows/release.yml` does these steps in this order. If a step fails, the steps after it
do not start.

1. **Check.** The tag, the version files and the changelog must agree, and the tag must be on `main` or
   on a `release/` branch. The tests must pass, and the crate must build from its own package.
2. **Build** for Linux (x64 and arm64, static), macOS (x64 and arm64) and Windows (x64).
3. **Try** the archives on five kinds of machine. `scripts/try-release.mjs` installs them with `npx`
   from the packed npm file and with `install.sh`. Then it connects an agent in a scratch home, claims
   a task and disconnects the agent again.
4. **Create the GitHub release** with the archives and `SHA256SUMS`. The workflow signs a statement (a
   build-provenance attestation) that it built them from this commit.
5. **Publish** to npm, crates.io, ghcr.io and the MCP registry. Each one waits for its own repository
   variable. The npm package contains the checksums of the archives, and the launcher runs only a
   download that matches.

You can do step 3 on your own machine before you tag. Put the five archives and `SHA256SUMS` in `dist/`,
then run `node scripts/prepare-npm.mjs dist/SHA256SUMS && node scripts/try-release.mjs dist`.

### Release from your own machine

If GitHub does not start jobs, one Linux machine can build and publish a release. Nothing then runs the
Mac and Windows programs before people do, and there is no signed statement about who built the files.
So use this way for a release candidate, and say in its notes what nobody has tried.

1. Run the steps of `.github/workflows/ci.yml` on that machine.
2. Build from the tagged commit, then try the result.

   ```sh
   git tag -a v0.2.0-rc.1 -m "Agent Board 0.2.0-rc.1"
   git switch --detach v0.2.0-rc.1
   scripts/build-release.sh dist
   node scripts/prepare-npm.mjs dist/SHA256SUMS
   node scripts/try-release.mjs dist
   ```

3. Publish the tag, the files and the npm package.

   ```sh
   git push origin v0.2.0-rc.1
   scripts/release-notes.sh 0.2.0-rc.1 > notes.md
   gh release create v0.2.0-rc.1 dist/* --verify-tag --prerelease --title v0.2.0-rc.1 --notes-file notes.md
   (cd npm && npm publish --tag next --provenance=false)
   ```

### When it fails

- **The GitHub release does not exist yet.** Nobody has seen the version. Delete the tag with
  `git push --delete origin v0.2.0 && git tag -d v0.2.0`, fix the problem and tag again. If tag
  protection stops you, give yourself an exception first.
- **The GitHub release exists.** The version number is used up. If the cause was temporary, use "Re-run
  failed jobs". If not, fix it and release the next patch version. Never move a published tag.

## Configure it once

npm and crates.io accept releases from this workflow without a stored token. They call this trusted
publishing. The package must exist before you can configure it, so you publish the first version, a
release candidate, by hand.

1. **Make the repository public.** Before that, nobody can download a release, npm refuses to publish
   with provenance, and GitHub offers no attestations.

2. **Protect the repository** in its settings:
   - Rules, `main`: require a pull request and the check "CI passed".
   - Rules, tags `v*`: only maintainers can create them, and nobody can change or delete them.
   - General, Releases: enable immutable releases.
   - Environments `npm`, `crates-io` and `mcp-registry`: only tags `v*` can use them. If you want to
     confirm each release, add yourself as a required reviewer.
   - Security: enable private vulnerability reports.
   - General: enable Discussions.

3. **Create the labels** that the issue forms and CI use.

   ```sh
   gh label create full-ci --description "Run CI on macOS and Windows too"
   gh label create connector --description "Slack, Discord and other chat apps"
   gh label create agent --description "Support for a coding agent"
   ```

4. **Release `0.1.0-rc.1`** as described above. The repository variables do not exist yet, so the
   workflow stops after the GitHub release.

5. **Publish that version by hand**, from exactly that tag. First turn on two-factor authentication on
   npm, or it answers 403. A laptop cannot prove where it built the package, so npm needs
   `--provenance=false`. npm needs a few minutes before other people can install a new package.

   ```sh
   git switch --detach v0.1.0-rc.1
   gh release download v0.1.0-rc.1 --pattern SHA256SUMS --dir dist
   node scripts/prepare-npm.mjs dist/SHA256SUMS
   npm login
   (cd npm && npm publish --tag next --provenance=false)
   cargo login
   cargo publish --locked
   ```

6. **Tell npm and crates.io to trust the workflow.** Do this only when `0.1.0` is ready. npm removes the
   setting again if no release uses it **within 48 hours**. You need npm 11.15 or later and two-factor
   authentication on your account.

   ```sh
   npm trust github @petroud/agentboard --repo petroud/agentboard --file release.yml --env npm --allow-publish
   ```

   On crates.io, open the crate, then Settings, Trusted Publishing, Add. Enter the owner `petroud`, the
   repository `agentboard`, the workflow `release.yml` and the environment `crates-io`. The MCP registry
   needs no setting: it accepts this repository for every name that starts with `io.github.petroud/`.

7. **Allow the workflow to publish.**

   ```sh
   gh variable set PUBLISH_NPM --body true
   gh variable set PUBLISH_CRATES --body true
   gh variable set PUBLISH_IMAGE --body true
   gh variable set PUBLISH_MCP --body true
   ```

8. **Release `0.1.0`.**

9. **Check that the image is public.** Open the package `agentboard` on your GitHub profile. If it is
   private, choose Package settings, Change visibility.

10. **Close the other way in.** On npm, open the package's publishing access, require two-factor
    authentication and disallow tokens. On crates.io, allow only trusted publishing. Then revoke the
    token from step 5.

Sources: [npm trusted publishers](https://docs.npmjs.com/trusted-publishers),
[`npm trust`](https://docs.npmjs.com/cli/v11/commands/npm-trust),
[crates.io trusted publishing](https://crates.io/docs/trusted-publishing),
[MCP registry](https://modelcontextprotocol.io/registry/github-actions).

## Check a download

```sh
gh release download v0.2.0 --repo petroud/agentboard \
  --pattern agentboard-x86_64-unknown-linux-musl.tar.gz --pattern SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify agentboard-x86_64-unknown-linux-musl.tar.gz --repo petroud/agentboard
```

The checksum shows that the file arrived whole. The attestation shows that this repository's release
workflow built it. On macOS, use `shasum -a 256` in place of `sha256sum`. To check the image:

```sh
gh attestation verify oci://ghcr.io/petroud/agentboard:0.2.0 --repo petroud/agentboard
```

## When a release is bad

**If you can fix it in hours**, release a new patch version. If `main` already has work that is not
ready, branch from the release instead:

```sh
git switch -c release/0.2 v0.2.0
git push -u origin release/0.2
```

1. Bring the fix to that branch with a pull request. If the fix is on `main` already, use
   `git cherry-pick -x`.
2. Run `scripts/bump.sh 0.2.1` on that branch.
3. Tag the merged commit of `release/0.2`.
4. Copy the changelog section to `main`.

**If the fix takes days**, send people back to the last good version, here 0.1.9:

```sh
npm deprecate @petroud/agentboard@0.2.0 "Loses messages, use 0.1.9"
npm dist-tag add @petroud/agentboard@0.1.9 latest
cargo yank --version 0.2.0 agentboard
gh release edit v0.1.9 --latest
docker buildx imagetools create -t ghcr.io/petroud/agentboard:latest ghcr.io/petroud/agentboard:0.1.9
```

Say so at the top of the release's notes (`gh release edit v0.2.0 --notes-file …`). Leave the release and
its files where they are, because everyone who already has that npm version downloads from it. If the
bad release changed the database, tell people how to go back to the copy they made before it.

**If it is a security problem**, publish an advisory together with the fix (Security, Advisories). Only
if the files themselves do harm, remove them:

1. Delete the release and the image version.
2. Run `npm unpublish @petroud/agentboard@0.2.0`. npm allows this for 72 hours. After that, ask npm
   support.
3. Yank the crate. crates.io cannot delete a version.
