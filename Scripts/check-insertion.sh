#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .build
repeats="${1:-1}"
[[ "$repeats" =~ ^([1-9]|1[0-9]|20)$ ]] || exit 2
tmp="$(mktemp -d "$PWD/.build/fields.XXXXXX")"
echo "Test directory: $tmp"
swiftc -O -parse-as-library -whole-module-optimization -module-name Core -emit-module -emit-object Sources/Core/{InterfaceLanguage,Policies,PasteTransaction}.swift -o "$tmp/Core.o" -emit-module-path "$tmp/Core.swiftmodule"
swiftc -O -parse-as-library -I "$tmp" "$tmp/Core.o" Scripts/CheckInsertion.swift \
    Sources/DickTator/Settings/PermissionManager.swift Sources/DickTator/TextInsertion/*.swift -o "$tmp/check"
for app in com.apple.TextEdit com.apple.Safari com.google.Chrome; do
    mark=$(uuidgen)
    if [[ "$app" == "com.apple.TextEdit" ]]; then
        path="$tmp/$mark.txt"
        printf '%s' "$mark" > "$path"
    else
        path="$tmp/$mark.html"
        printf '<!doctype html><meta charset="utf-8"><title>%s</title><textarea autofocus onfocus="this.select()">%s</textarea>' "$mark" "$mark" > "$path"
    fi
    open -b "$app" "$path"
    "$tmp/check" "$app" "$mark" "$repeats"
done
