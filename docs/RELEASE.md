# Preparing a Tessera release

Tessera is a fork of Zellij, built on the excellent work of its authors and
contributors. Release artifacts must carry the original MIT notice and the
applicable [third-party notices](../THIRD_PARTY_LICENSES.md).

The fork lives at [jsco2t/tessera](https://github.com/jsco2t/tessera).

## Verify locally

From the repository root, use the pinned Rust toolchain and build the intended
features and target:

```sh
cargo build --locked --release --bin tessera
cargo fmt --all -- --check
cargo xtask test
target/release/tessera --version
target/release/tessera --help
```

Use an isolated configuration and runtime directory to smoke-test launching,
creating a pane, detaching and reattaching. Check generated completions and man
pages from this binary, so their command names match the release:

```sh
target/release/tessera setup --generate-completion bash
target/release/tessera setup --generate-man-pages /tmp/tessera-man
```

Review `.github/workflows/release.yml`, installer metadata and archive contents
for the chosen target. `cargo xtask ci build-release` builds a native release;
`cargo xtask ci cross <target-triple>` is available for configured cross targets.
On Linux, run `make test-packaging` to verify the CLI package stages and
extracts with the expected files and license notice.

## Publishing requires separate maintainer work

Before publishing, select available package names and arrange registry access.
Confirm version numbers and dependency resolution against the intended registry
before using any publishing workflow. Review the actual `cargo xtask publish
--help` behavior before invoking it; publishing and pushing are external actions.

Release hosting, package recipes, installer feeds, signing or notarization, and
fork-specific screenshots or documentation all
need separate maintainer coordination. The migration guide lists those
[external follow-ups](MIGRATION.md#external-follow-ups).
Upstream releases and package recipes remain upstream references rather than
Tessera downloads.
