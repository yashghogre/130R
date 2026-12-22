# Releasing

This page describes how maintainers publish a 130R release to GitHub Releases
and npm. The repository slug used by the scripts, README and npm package is
`yashghogre/130R`.

## Version and tag

- The version lives in `Cargo.toml` (`[workspace.package] version`) and in
  `npm/package.json`. Bump both together; the Rust test
  `npm_package_metadata_matches_the_workspace_version` checks that they match.
- Tag the release commit `v<version>`, for example `v0.1.0`. The release
  workflow fails if the tag does not match `Cargo.toml` or `npm/package.json`.
- npm versions are permanent. Never reuse a version once it is published.

## What the release workflow does

`.github/workflows/release.yml` runs on every `v*` tag:

1. Runs the seven full-race engine tests listed in
   `scripts/full-race-tests.regex`, which ordinary PR CI skips. This step fails
   if it takes longer than 10 minutes.
2. Builds the macOS arm64 binary `130r` from source on `macos-latest`.
3. Packages `130r`, `README.md`, `LICENSE-MIT` and `LICENSE-APACHE`, and
   uploads `130r-aarch64-apple-darwin.tar.gz` with its `.sha256` to the GitHub
   Release.
4. Stages the npm package with the binary, `README.md`, both code licences and
   `ODbL-1.0.txt`, then publishes it to npm with trusted publishing (OIDC). It
   skips the publish when `130r@<version>` already exists on npm.

The workflow needs `contents: write` for the GitHub Release and `id-token:
write` for npm OIDC. It needs no npm token once trusted publishing is
configured. The npm package supports macOS on Apple Silicon only in v0.1.0;
other platforms are refused by npm (`EBADPLATFORM`).

The tracked `npm/` folder holds only `package.json` and `ODbL-1.0.txt`; the
binary, `README.md` and the code licence files are copied in from the
repository root when staging the package.

## Before the first publish

1. Create the public GitHub repository `yashghogre/130R`. If the slug differs,
   change it in `install.sh`, `README.md`, `npm/package.json`,
   `docs/releasing.md` and the repository check in the release workflow
   together. Trusted publishing and npm provenance require a public repository.
2. Push `main` through a pull request and make sure the `CI` workflow passes.
3. Build and stage the npm package locally, then publish `0.1.0` by hand:

   ```sh
   stage="$(mktemp -d)"
   cargo build --release --locked --bin 130r --target aarch64-apple-darwin
   cp npm/package.json npm/ODbL-1.0.txt "$stage/"
   cp target/aarch64-apple-darwin/release/130r "$stage/130r"
   cp README.md LICENSE-MIT LICENSE-APACHE "$stage/"
   chmod 0755 "$stage/130r"
   npm login
   (cd "$stage" && npm publish --access public)
   ```

   `npm publish` asks for two-factor authentication. This claims the `130r`
   package name and publishes `130r@0.1.0`. When the release workflow later
   runs for `v0.1.0`, it sees the version on npm and skips the npm publish.
4. Push the `v0.1.0` tag. The workflow creates the GitHub Release and skips the
   npm publish because `0.1.0` is already published. If you tag before the
   manual npm publish, re-run the failed job afterwards; re-runs are safe.
5. Before publishing the next version, configure the trusted publisher on
   npmjs.com: package **130r** → **Settings** → **Trusted publishing** → GitHub
   Actions, with user `yashghogre`, repository `130r`, workflow `release.yml`
   and the `npm publish` action allowed. With npm 11.15 or newer you can run
   `npm trust github 130r --repo yashghogre/130R --file release.yml
   --allow-publish` instead. The package must already exist on npm. A new
   trusted publisher configuration expires if no CI publish succeeds within 2
   days, so create it when the next release tag is ready.
6. Bump the version in `Cargo.toml` and `npm/package.json`, commit, push, and
   tag `v<version>`. The workflow now publishes both the GitHub Release and the
   npm package, with npm provenance generated automatically for the public
   repository.

After the trusted publisher is configured, later releases only need the version
bump, commit and tag.

If trusted publishing cannot be configured, create an npm access token with
publish permission for `130r`, add it as the `NPM_TOKEN` repository secret, and
pass `NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}` to the "Publish npm package"
step. Prefer trusted publishing with provenance when possible.

## Local package check

You can test the npm package without publishing it. From the repository root:

```sh
version="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n1)"
stage="$(mktemp -d)"
cargo build --release --locked --bin 130r --target aarch64-apple-darwin
cp npm/package.json npm/ODbL-1.0.txt "$stage/"
cp target/aarch64-apple-darwin/release/130r "$stage/130r"
cp README.md LICENSE-MIT LICENSE-APACHE "$stage/"
chmod 0755 "$stage/130r"
(cd "$stage" && npm pack --dry-run)
(cd "$stage" && npm pack)
npm install --prefix "$stage/prefix" "$stage/130r-$version.tgz"
"$stage/prefix/node_modules/.bin/130r" --version
npx --yes --package "$stage/130r-$version.tgz" 130r --version
```

The tarball should contain `package.json`, `130r`, `README.md`, `LICENSE-MIT`,
`LICENSE-APACHE` and `ODbL-1.0.txt`. `130r --version` should print
`130r <version>`.

## Other distribution channels

Homebrew cask, mise, eget and ubi can reuse the same GitHub Release archive
later. crates.io and cargo-binstall are skipped: the crate name starts with a
digit and the game is a large compile.
