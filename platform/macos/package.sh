#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ENGINE_DIR="$REPO_ROOT/engine"
APP="$SCRIPT_DIR/dist/TaishenIME.app"
BUILD_DIR="${TAISHEN_BUILD_DIR:-$SCRIPT_DIR/.build}"

if [[ "${1:-}" == "clean" ]]; then
    rm -rf "$APP" "$SCRIPT_DIR/.build"
    exit 0
fi

case "$(uname -m)" in
    arm64) RUST_TARGET="aarch64-apple-darwin"; SWIFT_ARCH="arm64" ;;
    x86_64) RUST_TARGET="x86_64-apple-darwin"; SWIFT_ARCH="x86_64" ;;
    *) echo "Unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

SIGN_ID="${TAISHEN_SIGN_ID:-}"
if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="$(security find-identity -v -p codesigning \
        | awk '/"Apple Development: / && !found { print $2; found = 1 }')"
fi
# "-" = ad-hoc 签名：给没有证书的 CI/测试构建用。产物未公证，
# 首次运行需要在系统设置里允许，或 xattr -dr com.apple.quarantine。
if [[ -z "$SIGN_ID" ]]; then
    echo "Set TAISHEN_SIGN_ID to a certificate, or TAISHEN_SIGN_ID=- for an ad-hoc build." >&2
    exit 1
fi

echo "==> [1/4] Building the macOS system bridge"
export MACOSX_DEPLOYMENT_TARGET="$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' \
    "$SCRIPT_DIR/Resources/Info.plist")"
BRIDGE_DIR="$BUILD_DIR/bridge"
mkdir -p "$BRIDGE_DIR"
BRIDGE="$BRIDGE_DIR/libTaishenSystemBridge.a"
xcrun --sdk macosx swiftc -O -whole-module-optimization -parse-as-library -emit-library -static \
    -module-name TaishenSystemBridge -target "$SWIFT_ARCH-apple-macos$MACOSX_DEPLOYMENT_TARGET" \
    -module-cache-path "$BRIDGE_DIR/modules" -I "$SCRIPT_DIR/Sources/TaishenHostC" \
    -o "$BRIDGE" "$SCRIPT_DIR"/Sources/TaishenIME/*.swift
SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
export SDKROOT
SWIFT_RUNTIME="$(xcrun swiftc -print-target-info | /usr/bin/plutil -extract paths.runtimeLibraryPaths.0 raw -o - -)"

echo "==> [2/4] Building the Rust input method and NSH ($RUST_TARGET)"
cargo rustc --manifest-path "$SCRIPT_DIR/nsh/Cargo.toml" --locked --release \
    --target "$RUST_TARGET" --target-dir "$BUILD_DIR/rust" --bin taishen-ime -- \
    -L "native=$SWIFT_RUNTIME" -L "native=$SDKROOT/usr/lib/swift" \
    -C "link-arg=-Wl,-force_load,$BRIDGE" \
    -C "link-arg=-Wl,-rpath,$SWIFT_RUNTIME" \
    -l framework=Carbon -l framework=Security -l framework=AVFoundation
BIN="$BUILD_DIR/rust/$RUST_TARGET/release/taishen-ime"

echo "==> [3/4] Assembling the app bundle"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

/usr/bin/install -m 755 "$BIN" "$APP/Contents/MacOS/TaishenIME"
/usr/bin/install -m 644 "$SCRIPT_DIR/Resources/Info.plist" "$APP/Contents/Info.plist"
/usr/bin/install -m 644 "$REPO_ROOT/LICENSE" "$REPO_ROOT/resources/THIRD-PARTY-NOTICES.txt" \
    "$SCRIPT_DIR/Resources/NSH-LICENSE-APACHE.txt" "$APP/Contents/Resources/"
ICON_SOURCE="$SCRIPT_DIR/Resources/taishen.pdf"
ICON_DIGEST="$(/usr/bin/shasum -a 256 "$ICON_SOURCE" | awk '{print substr($1, 1, 12)}')"
ICON_NAME="taishen-$ICON_DIGEST.pdf"
/usr/bin/install -m 644 "$ICON_SOURCE" "$APP/Contents/Resources/$ICON_NAME"
for key in CFBundleIconFile tsInputMethodIconFileKey; do
    /usr/libexec/PlistBuddy -c "Set :$key $ICON_NAME" "$APP/Contents/Info.plist"
done
for key in tsInputModeMenuIconFileKey tsInputModeAlternateMenuIconFileKey tsInputModePaletteIconFileKey; do
    /usr/libexec/PlistBuddy -c "Set :ComponentInputModeDict:tsInputModeListKey:com.taishen.inputmethod.TaishenIME.Hans:$key $ICON_NAME" \
        "$APP/Contents/Info.plist"
done
for locale in en zh-Hans zh-Hant; do
    mkdir -p "$APP/Contents/Resources/$locale.lproj"
    for strings in InfoPlist.strings Localizable.strings; do
        /usr/bin/install -m 644 "$SCRIPT_DIR/Resources/$locale.lproj/$strings" \
            "$APP/Contents/Resources/$locale.lproj/$strings"
    done
done

VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ENGINE_DIR/Cargo.toml")"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"

RES="${TAISHEN_RESOURCE_DIR:-$REPO_ROOT/resources}"
/usr/bin/install -p -m 644 "$RES/system_dict.db" "$APP/Contents/Resources/"
if [[ ! -f "$RES/lm/neural_lm.bin" ]]; then
    echo "Neural reranking unavailable: $RES/lm/neural_lm.bin is missing." >&2
fi
for name in bigram.db bigram.db.bin common.db system_dict.db.bin polyphone_misread.txt domains/domains.db domains/domains.db.bin lm/lm_ours.bin lm/neural_lm.bin; do
    if [[ -f "$RES/$name" ]]; then
        destination="$APP/Contents/Resources/$name"
        mkdir -p "$(dirname "$destination")"
        /usr/bin/install -p -m 644 "$RES/$name" "$destination"
    fi
done

echo "==> [4/4] Signing the app bundle"
codesign --force --options runtime \
    --entitlements "$SCRIPT_DIR/Resources/TaishenIME.entitlements" \
    --sign "$SIGN_ID" "$APP"
codesign --verify --strict "$APP"

echo "Built $APP"
echo "Install from the signed-in macOS desktop session without sudo:"
printf '  %q --install\n' "$APP/Contents/MacOS/TaishenIME"
