# Taishen IME for macOS

This experimental input source runs the Taishen engine locally. Rust manages
the input session and NSH windows. Two Swift bridges connect InputMethodKit
and macOS services to the Rust host.

## Build

Use macOS 14 or newer, Xcode command-line tools with the macOS SDK and Swift
compiler, Rust 1.97 or newer, and a signing identity with its private key in
the login keychain. The script builds for the machine's native architecture.
It selects an Apple Development identity by default. Set `TAISHEN_SIGN_ID`
to choose a particular identity.

Download the `taishen-dict` release asset matching the version in
[`resources/VERSION.json`](../../resources/VERSION.json). Extract it into a
separate directory, with `system_dict.db` directly inside. Keep the matching
indexes and language models together. Neural reranking requires
`lm/neural_lm.bin`. Run from the repository root:

```sh
TAISHEN_RESOURCE_DIR="/path/to/extracted/dictionary" platform/macos/package.sh
```

The script produces `platform/macos/dist/TaishenIME.app`.
`TAISHEN_BUILD_DIR` selects the intermediate build directory.

## Install and select

Run these commands in the logged-in desktop session:

```sh
platform/macos/dist/TaishenIME.app/Contents/MacOS/TaishenIME --install
"/Library/Input Methods/TaishenIME.app/Contents/MacOS/TaishenIME" --status
```

The installer requests administrator authorization to copy the signed bundle
to `/Library/Input Methods`, then registers and enables the input source for
the current user. Select **Taishen IME** from the macOS input menu. Opening
the app directly starts the input method service. To remove the installation:

```sh
"/Library/Input Methods/TaishenIME.app/Contents/MacOS/TaishenIME" --uninstall
```
