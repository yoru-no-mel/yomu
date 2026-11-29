#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

profile="${1:-release}"
case "$profile" in
    release) cargo build --locked --release --bin yomu ;;
    debug) cargo build --locked --bin yomu ;;
    *) echo "Usage: $0 [release|debug]" >&2; exit 1 ;;
esac
target="${CARGO_TARGET_DIR:-target}"
if [ -n "${YOMU_PDFIUM_DIR:-}" ]; then
    renderer="$YOMU_PDFIUM_DIR/libpdfium.dylib"
elif [ "$(uname -m)" = "arm64" ]; then
    renderer="assets/pdfium/libpdfium.dylib"
else
    renderer="target/pdfium/libpdfium.dylib"
fi
if [ ! -f "$renderer" ]; then
    echo "PDFium not found. Run packaging/fetch-pdfium.sh first." >&2
    exit 1
fi

app="$target/$profile/yomu.app"
old_app="$target/$profile/Yomu.app"
# Rename an existing bundle, including on case-insensitive volumes.
if [ -d "$old_app" ] && { [ ! -e "$app" ] || [ "$old_app" -ef "$app" ]; }; then
    mv "$old_app" "$app"
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources/ThirdPartyNotices"
cp "$target/$profile/yomu" "$app/Contents/MacOS/"
cp "$renderer" "$app/Contents/Frameworks/"
cp packaging/macos/Info.plist "$app/Contents/"
cp packaging/macos/Yomu.icns "$app/Contents/Resources/"
notices="$app/Contents/Resources/ThirdPartyNotices"
mkdir -p "$notices/PDFium"
cp assets/pdfium/licenses/* "$notices/PDFium/"
cp assets/pdfium/LICENSE "$notices/PDFium/LICENSE"
cp assets/fonts/*-OFL.txt "$notices/"
codesign --force --sign - "$app/Contents/Frameworks/libpdfium.dylib"
codesign --force --sign - "$app"
printf '%s\n' "$app"
