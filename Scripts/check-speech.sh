#!/bin/bash
# Local end-to-end check on Apple silicon. Synthesize into files only.
set -euo pipefail
cd "$(dirname "$0")/.."
seconds="${1:-25}"
if [[ $# -gt 2 || ($# -eq 2 && "$2" != --auto) || ! "$seconds" =~ ^[1-9][0-9]{1,4}$ ]] || ((seconds < 20 || seconds > 86400)); then
    echo 'Usage: ./Scripts/check-speech.sh [seconds from 20 to 86400] [--auto]' >&2
    exit 2
fi
if [[ ! -f Vendor/lib/libdicktator_core.a ]]; then
    echo 'Run ./Scripts/prepare.sh first.' >&2
    exit 1
fi
fixtures="$(mktemp -d "$PWD/.build/speech.XXXXXX")"
trap 'rm -rf -- "$fixtures"' EXIT
say -v Milena --file-format=WAVE --data-format=LEI16@16000 -o "$fixtures/ru.wav" \
    'Привет, как дела? Сегодня хорошая погода.'
say -v Samantha --file-format=WAVE --data-format=LEI16@16000 -o "$fixtures/en.wav" \
    'Hello, how are you? This is a test of local voice recognition.'
python3 - "$fixtures" <<'PY'
import sys
import wave
from pathlib import Path
for lang in ('ru', 'en'):
    path = Path(sys.argv[1]) / (lang + '.wav')
    with wave.open(str(path), 'rb') as wav:
        assert (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) == (1, 2, 16000)
        path.with_suffix('.pcm').write_bytes(wav.readframes(wav.getnframes()))
PY

cargo build --manifest-path Shared/Cargo.toml --release --locked --offline --all-features --examples
Shared/target/release/examples/check_bilingual "$fixtures" .build/Models Vendor/Models
check=Shared/target/release/examples/check_project
"$check" "$fixtures"
"$check" "$fixtures" "$fixtures/ru.wav"
unset DICKTATOR_TEST_MEDIA DICKTATOR_TEST_MP4 DICKTATOR_TEST_PROJECT DICKTATOR_TEST_RECOVERY
if command -v ffmpeg >/dev/null; then
    for container in mkv mp4; do
        codec=flac
        if [[ $container = mp4 ]]; then codec=aac; fi
        file="$fixtures/dual.$container"
        ffmpeg -nostdin -v error -i "$fixtures/ru.wav" -i "$fixtures/en.wav" \
            -map 0:a -map 1:a -metadata:s:a:0 language=rus -metadata:s:a:1 language=eng \
            -c:a "$codec" "$file"
        "$check" "$fixtures" "$file" 0 ru
        "$check" "$fixtures" "$file" 1 en
    done
    # Force several Matroska cluster boundaries. A seek within the first
    # cluster alone would miss regressions in the container's cue table.
    ffmpeg -nostdin -v error -stream_loop 4 -i "$fixtures/en.wav" \
        -t 17 -ar 44100 -c:a flac -cluster_time_limit 3000 "$fixtures/seek.mka"
    "$check" "$fixtures" "$fixtures/seek.mka" 0 en
    ffmpeg -nostdin -v error -i "$fixtures/en.wav" -c:a flac -live 1 \
        -metadata:s:a:0 language=eng "$fixtures/live.mka"
    "$check" "$fixtures" "$fixtures/live.mka" 0 en
    export DICKTATOR_TEST_MEDIA="$fixtures/dual.mkv"
    export DICKTATOR_TEST_MP4="$fixtures/dual.mp4"
else
    echo 'Skipping multitrack MKV and MP4 checks. Install ffmpeg to include them.'
fi
DICKTATOR_TEST_SPEECH="$fixtures" ./Scripts/check-ui.sh
Shared/target/release/examples/check_streams "$fixtures" "$seconds" "${@:2}"
