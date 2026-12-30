## What this changes

<!-- One fix or one feature per pull request. Link the issue if there is one. -->

## How it was tested

<!-- The test that fails without the change, and anything you checked by hand. -->

## Checklist

- [ ] `cargo test --workspace` passes
- [ ] `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- --deny warnings` pass
- [ ] Changes to `action.yml`, the scripts or the examples are covered by `tests/act/run.sh`
- [ ] A new or changed input is in `inputs.rs`, `action.yml` and the README
- [ ] `CHANGELOG.md` has a line under `[Unreleased]`
- [ ] A new tool or a wider default is described in `docs/security.md`
- [ ] No key, token or private data in code, tests, logs or screenshots
- [ ] I have not bumped any version numbers
