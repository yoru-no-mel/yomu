#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
revision=8125
case "${1:-$(uname -s)-$(uname -m)}" in
    Darwin-arm64|mac-arm64) platform=mac-arm64; library=lib/libpdfium.dylib ;;
    Darwin-x86_64|mac-x64) platform=mac-x64; library=lib/libpdfium.dylib ;;
    Linux-x86_64|linux-x64) platform=linux-x64; library=lib/libpdfium.so ;;
    Linux-aarch64|linux-arm64) platform=linux-arm64; library=lib/libpdfium.so ;;
    win-x64) platform=win-x64; library=bin/pdfium.dll ;;
    win-arm64) platform=win-arm64; library=bin/pdfium.dll ;;
    *) echo "Unsupported PDFium target. Use mac-arm64, mac-x64, linux-x64, linux-arm64, win-x64 or win-arm64." >&2; exit 1 ;;
esac

out="${YOMU_PDFIUM_DIR:-target/pdfium}"
mkdir -p "$out"
archive="$(mktemp -d "$out/.download.XXXXXX")"
trap 'rm -f "$archive/pdfium.tgz" "$archive/$library"; rmdir "$archive/${library%/*}" "$archive"' EXIT
curl -fL "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/$revision/pdfium-$platform.tgz" -o "$archive/pdfium.tgz"
tar -xzf "$archive/pdfium.tgz" -C "$archive" "$library"
cp "$archive/$library" "$out/"
printf 'PDFium installed to %s\n' "$out"
