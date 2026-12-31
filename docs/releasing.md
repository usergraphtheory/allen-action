# Releasing

Releases are made by [`release.yml`](../.github/workflows/release.yml) when a version tag is pushed. Nothing is built or uploaded by hand.

## Before the first release

One-time repository settings:

- **Settings > Actions > General**: allow actions to run. Nothing else is needed for the workflows in this repository.
- **Settings > Rules**: protect `main`, and protect tags matching `v*` so that only maintainers can create them.
- **Settings > General > Releases**: turn on immutable releases if your plan offers them. A published release's files then cannot be replaced.
- Add the secret `OPENROUTER_API_KEY` and run the [Live check](../.github/workflows/live.yml) workflow once. It is the only test that uses the real API.

## Making a release

1. Set `version` in `Cargo.toml` (`[workspace.package]`) and run `cargo check` so that `Cargo.lock` follows.
2. In `CHANGELOG.md`, rename `[Unreleased]` to the version with today's date, start a new empty `[Unreleased]`, and add the version to the links at the end of the file.
3. Open a pull request with those changes. Merge it when CI is green.
4. Tag the merge commit and push the tag:

   ```bash
   git tag v0.2.0
   git push origin v0.2.0
   ```

The workflow then:

1. checks that the tag names the version in `Cargo.toml`,
2. writes the licenses of every crate in the binary (`scripts/third-party-licenses.sh`),
3. tests and builds on four runners: Linux x86-64 and arm64 (on Ubuntu 22.04, so the binaries need glibc 2.35 or newer), macOS on Apple silicon and on Intel,
4. packages each binary with `scripts/package.sh` and writes its SHA-256 checksum,
5. attests the build provenance of each archive,
6. creates the GitHub release with the archives and checksums,
7. moves the major version tag (`v0`) to the new release.

The major tag moves last. A workflow that uses `@v0` never sees a version whose binaries are not there yet.

If a build fails, nothing is published. Fix the problem, delete the tag, and tag again.

GitHub is retiring the Ubuntu 22.04 runner images: they are deprecated since 17 September 2026 and are removed on 17 April 2027, announced in [actions/runner-images](https://github.com/actions/runner-images). From then on the Linux builds have to run on a newer image, which raises the glibc the binaries need (2.39 on Ubuntu 24.04). Change the build matrix in `release.yml` and the requirement stated in the README together.

## Verifying a release

Each archive has a checksum next to it and a build provenance attestation that ties it to this repository's release workflow and the tagged commit.

```bash
sha256sum --check allen-action-v0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256
gh attestation verify allen-action-v0.1.0-x86_64-unknown-linux-gnu.tar.gz \
  --repo usergraphtheory/allen-action
```

The install script checks the checksum on every download. It does not check the attestation.

## After a release

The examples and the test workflows pin actions by commit, and Dependabot only updates the files under `.github/workflows/`. When it bumps `actions/checkout` there, make the same change in `examples/` and `tests/act/workflows/`.

When Allen publishes a new version: update the `allen-*` versions in `Cargo.toml`, run `cargo update`, then the full test suite and the Live check. Allen's changelog says what changed in its tools and its wire format; the mock may need to follow.
