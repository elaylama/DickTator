[Русский](README.md) · **English**

<p align="center">
  <img src="Design/Icons/Hint-Series/52-Pulse-Straight/AppIcon.png" alt="" width="104" height="104">
</p>

<h1 align="center">DickTator</h1>
<p align="center">Local multitrack recording, captions, dictation and Russian ⇄ English translation</p>

<p align="center">
  <a href="https://github.com/elaylama/DickTator/releases">Releases</a> ·
  <a href="CONTRIBUTING.md#english">Build from source</a> ·
  <a href="TESTING.md">Testing</a>
</p>

The models ship with the app. Recording, speech recognition and translation run on your computer without a connection, account or subscription. The interface uses the first supported language in your system preferences, Russian or English. English is the fallback. Both apps use a shared Rust engine. The Windows client is written in Rust and the Mac client uses SwiftUI and AppKit for native windows, menus and permissions.

> This guide covers **0.5.0-preview.2**. The [stable 0.4 release for Mac](https://github.com/elaylama/DickTator/releases/tag/v0.4) provides dictation with a microphone test and manual copy. [Download Studio for Windows and Mac](https://github.com/PCDCK/DickTator/releases/tag/v0.5.0-preview.2) from the PCDCK fork for [PR #4](https://github.com/elaylama/DickTator/pull/4). On Mac, upgrade from earlier previews by installing the new DMG manually.

![Recording a microphone and an app with live translation on macOS](Design/Studio-macOS.png)

[Dictation on Windows](Design/Dictation-Windows-en.png) · [Dictation on Mac](Design/Dictation-macOS-en.png) · [Interface gallery](Design/README.md) · [Source on GitVerse](https://gitverse.ru/elay/DickTator) · [GitHub](https://github.com/elaylama/DickTator) · [Pull requests](https://github.com/elaylama/DickTator/pulls)

GitVerse mirrors branches, tags and [Mac releases](https://gitverse.ru/elay/DickTator/releases) from GitHub every hour. The in-app update check still uses GitHub.

## Installation

Download the package and its checksum from the **same release on the same site**. Check the digest before opening the app. If it differs, stop and download both files again. The checksum checks file integrity. It cannot establish the publisher's identity.

### Windows x64

Windows 10 or 11. [Build the ZIP from source](CONTRIBUTING.md#windows-x64). Isolating applications requires [Windows build 20348 or later](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/). Run `winver` to check. On earlier builds you can still use the microphone, explicitly select the whole default output device, import media, translate and dictate.

Download `DickTator-windows-x64.zip` and `DickTator-windows-x64.zip.sha256` from the [preview release in the PCDCK fork](https://github.com/PCDCK/DickTator/releases/tag/v0.5.0-preview.2). Open the download folder in PowerShell and run these commands

```powershell
$zip = "DickTator-windows-x64.zip"
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne (Get-Content "$zip.sha256").Split(" ")[0]) { throw "SHA-256" }
Expand-Archive $zip -DestinationPath .\DickTator
```

Open the extracted `DickTator.exe`. Keep the `Translations` and `Licenses` folders next to it. This portable preview has no Authenticode signature. No installer or administrator rights are required. Allow desktop apps to use your microphone if you select it. [Guide included in the ZIP](Windows/README.txt).

The dictation window opens first. Hold your chosen key while speaking. Choose **Open Studio** for multitrack recording, captions, files and translation. Closing or minimizing hides the window in the tray. Click the icon to restore your last view or right-click it for the menu. Choose **Quit DickTator** to quit.

### macOS

Apple silicon and macOS 14 or newer. [Capturing app or system audio](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps) requires macOS 14.2 or newer.

**Stable Mac dictation 0.4** — [GitHub](https://github.com/elaylama/DickTator/releases/tag/v0.4) · [GitVerse DMG](https://gitverse.ru/elay/DickTator/releases/download/v0.4/DickTator.dmg) · [GitVerse SHA-256](https://gitverse.ru/elay/DickTator/releases/download/v0.4/SHA256SUMS.txt).

For Studio, download `DickTator.dmg` and `DickTator.dmg.sha256` from the [preview release in the PCDCK fork](https://github.com/PCDCK/DickTator/releases/tag/v0.5.0-preview.2). Installing stable 0.4 over Studio removes the Studio features.

**Verify a GitHub download**

```sh
cd ~/Downloads && shasum -a 256 -c DickTator.dmg.sha256
```

**Verify a GitVerse download**

```sh
cd ~/Downloads && shasum -a 256 -c SHA256SUMS.txt
```

1. After `DickTator.dmg: OK`, open the image, drag DickTator to Applications, eject the image and launch the app.
2. This is an ad hoc signed preview without Developer ID or notarization. If macOS cannot verify the developer, verify the source and consult [Apple's instructions](https://support.apple.com/en-us/102445). Stop if macOS reports malicious software.
3. A normal launch opens the [compact dictation window](Design/Dictation-macOS-en.png). Click **Open Studio** there or in the microphone menu for the full workspace. Launch at login keeps the app in the menu bar.
4. Grant microphone or system audio access when you first use that source. For the global dictation shortcut and insertion, enable DickTator under Privacy & Security → Accessibility. Files and text translation do not require those permissions.

When both a microphone and app audio are selected, DickTator connects the apps first. While macOS waits for approval, DickTator keeps the microphone off and creates no recording folder. Choose **Cancel** to stop setup. Approving the system prompt later will not start a recording. Press **Record** again to start.

## Record a bilingual conversation

**Auto follows language changes during a conversation.** When two people take turns on one microphone, leave Auto on and enable Translate. Russian phrases get English translations and English phrases get Russian translations. On a call, record your microphone and the other app separately. Each track detects its own language.

Watch [one input on Mac](Design/Conversation-macOS.mp4) or [two apps on Windows](Design/Conversation-Windows.mp4). Both clips are silent. The Mac test sends synthesized speech directly to Studio. On Windows, two players share a virtual audio device and alternate between synthesized English and Russian recordings from [Google FLEURS](https://huggingface.co/datasets/google/fleurs) ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)).

Choose **RU** or **EN** to lock the speech language, especially for short commands and names. This leaves the interface language unchanged. New profiles default to Auto. You can change a previously saved language before you start.

Dictation saves your language choice immediately. Recording and Captions save their own settings when you start a session. They remember the language for the microphone and the first app if enabled. An additional app track always starts on Auto when you add it.

Let the other person finish their sentence. Overlapping voices on a single source cannot be separated. Very short turns and abrupt switches without a pause can be misidentified. Check the first words of each turn before exporting.

1. Open **Recording**. Check the folder at the top right. The default is `DickTator` under Music. Get permission to record. An hour with a mono microphone and two stereo apps at 48 kHz takes about 1.73 GB. Allow about 2.07 GB for a stereo microphone and two stereo apps.
2. Select a microphone and leave **Auto** on. To record only the other person, use the power button on the microphone track to turn it off.
3. Have the other app play sound, refresh the list and select its audio process. Leave **Auto** on or choose the speaker’s language. You can add a second app. Before recording, click **Swap apps** to reorder the tracks. Each app keeps its language, gain and mute settings. Browser tabs can share an audio process.
4. Enable **Translate**, click **Record** and check each meter. Set gain from 25 to 200% before or during capture. This leaves system volume alone. For translated captions without saving audio, use **Captions** and **Always on top**.
5. Closing or minimizing the window leaves the controls in the Windows tray or Mac menu bar. Choose **Stop** on Windows or **Stop Recording** on Mac from the icon’s menu. Let the recording finish before removing the drive.

**When to speak.** Wait for the status to change to **Recording**. While Studio connects the sources, click **Cancel** or press Esc on that tab to cancel setup. If the connection times out, check the device and system permissions. A driver may need a moment to release a source after cancellation. Click **Record** to try again.

**Pause and mute.** Pausing stops the clock for all tracks. Muting one track records silence on that track while the others continue. After you resume or unmute, check the meter before you speak. If a device lacks reliable timestamps, Studio may skip the start of the next phrase to reduce the risk of recording audio buffered during the pause or mute.

**Source selection.** On Windows, each app track includes the app’s child processes. If both a browser and its audio helper appear in the list, choose just one. Studio warns you before recording if the sources overlap. On Mac, each track captures the selected audio process.

To capture system sound instead of individual apps, choose **All Windows audio** for the default output device or **All Mac audio** for system audio. If a selected source disconnects, check the message and select a source again.

When Windows or macOS provides a stereo microphone stream, Studio keeps both channels in one WAV. When one channel is silent, recognition uses the other channel at its original level. It also preserves speech when one channel is an inverted copy of the other. The same speech setting applies to both channels. In Auto, it follows language changes over time.

**Input gain** affects recognition and the recorded WAV for that track. A setting of 200% doubles the amplitude (about +6 dB) and may clip loud peaks. After you stop, Studio distinguishes silent inputs from those with sound but no recognized speech. It also checks whether a track was muted throughout the session.

**Very quiet speech.** If the engine detects a voice at very low levels, it can boost that voice for recognition in dictation, recordings, live captions and imported files. This leaves playback volume, meters and saved WAV audio unchanged. If you can barely hear the other person, check their input level before recording.

**Mute** keeps the device connected and records silence in its timeline. To exclude an input entirely, disable it before starting. Turning the microphone back on in the same workspace restores the selected device. **Pause** removes that interval from all tracks.

## Review and correct a recording

![Two audio tracks and a translated transcript in the Windows player](Design/Studio-Windows.png)

[Reviewing a recording in macOS light mode](Design/Timeline-macOS.png)

Open `session.dicktator` under **Files** or drop it into the Studio window. If prompted to choose an action, click **Open**. Copy the entire session folder when moving between computers. Text and search work without audio. Keep all WAV parts beside the project for playback.

In Finder, open a project with DickTator. In Windows Explorer, choose **Open with** and select the extracted `DickTator.exe`. If that copy is already running in the tray, it restores the original window. Projects open immediately. For media and subtitles, check the language and start processing manually. Finish any ongoing task or edits in Files before opening another item.

- Expand the transcript, search the source or translation and click a timecode to listen. Drag along the waveform or use the buttons marked **5** to skip five seconds in either direction. Active timecodes use their track colors. When two speakers overlap, both timecodes are highlighted.
- If you scrolled away while listening, click **Locate** in the expanded transcript. This reveals the closest cue at the playhead, respecting the current search and solo track. Playback continues at the same position. Choose **Edit** to correct that cue.
- Click a track name to hear it alone. Click again to return to the mix. Choose **Export WAV** on Mac or **To WAV** on Windows to save the selected track or the mix to a new folder as 48 kHz stereo.
- On Windows, long transcripts display 200 cues per page. Select a range above the transcript or press **Ctrl + Page Up** or **Ctrl + Page Down**. Search covers all pages. Copy and export buttons include the full transcript even with an active filter. On Mac, scroll continuously.
- Select **Edit**. If Auto picked the wrong language, choose **RU** or **EN** beside the original text. This changes only the selected phrase and keeps any translation you entered.
- To translate a phrase again, clear its translation and select **Fill missing translations**. DickTator uses the edited text and language of each phrase with an empty translation. Existing translations are left intact.
- Click **Save a copy**. For recordings the new `.dicktator` beside the original project uses the existing WAV files. A folder with the same stem holds a text-only version and subtitles. Original files and timing are preserved.

| Recording folder | Contents |
| --- | --- |
| `track-01.wav`, `track-02.wav`, `tracks.txt` | Separate PCM16 per source and a part index. A second hour starts in `track-01-002.wav` and so on |
| `session.dicktator` | Source names, phrases and timing. Auto projects store the detected language of each phrase |
| `transcript.*`, `translation.*` | Plain text, SRT and WebVTT for recognized phrases and their translations |
| `ru.*`, `en.*` | The entire conversation in one language when both languages are present and every phrase has a translation, even on a single track |

If **“Some phrases lack a translation”** appears in Auto mode, transcription continues. Save the result before quitting. Install the complete package, then reopen the saved project in Files. Choose **Edit → Fill missing translations → Save a copy** to translate the remaining phrases.

Projects using automatic language detection require DickTator 0.5 Preview 2 or later. Projects with fixed languages still open and save in their original format.

After an interruption, look for `recovery-….dicktator` in the recording folder. If the drive filled up, copy the entire recording folder to a drive with free space. Open the most recent complete copy under Files. Audio may extend beyond the last transcript entry. If the last WAV part is missing, you can still read, edit and export any later phrases in the recovery file. Playback ends with the available audio. If a track ended early, playback and export pad it with silence to match the longest recovered track. The original WAVs stay unchanged. Some final seconds and unfinished phrases may be missing. Remaining WAV files can also be transcribed individually.

## Media, subtitles and text

- **Audio or video.** Drop one file into the Studio window. Select an audio stream if there are several, check the language and click **Transcribe**. Supported formats include WAV, MP3, FLAC and Opus, plus compatible streams in M4A, MP4, MKV, MKA, WebM, Ogg, AIFF and CAF. Support depends on the codec. In Auto mode, an RU or EN track tag is only an initial hint. Speech takes priority. Changing tracks preserves an explicit choice. Reopen the source if the file changes.
- **Existing subtitles.** Choose the source language manually. Subtitles have no audio for language detection. Open UTF-8 SRT or WebVTT, or UTF-16 SRT with a byte order mark (BOM). Files can contain up to 8 MiB and 50,000 cues. Click **Translate** with translation enabled or **Open** with it off. Copies preserve millisecond timestamps. Styling, placement and line wrapping within a cue are discarded.
- **Text.** In **Translation**, enter text and click **Translate**. **Auto** uses Cyrillic and Latin letters to select a direction. Check short or mixed-language input. Swapping before translation turns off Auto and changes the direction manually. Swapping after translation uses the result as the next input. Copy or save the result.
- **Live captions.** Choose sources as for recording and show the floating captions. With multiple sources selected, each column shows the track number and source name above the caption. When enabled, the translation appears below the original. Columns disappear when muted or after a long silence and return when speech resumes. Save the captions you need before locking your computer, putting it to sleep or quitting the app. On Mac this also applies when the display sleeps. If captions fall behind, select only the sources you need for the next session. For important conversations, use **Record** so you can transcribe the WAV tracks again later.

When a sentence spans several consecutive subtitle cues, translation can use the rest of the sentence without changing the timestamps. Manual translations, overlapping cues, a change of track or a long pause end the group.

For text and subtitles, the app tries to keep URLs, email addresses and version numbers intact. Put commands or file names in backticks, such as `` `cargo test` ``, to keep them verbatim. Check names, numbers and negations before sharing.

## Dictation

Stop recording and live captions. In **Dictation**, select a microphone and a key. The default is **F8** on Windows and **right ⌥ Option** on Mac. Leave **Speech** on **Auto** to dictate in both languages in one gesture. Look for RU or EN on the floating panel.

Click a blank test field. Hold your chosen key, wait for **Listening**, say a phrase and release. **Esc** cancels the phrase. If the panel asks you to press again while the model loads, wait until it’s ready and hold the key again.

On Mac, you can also open **Open Dictation** in the microphone menu. Locking your Mac clears the test field. If you see **Mic disconnected**, reconnect it or choose another input.

Automatic insertion is optional. If you see **Text ready** or **Copy and press again**, click **Copy** within 30 seconds before starting the next phrase. On Windows, **Copy dictation** in the tray menu is also available during that time. For **Check pasted text**, inspect the editor first. DickTator never retries insertion automatically or presses Enter. Check names, dates and numbers before sending.

### Studio keyboard shortcuts

| Action | Windows | macOS |
| --- | --- | --- |
| Switch sections | Ctrl + 1…5 | ⌘ + 1…5 |
| Start or stop processing | Ctrl + Enter | ⌘ + Return |
| Search the result | Ctrl + F | ⌘ + F |
| Locate the current cue in the expanded transcript | Ctrl + J | ⌘ + J |
| Edit in the expanded view | Ctrl + E | ⌘ + E |
| Previous or next phrase in the editor | Ctrl + [ or ] | ⌘ + [ or ] |
| Save a copy in the editor | Ctrl + S | ⌘ + S |

## Data and updates

- Only **Record** writes audio and a transcript automatically. Dictation and live captions keep audio in memory. Save other results explicitly.
- Locking the computer or putting it to sleep stops capture and playback. The app clears temporary results, including live captions, the dictation test field and text translation input. If the editor contains unsaved cue edits, the session and those edits stay in memory. Reopen the same Studio section after unlocking to continue. Save a copy before quitting.
- OS services can sync recording folders. Pick a local folder for sensitive material. Projects and subtitles can contain app names and conversation text. Clipboard history or sync may keep copied text. On macOS, insertion in some editors temporarily uses the clipboard.
- On Mac **Check for Updates…** contacts GitHub only on request. No audio or text is sent. For stable releases the app can download a verified DMG for manual replacement. If GitHub is unavailable, check the version number on [GitVerse](https://gitverse.ru/elay/DickTator/releases) before installing an update manually. Install Windows and preview updates manually.
- Before moving or removing the app, turn off launch at login and quit through the menu. Your projects stay in the chosen folders.

## Source and licensing

DickTator and [TinyASR](https://github.com/dkaraush/tinyasr) are licensed under [Apache 2.0](LICENSE). The [TinyASR and TinyLID models from Telegram Messenger](https://huggingface.co/TelegramMessenger/TinyASR), [Silero VAD](Resources/Licenses/Silero-MIT.txt), [Firefox Translations, fxtranslate and Symphonia](Resources/Licenses/Translation-NOTICE.txt) run locally. [Attribution](Resources/Licenses/NOTICE.txt) · [Rust components](Resources/Licenses/Rust-NOTICES.txt).

[Contributing](CONTRIBUTING.md#english) · [Architecture](ARCHITECTURE.md) · [Testing](TESTING.md) · [Roadmap](ROADMAP.md)
