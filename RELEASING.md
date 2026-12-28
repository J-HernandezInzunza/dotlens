# Releasing dotlens

Releases are cut from `main`. A `v<version>` tag runs `.github/workflows/release.yml`: it checks
the tag against the version in `Cargo.toml`, runs CI, builds a tarball for each target and creates
a **draft** GitHub Release with the tarballs and their `.sha256` files. Publishing the draft runs
`.github/workflows/tap.yml`, which writes `Formula/dotlens.rb` in
[J-HernandezInzunza/homebrew-tap](https://github.com/J-HernandezInzunza/homebrew-tap) from
`packaging/homebrew/dotlens.rb.in`.

A pre-release (a version with a `-`, like `0.2.0-rc.1`) is marked as one and never reaches the tap.

Targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`.

## Once: the release environment

In the repository's **Settings → Environments**, create `release` with the secret `TAP_TOKEN`: a
fine-grained token with contents read and write on `homebrew-tap` only. When it expires, the tap
job fails on push; make a new one and re-run the job.

## Each release

1. **The version PR.** On a branch from `main`, set `version` under `[workspace.package]` in
   `Cargo.toml` and the same version for the two crates under `[workspace.dependencies]`, run
   `cargo build` so `Cargo.lock` follows, and open a PR. Merge it when CI is green and
   `cargo publish --workspace --dry-run` passes. If the screen changed since the last release,
   retake the images in the same PR ([demos/README.md](demos/README.md#images)). The tools site
   reads `assets/icon.png` from the tag, so keep it at that path.
2. **Tag.** From the merged `main`:

   ```sh
   git switch main && git pull --ff-only
   git tag v0.1.0
   git push origin v0.1.0
   ```

3. **Publish.** When the release workflow finishes, open the draft under **Releases**, check the
   notes and the eight files (four tarballs, four `.sha256`), and publish it. The tap workflow
   updates the formula; check it with:

   ```sh
   brew update && brew install j-hernandezinzunza/tap/dotlens && dotlens --version
   ```

4. **crates.io.** From the tagged commit, with a token from `cargo login`:

   ```sh
   cargo publish --workspace
   ```

   It publishes `dotlens-core`, `dotlens-tui` and `dotlens`, in that order. A published version
   can't be replaced or deleted, only yanked, so this comes last. Pre-releases skip it.

## Checking the formula template

`scripts/test-render-formula.sh` runs in CI. To see what a release would write:

```sh
scripts/render-formula.sh 0.1.0 <folder with the .sha256 files>
```
