# TinyASR

This directory contains the Rust sources and C headers used by DickTator. See the [original project and documentation](https://github.com/dkaraush/tinyasr/tree/c2e03f26442ab2e4b9e14c3919a85eede2f86d84) and [Telegram Messenger’s model repository](https://huggingface.co/TelegramMessenger/TinyASR/tree/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239).

DickTator includes a local Cargo lockfile, a shortened README and a relative path for an optional test fixture in `src/tinypar.rs`. The macOS build enables `c-api` for the Swift client. The Windows client calls the shared Rust code directly. [The build script](../../Scripts/prepare.sh) verifies all three model downloads against pinned SHA-256 checksums.

DickTator also retries empty voiced file segments with the full-context decoder (`src/file.rs`, `src/session.rs`). Its loader packs contiguous 4-bit and 8-bit TZF rows directly into CPU panels (`src/model.rs`, `src/kernels.rs`). The `tzf_packing_matches_scalar_bytes_and_scales` test compares both layouts against the original per-code packing, including partial panels. For automatic language detection, DickTator shares the recognition VAD and worker pool (`src/lib.rs`) and packs compatible TinyLID INT4 rows with the same kernel (`src/lid/mod.rs`). The model files are unchanged.

The recognizer shares its immutable FFT and mel filter tables across streams and full-context passes (`src/model.rs`, `src/fbank.rs`). An all-zero analysis window can return the exact log-energy floor directly. Any nonzero sample still runs the full transform.

In live dictation, DickTator skips an unused streaming decode of padded silence at key-up (`src/model.rs`, `src/session.rs`). The full-context decoder still receives the partial last frame and its normal tail. When the final request exactly matches the last pass on the same frames, the session can reuse its tokens or end-of-utterance score. New audio invalidates both. A change to phrase bias invalidates the tokens. The [bilingual check](../../Shared/examples/check_bilingual.rs) compares the final events with a forced fresh decode.

TinyASR and its speech recognition model are distributed under the [Apache License 2.0](LICENSE). Training data includes [YODAS v3](https://huggingface.co/datasets/espnet/yodas3) by ESPnet under [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/). See the dataset card for per-source attribution. Voice activity detection uses [Silero VAD](https://github.com/snakers4/silero-vad) under the [MIT License](../../Resources/Licenses/Silero-MIT.txt).

When the streaming pass emits a single delayed copy of a word already finalized by the full pass, `src/session.rs` checks the exact spelling and frame times before appending it. Only the supplemental streaming tail is eligible. Repetitions in the full pass are preserved.

When the full decoder revisits the start of a sentence with one second of left context, new words can mask the loss of a short reply. For one or two preceding words, the existing retention rule can now apply even if the new result has as many words. It requires agreement across two full passes and two following words that still match in spelling and timing. The extended rule needs two separate, ordered matches to restore a repeated word. After a retained comma, it can also preserve a previously lowercase Russian or English personal pronoun at the start of the matching continuation. It leaves other words, punctuation and token timings unchanged. These checks use existing hypotheses.

In file and live decoding, an empty final result without left context gets one extra pass only for clips up to two seconds with at least 320 ms of continuous voice activity. This pass uses a shorter silence window (160 ms before, 120 ms after), with unchanged beam settings. Tokens are mapped back onto the original frames. No samples are added to the recording.

A pause can hide a single word already displayed by a full live pass. If the final result is still empty and there are no streaming tokens, the decoder can check that word once more during a 1–3 second pause. The check keeps 320 ms after the last voiced frame and only trims samples below −80 dBFS. It uses the same short-clip limits. Only a match in normalized spelling and end time (within 500 ms) can restore the displayed word at its original position.

While a live input stays silent, `src/session.rs` keeps the first 20 frames needed for compression. When the rolling buffer reaches 38 seconds, it drops the oldest 8 seconds and keeps the last 30. Retained frames keep their original positions. This only bounds idle decoder history. It does not shorten a recording or trim a turn in progress.

On Arm64, `src/kernels.rs` calculates paired output offsets relative to the first column in the current block. This avoids an intermediate unsigned underflow in debug builds when a worker starts partway across the first row.

For multitrack recording and live captions, Studio can run one worker per track when there are enough CPU cores. `Models::on_current_thread` in `src/lib.rs` keeps nested recognition and language detection on the calling worker for the duration of that scope. The workers share model weights. Other sessions can still use the model’s thread pool.

In Studio's live and recording modes, a lane that falls more than 800 ms behind the recording clock can use `Session::push_with_backlog` (`src/session.rs`). While the streaming pass is active, the full decoder refreshes the draft less frequently during continuous speech. Pauses and finalization keep the original beam and timing rules. No input samples are discarded by this policy.

At explicit stop, a long, continuously voiced passage can have a stalled full hypothesis even though its streaming draft continued. If the full pass decoded more than 20 seconds but stopped producing words at least six seconds ago, `src/session.rs` can retain the visible, deduplicated tail. This requires two confirmed full-pass words, at least four seconds of voice in the last six seconds and eight or more streamed words spanning at least four seconds. The last word must fall within 1.5 seconds of stop.
