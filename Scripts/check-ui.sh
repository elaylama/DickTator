#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .build/ui/AudioFIFO
printf '%s\n' 'module AudioFIFO { header "AudioFIFO.h" export * }' > .build/ui/AudioFIFO/module.modulemap
cp Sources/AudioFIFO/include/AudioFIFO.h .build/ui/AudioFIFO/
xcrun --sdk macosx clang -O2 -c -I Sources/AudioFIFO/include Sources/AudioFIFO/AudioFIFO.c -o .build/ui/AudioFIFO.o
swiftc -parse-as-library -O -whole-module-optimization -I Sources/CTinyASR -module-name Core -emit-module -emit-object Sources/Core/*.swift \
  -o .build/ui/Core.o -emit-module-path .build/ui/Core.swiftmodule
swiftc -O -parse-as-library -I Sources/CTinyASR -I .build/ui .build/ui/Core.o -I .build/ui/AudioFIFO .build/ui/AudioFIFO.o \
  -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker Scripts/CheckStudio.plist \
  Vendor/lib/libdicktator_core.a Scripts/{CheckStudio,CheckProcessAudio}.swift Sources/DickTator/Audio/Microphones.swift \
  Sources/DickTator/Studio/{StudioSession,StudioPlayback,StudioCapture,StudioSources}.swift -o .build/ui/CheckStudio
.build/ui/CheckStudio
swiftc -O -parse-as-library -I Sources/CTinyASR -I .build/ui .build/ui/Core.o Vendor/lib/libdicktator_core.a Scripts/CheckHotkeys.swift \
  Sources/DickTator/{Settings,Hotkeys}/*.swift -o .build/ui/CheckHotkeys
.build/ui/CheckHotkeys
artwork="Design/Icons/Hint-Series/52-Pulse-Straight"
cp "$artwork"/{DickTator.icns,MenuTemplate.png,MenuTemplate@2x.png} .build/ui/
swiftc -O -parse-as-library -I Sources/CTinyASR -I .build/ui .build/ui/Core.o Vendor/lib/libdicktator_core.a \
  -I .build/ui/AudioFIFO .build/ui/AudioFIFO.o Sources/DickTator/Studio/*.swift \
  Scripts/CheckOverlay.swift Sources/DickTator/UI/*.swift Sources/DickTator/Updates/*.swift Sources/DickTator/Settings/*.swift \
  Sources/DickTator/Audio/Microphones.swift -o .build/ui/CheckOverlay
# Exercise both supported locales without changing the test host's language.
if [[ " $* " == *" -AppleLanguages "* ]]; then
  .build/ui/CheckOverlay "$@"
else
  .build/ui/CheckOverlay "$@" -AppleLanguages '(ru)'
  .build/ui/CheckOverlay "$@" -AppleLanguages '(en)'
fi
