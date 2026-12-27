# Contributing to mcp-rs

Thank you for your interest in contributing to mcp-rs! Bug reports, ideas, documentation fixes and code are all welcome.

## Before you start

- Look through the [open issues](https://github.com/n-takatsu/mcp-rs/issues) first. For a larger change, open an issue (or comment on the existing one) before writing the code, so we can agree on the approach
- What is planned is in the [ROADMAP](./ROADMAP.md) and the [milestones](https://github.com/n-takatsu/mcp-rs/milestones)
- The user documentation is in [`website/docs`](./website/docs) (published at <https://n-takatsu.github.io/mcp-rs/>)

## Reporting security issues

Do not open a public issue for a vulnerability. Report it privately with [GitHub's private vulnerability reporting](https://github.com/n-takatsu/mcp-rs/security/advisories/new) instead.

## Prerequisites

- Rust: the version in `rust-version` in [`Cargo.toml`](./Cargo.toml) or later (see [MSRV](#minimum-supported-rust-version-msrv))
- Git
- Optional, for the tests that run plugins in containers: Docker (and `kubectl` with a cluster for the Kubernetes tests). The tests that need them are skipped or ignored without them, and CI runs them

## Development setup

1. Fork the repository on GitHub, then clone your fork:

   ```sh
   git clone https://github.com/<your-account>/mcp-rs.git
   cd mcp-rs
   ```

2. Create a branch from `develop` (the default branch; `main` is updated by releases):

   ```sh
   git switch develop
   git switch -c feature/<issue-number>-<short-name>
   ```

   Use `fix/...` for bug fixes and `docs/...` for documentation only.

3. Build and run the tests to check that everything works:

   ```sh
   cargo build
   cargo test --all-features
   ```

## Checks before you open a pull request

CI runs these checks, so run them first:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --all-targets -- -D warnings
cargo test --all-features
```

Clippy runs with all features and with the default features, because some warnings appear only in one of them. These commands also check the tests (`--all-targets`), which is stricter than CI (it checks the library only, and allows `clippy::double_must_use`); code that passes them passes CI.

- New behavior needs tests, and a fixed bug needs a test that fails without the fix
- The default features include the database backends and the OS credential store (`os-keyring`). If you change code behind a feature, also check that the crate builds without it, for example `cargo check --no-default-features`
- Do not commit secrets (API keys, passwords, tokens), even in tests or examples. Use obviously fake values

### Minimum supported Rust version (MSRV)

The MSRV is `rust-version` in `Cargo.toml`. As a rule of thumb, it is two releases behind the current stable (#516). When raising it, change `rust-version` in `Cargo.toml` and `FROM rust:X.Y` in `Dockerfile` in the same PR; the `msrv` job in CI checks that they match and that the code compiles with that version on Ubuntu and Windows.

## Pull requests

1. Open the pull request against `develop`
2. Describe what changes and why, how you checked it, and what you did not check. Link the issue with `Closes #123` (or `Refs #123` when the issue has more to do)
3. Update in the same pull request:
   - [`CHANGELOG.md`](./CHANGELOG.md): add an entry under `## [Unreleased]` (entries are written in Japanese; write in English if you prefer, and it will be translated)
   - The documentation in [`website/docs`](./website/docs) when you change behavior, options, or the config file
   - The help text of the command when you change a command's options
4. Keep a pull request to one topic: one feature, with its tests and documentation. Related small issues can go in one pull request (list a `Closes #123` for each). Split unrelated changes, and breaking from non-breaking changes, into separate pull requests

Every pull request is reviewed automatically (CodeRabbit) and by the maintainer. Please answer each review comment: fix it, or say why not.

## Commit messages

Start the message with the kind of change, then a short description:

- `feat: add plugin keyring set`
- `fix: keep the comments when removing a plugin`
- `docs: explain network = "allowlist"`
- `test: cover a plugin without a name`
- `refactor:`, `chore:`, `ci:` for other changes

Mention the issue number when there is one.

## Releasing (maintainers)

1. Merge the release pull request (version, `CHANGELOG.md`, `RELEASE_NOTES.md`) into `main`
2. Tag the merge commit and push the tag: `git tag -a vX.Y.Z -m "Release vX.Y.Z" <commit>`, then `git push origin vX.Y.Z`
3. Create the GitHub release **as a draft**: `gh release create vX.Y.Z --draft --verify-tag --title "Release vX.Y.Z" --notes-file <notes>`. Do not publish it by hand: the install scripts use the latest published release, and fail while it has no files
4. The `Release Binaries` workflow attaches the files, publishes the release, and then registers it in the MCP Registry. If it fails, fix the cause and run its failed jobs again
5. Merge `main` back into `develop` with a pull request
6. Submit the release to winget: download the `-winget.zip` file of the release, run `packaging/winget/make-manifest.ps1` with it, check the result with `winget validate --manifest <folder>`, and open a pull request to [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) that adds the three files under `manifests/n/NTakatsu/McpRs/X.Y.Z/`. This is done by hand, so that no token that can write to other repositories is stored in this one

## Reporting bugs and requesting features

Use the [issue forms](https://github.com/n-takatsu/mcp-rs/issues/new/choose):

- **Bug report**: the mcp-rs version (`mcp-rs --version`), your OS, how you start mcp-rs (MCP client, stdio or HTTP mode), steps to reproduce, what you expected and what happened, and relevant logs or error messages (remove passwords and tokens first). `mcp-rs check` output often helps
- **Feature request**: the problem you want to solve, the solution you propose, and the alternatives you considered

## Questions

Open an issue, or join the discussion in an existing one.

## Code of conduct

This project follows the [Rust Code of Conduct](https://www.rust-lang.org/policies/code-of-conduct). Please be respectful and inclusive in all interactions.

## License

By contributing to mcp-rs, you agree that your contributions are licensed under the same license as the project (MIT OR Apache-2.0).
