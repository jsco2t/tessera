# Installing and packaging Tessera

Install this fork from its checkout:

```sh
cargo install --path . --locked
tessera --version
```

The current repository is [jsco2t/tessera](https://github.com/jsco2t/tessera).
The source package and command are named `tessera`.
This rename does not register a Cargo package, Homebrew formula, Linux package,
winget ID or other external distribution. Check the fork's release assets before
choosing a prebuilt artifact; availability is a separate release action.

Existing packages called `zellij`, `zellij-git` or `Zellij.Zellij`, and the launch
script at zellij.dev, distribute **upstream Zellij**. They do not install this
Tessera fork. Do not substitute a guessed Tessera package name in an installation
command. Read [migration](MIGRATION.md) before reusing an upstream configuration
or replacing an older installation.

## Local packaging

The root Cargo manifest describes Debian installation paths for the Tessera
binary and documentation. CI builds CLI archives and a Windows MSI that
adds `tessera.exe` to the chosen install scope's `PATH`. Packagers must
confirm target dependencies, artifact contents and platform integration before
publishing a package. Internal `zellij-*` crates keep their source names and
require separate registry coordination if they are to be published.

See [release preparation](RELEASE.md) for build commands and artifact checks.
