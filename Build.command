#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
if [[ "$(uname -m)" != arm64 ]]; then
    echo "Для сборки нужен Mac с Apple Silicon в нативном режиме."
    exit 1
fi
output="$PWD"
if [[ $# == 1 && "$1" == "--release" ]]; then
    output="$PWD/.build/release-package"
    mkdir -p "$output"
elif [[ $# != 0 ]]; then
    echo "Usage: ./Build.command [--release]" >&2
    exit 2
elif pgrep -x DickTator >/dev/null; then
    echo "Перед заменой приложения заверши DickTator через меню."
    exit 1
fi
./Scripts/prepare.sh
swift build -c release --product DickTator
bin="$(swift build -c release --show-bin-path)"
artwork="Design/Icons/Hint-Series/52-Pulse-Straight"
stage="$(mktemp -d "$PWD/.build/package.XXXXXX")"
app="$stage/DickTator.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp "$bin/DickTator" "$contents/MacOS/"
strip -x "$contents/MacOS/DickTator"
cp Resources/Info.plist "$contents/"
for locale in ru en; do
    plutil -lint "Resources/$locale.lproj/InfoPlist.strings"
    cp -R "Resources/$locale.lproj" "$contents/Resources/"
done
mkdir -p "$contents/Resources/"{Models,Licenses}
cp .build/Models/{en-ru-uk.tzf,silero_vad.onnx,tinylid.bin} "$contents/Resources/Models/"
mkdir -p "$contents/Resources/Translations"
while read -r name _; do
    cp "Vendor/Models/$name.zst" "$contents/Resources/Translations/"
done < Resources/Translations.lock
cp Resources/Licenses/*.txt "$contents/Resources/Licenses/"
cp Resources/Translations.lock "$contents/Resources/Licenses/"
for asset in DickTator.icns MenuTemplate.png MenuTemplate@2x.png; do
    cp "$artwork/$asset" "$contents/Resources/$asset"
    cmp "$artwork/$asset" "$contents/Resources/$asset"
done
plutil -lint "$contents/Info.plist"
codesign --force --sign - --options runtime --entitlements Resources/Audio.entitlements --timestamp=none "$app"
codesign --verify --strict --deep --verbose=2 "$app"
target="$output/DickTator.app"
if [[ -e "$target" || -L "$target" ]]; then
    [[ -d "$target" && ! -L "$target" && "$(plutil -extract CFBundleIdentifier raw "$target/Contents/Info.plist")" = "ru.elaylama.DickTator" ]] || exit 1
    mv "$target" "$stage/previous.app"
fi
if ! mv "$app" "$target"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$target"; fi
    exit 1
fi
if [[ -d "$stage/previous.app" ]]; then rm -rf "$stage/previous.app"; fi
rmdir "$stage"
echo "Готово — $target"
du -sh "$target"
