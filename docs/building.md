# Building Paddock from source

Paddock is a native Rust app (GPUI) in `native/`. Install Rust with [rustup](https://rustup.rs); the toolchain version is pinned in `native/rust-toolchain.toml` and installs itself on the first build. On macOS you also need the Xcode Command Line Tools (`xcode-select --install`).

## macOS

```bash
make native-mac            # builds native/target/mac/Paddock Native.app
make native-mac-install    # builds it and installs it to /Applications
make native-mac-dmg        # builds a .dmg in native/target/mac/
```

`native-mac-install` refuses to replace a running copy: quit Paddock Native first. Running terminals are kept by the background daemon, and the new app reattaches to them.

## Windows

The Windows build is cross-compiled from WSL with `cargo-xwin` and clang 18:

```bash
make native-release-win    # release executables
make native-installer      # NSIS installer in native/target/installer/
```

The **Native Windows** GitHub Actions workflow builds the executables and the installer and tests the install on a clean Windows runner. Pushing a `v*` tag runs the **Release** workflow, which also builds the macOS .dmg files (Apple Silicon and Intel) and publishes all three installers as the latest GitHub release; pushing a `release/*` branch runs the same builds without publishing.

## Development

```bash
make native-dev            # build and test (Linux and macOS, without the window layer)
make native-lint           # formatting and clippy
```

The installers aren't code-signed yet.

## The Electron version

Paddock was first built on Electron (Theia). That code was removed from `main`; its last state is the tag `electron-final` (`git checkout electron-final`), and its last release is v0.1.3.
