//! Offline end-to-end check. Uses the synthetic ru.pcm and en.pcm from
//! Scripts/check-speech.sh (16 kHz, mono, signed 16-bit little-endian).
//! cargo run --release --manifest-path Shared/Cargo.toml --example check_bilingual -- \
//!   .build/validation .build/Models Vendor/Models [output-directory]
//! Writes only to new result folders. No microphone, playback device or network.
use dicktator_core::{
    Decoder, LANGUAGES, SAMPLE_RATE,
    language::{AutoDecoder, DetectorModel, Dictation},
    studio::{
        AUTO, Assets, Config, Correction, Cue, Mode, Snapshot, SpeechModel, SpokenLanguage, Studio,
        Track,
    },
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str = "check_bilingual <pcm-dir> <speech-dir> <translation-dir> [output-dir]";
const RATE: usize = SAMPLE_RATE as usize;
const TIMEOUT: Duration = Duration::from_secs(60);
const RU: SpokenLanguage = SpokenLanguage::Russian;
const EN: SpokenLanguage = SpokenLanguage::English;
// Simultaneous, opposite switches and one explicit control track.
const TURNS: [[SpokenLanguage; 2]; 3] = [[RU, EN], [EN, RU], [RU, RU]];

fn read_pcm(path: PathBuf) -> Result<Vec<f32>> {
    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (samples, tail) = bytes.as_chunks::<2>();
    if samples.is_empty() || !tail.is_empty() {
        return Err(format!("Expected signed 16-bit PCM: {}", path.display()).into());
    }
    Ok(samples
        .iter()
        .map(|s| f32::from(i16::from_le_bytes(*s)) / 32768.)
        .collect())
}

fn normalized(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode(mut decoder: Dictation<'_>, pcm: &[f32], expected: &[&str]) -> Result<String> {
    let mut changes = Vec::new();
    // Deliberately span detector frames and leave a partial last block.
    for block in pcm.chunks(797) {
        decoder.try_push(block)?;
        if let Some(language) = decoder.active_language()
            && changes.last() != Some(&language)
        {
            changes.push(language);
        }
    }
    let (text, language) = decoder.try_finish()?;
    assert_eq!(changes, expected, "language changes during dictation");
    assert_eq!(language, expected.last().copied(), "language on release");
    Ok(normalized(&text))
}

// Stop exactly when TinyASR emits a full-context draft. Clearing an
// already empty phrase list invalidates its last pass without changing
// the recognition request. Both sessions must still commit the same
// words, spacing, punctuation, timestamps and end-of-utterance events.
fn check_finish(models: &tinyasr::Models, language: &str, pcm: &[f32]) -> Result<()> {
    use tinyasr::{Event, Options, Session};

    for low_cpu in [false, true] {
        let session = || {
            Session::new(
                models,
                language,
                Options {
                    clock: Some(Box::new(|| 0.)),
                    low_cpu,
                    ..Options::default()
                },
            )
        };
        let mut cached = session()?;
        let mut fresh = session()?;
        let prime = [0.; RATE / 5];
        assert!(cached.push(&prime) == fresh.push(&prime));
        let mut checked = false;
        for block in pcm.as_chunks::<{ RATE / 25 }>().0 {
            let events = cached.push(block);
            assert!(events == fresh.push(block));
            if events
                .iter()
                .any(|e| matches!(e, Event::Partial { open, .. } if !open.is_empty()))
            {
                fresh.set_context_phrases(&[], 0.);
                let last = cached.finish();
                assert!(last == fresh.finish(), "final events for {language}");
                assert!(
                    last.iter()
                        .any(|e| matches!(e, Event::Commit(w) if !w.is_empty()))
                );
                assert!(cached.finish().is_empty() && fresh.finish().is_empty());
                assert!(cached.push(block).is_empty() && fresh.push(block).is_empty());
                checked = true;
                break;
            }
        }
        assert!(checked, "No open words to test for {language}");
    }
    Ok(())
}

fn dictation(models: &Path, clips: &[Vec<f32>; 2], lanes: &[Vec<f32>; 3]) -> Result<()> {
    let asr = SpeechModel::Files(models.into()).load()?;
    let lid = DetectorModel::Files(models.into()).load()?;
    let auto = |fallback| AutoDecoder::new(&asr, lid.clone(), fallback).map(Dictation::Auto);
    assert!(decode(auto("en")?, &vec![0.; RATE], &[])?.is_empty());
    let mut manual = Vec::new();
    for (i, language) in LANGUAGES.into_iter().enumerate() {
        check_finish(&asr, language, &clips[i])?;
        let fixed = Dictation::Manual(Decoder::new(&asr, language)?);
        let reference = decode(fixed, &clips[i], &[language])?;
        assert!(reference.contains(["привет", "hello"][i]));
        // A guessed first language cannot pass using this fallback.
        let detected = decode(auto(LANGUAGES[1 - i])?, &clips[i], &[language])?;
        assert_eq!(detected, reference, "automatic vs explicit {language}");

        // A caller can be barely audible on the other side of a meeting.
        // Keep this synthetic signal below −60 dBFS. Check the onset and
        // last word in both modes, with the wrong fallback in Auto.
        let peak = clips[i].iter().copied().map(f32::abs).fold(0., f32::max);
        let quiet: Vec<_> = clips[i].iter().map(|s| s * (0.00065 / peak)).collect();
        let soft = decode(auto(LANGUAGES[1 - i])?, &quiet, &[language])?;
        let fixed = Dictation::Manual(Decoder::new(&asr, language)?);
        assert_eq!(
            soft,
            decode(fixed, &quiet, &[language])?,
            "quiet {language}"
        );
        assert_eq!(
            soft.split_whitespace().next(),
            reference.split_whitespace().next()
        );
        assert_eq!(
            soft.split_whitespace().last(),
            reference.split_whitespace().last()
        );
        manual.push(reference);
    }
    for i in 0..2 {
        let order = TURNS[i].map(SpokenLanguage::code);
        let expected = format!("{} {}", manual[i], manual[1 - i]);
        // Check both a deliberate pause and a switch with no inserted silence.
        let detected = decode(auto(order[1])?, &lanes[i], &order)?;
        assert_eq!(detected, expected, "paused dictation {order:?}");

        // Move the splice through the 32 ms VAD frame. The English decoder
        // once received the entire first word of a Russian reply depending
        // on which side of the frame the speaker finished on.
        // 32 and 376 samples cover two particularly sensitive alignments
        // of an intra-word dip in level and the language switch.
        for lead in [0, 32, 128, 256, 376, 384, 512] {
            let mut direct = vec![0.; lead];
            direct.extend_from_slice(&clips[i]);
            direct.extend_from_slice(&clips[1 - i]);
            let detected = decode(auto(order[1])?, &direct, &order)?;
            assert_eq!(
                detected, expected,
                "direct dictation {order:?}, {lead} samples lead"
            );
        }
    }
    println!(
        "Dictation OK · silence, quiet speech, manual vs Auto, RU→EN and EN→RU with and without added silence"
    );
    Ok(())
}

fn finished(studio: &Studio) -> Result<Snapshot> {
    let start = Instant::now();
    loop {
        let state = studio.snapshot();
        if !state.error.is_empty() {
            return Err(state.error.into());
        }
        if state.done {
            return Ok(state);
        }
        if start.elapsed() >= TIMEOUT {
            return Err(format!("Studio timeout at {} ms", state.duration_ms).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn stream(studio: &Studio, lanes: &[Vec<f32>; 3], samples: usize, turn: usize) -> Result<Snapshot> {
    // Queue interleaved PCM, then stop the recording clock *before* waiting
    // for inference. A slow model must not add silence to this fixture.
    for start in (0..samples).step_by(3200) {
        let end = (start + 3200).min(samples);
        for (i, pcm) in lanes.iter().enumerate() {
            if !studio.feed(i, SAMPLE_RATE, 1, &pcm[start..end]) {
                return Err(format!("Failed to feed lane {i}: {}", studio.snapshot().error).into());
            }
        }
    }
    studio.stop();
    let state = finished(studio)?;
    assert_eq!(state.meters[0].language, Some(TURNS[0][turn]));
    assert_eq!(state.meters[1].language, Some(TURNS[1][turn]));
    assert_eq!(state.meters[2].language, None);
    assert!(
        state
            .meters
            .iter()
            .all(|m| m.active && m.draft.is_empty() && m.translated.is_empty())
    );
    Ok(state)
}

fn check_turns(
    cues: &[Cue],
    tracks: &[Track],
    expected: &[[SpokenLanguage; 2]],
    duration_ms: u64,
    slot_ms: u64,
) {
    assert!(
        duration_ms.abs_diff(slot_ms * 2) <= 2,
        "duration {duration_ms} ms"
    );
    assert!(cues.windows(2).all(|pair| pair[0].start <= pair[1].start));
    assert!(cues.iter().all(|cue| cue.track < tracks.len()));
    // Split inside a full second of inserted silence. No cue may span it.
    let split = slot_ms - 500;
    for (i, track) in tracks.iter().enumerate() {
        let mut previous = 0;
        let mut speech = [String::new(), String::new()];
        let mut translated = [String::new(), String::new()];
        for cue in cues.iter().filter(|c| c.track == i) {
            assert!(previous <= cue.start && cue.start < cue.end && cue.end <= duration_ms);
            previous = cue.end;
            let turn = usize::from(cue.start >= split);
            assert!(turn == 1 || cue.end <= split, "cue spans the switch");
            let source = expected[i][turn];
            assert_eq!(
                cue.language,
                (track.language == AUTO).then_some(source),
                "lane {i}, {} ms",
                cue.start
            );
            assert_eq!(cue.source_language(track), source.code());
            assert!(!cue.original.is_empty() && !cue.translated.is_empty());
            speech[turn].push_str(&cue.original.to_lowercase());
            translated[turn].push_str(&cue.translated.to_lowercase());
        }
        for (turn, language) in expected[i].iter().enumerate() {
            let (first, last, target) = if *language == RU {
                ("привет", "погод", "weather")
            } else {
                ("hello", "recognition", "распозна")
            };
            for key in [first, last] {
                assert_eq!(
                    speech[turn].matches(key).count(),
                    1,
                    "lane {i} turn {turn} · {key}"
                );
            }
            assert!(
                translated[turn].contains(target),
                "wrong translation on lane {i} turn {turn}"
            );
        }
    }
}

fn reopen(path: &Path, source: &Studio, tracks: &[Track], audio: bool) -> Result<Studio> {
    let json: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    let auto = tracks.iter().any(|t| t.language == AUTO);
    assert_eq!(json["version"], if auto { 2 } else { 1 });
    let restored = Studio::open_project(path)?;
    let state = restored.snapshot();
    let info = state.restored.ok_or("Missing project metadata")?;
    assert!(state.done && state.error.is_empty() && !info.recovery);
    assert_eq!(info.audio, audio);
    assert_eq!(info.tracks, tracks);
    assert_eq!(state.duration_ms, source.snapshot().duration_ms);
    let cues = restored.cues();
    assert_eq!(cues, source.cues());
    if audio {
        // Decode into memory only. A revision must still seek to speech
        // on each side of the language switch in the original WAV.
        let mut pcm = vec![0.; 24_000];
        for cue in cues.iter().filter(|c| c.track == 0) {
            let frames = restored.playback(cue.start, Some(0))?.read(&mut pcm)?;
            assert!(frames > 0 && pcm.iter().any(|x| x.abs() > 0.001));
        }
    } else {
        assert!(restored.playback(0, None).is_err());
    }
    Ok(restored)
}

fn time_ms(stamp: &str, ext: &str) -> u64 {
    let separator = if ext == "srt" { ',' } else { '.' };
    let (clock, fraction) = stamp.split_once(separator).expect("timestamp separator");
    assert_eq!((clock.len(), fraction.len()), (8, 3), "{stamp}");
    let seconds = clock
        .split(':')
        .fold(0, |t, n| t * 60 + n.parse::<u64>().unwrap());
    seconds * 1000 + fraction.parse::<u64>().unwrap()
}

fn check_exports(dir: &Path, cues: &[Cue], tracks: &[Track]) -> Result<()> {
    // A single auto track can still need both full-language exports.
    for stem in ["transcript", "translation", "ru", "en"] {
        for ext in ["txt", "srt", "vtt"] {
            let name = format!("{stem}.{ext}");
            let text = fs::read_to_string(dir.join(&name))?;
            let mut lines = text.lines();
            if ext == "vtt" {
                assert_eq!(lines.next(), Some("WEBVTT"));
                assert_eq!(lines.next(), Some(""));
            }
            for (i, cue) in cues.iter().enumerate() {
                let track = &tracks[cue.track];
                let expected = match stem {
                    "transcript" => &cue.original,
                    "translation" => &cue.translated,
                    target if cue.source_language(track) == target => &cue.original,
                    _ => &cue.translated,
                };
                let payload = if ext == "txt" {
                    let (start, line) = lines.next().unwrap().split_once("] ").unwrap();
                    assert_eq!(time_ms(start.strip_prefix('[').unwrap(), ext), cue.start);
                    line
                } else {
                    if ext == "srt" {
                        assert_eq!(lines.next().unwrap().parse::<usize>()?, i + 1);
                    }
                    let (start, end) = lines.next().unwrap().split_once(" --> ").unwrap();
                    assert_eq!(
                        (time_ms(start, ext), time_ms(end, ext)),
                        (cue.start, cue.end)
                    );
                    let line = lines.next().unwrap();
                    assert_eq!(lines.next(), Some(""));
                    line
                };
                if tracks.len() == 1 {
                    assert_eq!(payload, expected, "{name} row {i}");
                } else {
                    assert_eq!(
                        payload,
                        format!("{} · {expected}", track.name),
                        "{name} row {i}"
                    );
                }
            }
            assert_eq!(lines.next(), None, "extra content in {name}");
        }
    }
    Ok(())
}

fn editor(project: &Studio, tracks: &[Track], root: &Path, manifest: &Path) -> Result<()> {
    let before = project.cues();
    let original = fs::read(manifest)?;
    // Correct both language labels on the same auto track and clear their
    // translations. Suggestions must use the draft languages in both directions.
    // All other translations must be left alone, even on adjacent rows.
    let mut edits = [
        (EN, RU, "Сегодня хорошая погода."),
        (RU, EN, "The weather is nice today."),
    ]
    .map(|(detected, language, text)| Correction {
        index: before
            .iter()
            .position(|c| c.track == 0 && c.language == Some(detected))
            .unwrap(),
        language: Some(language),
        original: text.into(),
        translated: String::new(),
    });
    let mut job = project.suggest(root.into(), &edits)?;
    let start = Instant::now();
    let mut last = 0;
    let batch = loop {
        let status = job.poll();
        assert!(status.error.is_empty(), "{}", status.error);
        assert_eq!(status.total, edits.len());
        assert!((last..=status.total).contains(&status.completed));
        last = status.completed;
        if status.done {
            break status;
        }
        assert!(start.elapsed() < TIMEOUT, "editor translation timeout");
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(batch.completed, edits.len());
    assert_eq!(batch.suggestions.len(), edits.len());
    assert_eq!(project.cues(), before);
    let mut expected = before;
    for (i, edit) in edits.iter_mut().enumerate() {
        let answer = batch
            .suggestions
            .iter()
            .find(|s| s.index == edit.index)
            .unwrap();
        assert!(
            answer
                .translated
                .to_lowercase()
                .contains(["weather", "погод"][i])
        );
        edit.translated.clone_from(&answer.translated);
        let row = &mut expected[edit.index];
        row.language = edit.language;
        row.original.clone_from(&edit.original);
        row.translated.clone_from(&edit.translated);
    }
    let folder = project.revise(&edits, None)?;
    let copy = folder.join(project.snapshot().revision.ok_or("No revision")?);
    assert_ne!(copy, manifest);
    assert_eq!(project.cues(), expected);
    reopen(&copy, project, tracks, true)?;
    // The shareable export next to the playable revision has no WAV links.
    let export = copy.with_extension("");
    reopen(&export.join("session.dicktator"), project, tracks, false)?;
    check_exports(&export, &expected, tracks)?;
    assert!(fs::read(manifest)? == original, "original project changed");
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    let speech = PathBuf::from(args.next().ok_or(USAGE)?);
    let translations = PathBuf::from(args.next().ok_or(USAGE)?);
    let out = std::path::absolute(
        args.next()
            .map(PathBuf::from)
            .unwrap_or_else(|| input.join("bilingual-test")),
    )?;
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let clips = [
        read_pcm(input.join("ru.pcm"))?,
        read_pcm(input.join("en.pcm"))?,
    ];
    let slot = clips[0].len().max(clips[1].len()) + RATE;
    let slot_ms = (slot * 1000 / RATE) as u64;
    let lanes = TURNS.map(|order| {
        let mut lane = Vec::with_capacity(2 * slot);
        for language in order {
            let clip = &clips[usize::from(language == EN)];
            lane.extend_from_slice(clip);
            lane.resize(lane.len() + slot - clip.len(), 0.);
        }
        lane
    });
    dictation(&speech, &clips, &lanes)?;
    let assets = || Assets {
        speech: SpeechModel::Files(speech.clone()),
        translations: translations.clone(),
    };
    let config = Config {
        mode: Mode::Record,
        tracks: [AUTO, AUTO, "ru"]
            .into_iter()
            .enumerate()
            .map(|(i, language)| Track {
                name: format!("Source {}", i + 1),
                language: language.into(),
            })
            .collect(),
        fallback_language: Some(EN),
        translate: true,
        input: None,
        audio_track: None,
        initial_gain: vec![],
        output: Some(out.clone()),
        text: String::new(),
    };
    // Stop captions after the first turn. Record both turns separately, so
    // the final meter states verify that the two detectors changed independently.
    let live = Studio::start(
        Config {
            mode: Mode::Live,
            translate: false,
            output: None,
            fallback_language: Some(RU),
            ..config.clone()
        },
        assets(),
    )?;
    let captions = stream(&live, &lanes, slot, 0)?;
    assert!(!captions.has_translation && captions.folder.is_none());
    assert!(captions.count > 0 && live.text(true).is_empty());
    println!("Captions OK · automatic and explicit languages, no recording");
    let studio = Studio::start(config.clone(), assets())?;
    let state = stream(&studio, &lanes, 2 * slot, 1)?;
    let folder = state.folder.ok_or("No recording folder")?;
    let cues = studio.cues();
    println!(
        "Recorded {} ms · {} cues · {}",
        state.duration_ms,
        cues.len(),
        folder.display()
    );
    check_turns(&cues, &config.tracks, &TURNS, state.duration_ms, slot_ms);
    let manifest = folder.join("session.dicktator");
    let project = reopen(&manifest, &studio, &config.tracks, true)?;
    check_exports(&folder, &cues, &config.tracks)?;
    editor(&project, &config.tracks, &translations, &manifest)?;
    println!(
        "Recording OK · per-track meters, cue times, editor suggestions and playable revision"
    );

    // Independently import the actual WAVs through the offline transcription path.
    // The third file is manual-only and should still produce an old-format archive.
    for (i, track) in config.tracks.iter().enumerate() {
        let input = folder.join(format!("track-{:02}.wav", i + 1));
        let file = Studio::start(
            Config {
                mode: Mode::File,
                tracks: vec![track.clone()],
                input: Some(input),
                output: None,
                fallback_language: (track.language == AUTO).then_some(TURNS[i][1]),
                ..config.clone()
            },
            assets(),
        )?;
        let state = finished(&file)?;
        let tracks = std::slice::from_ref(track);
        let cues = file.cues();
        check_turns(&cues, tracks, &TURNS[i..=i], state.duration_ms, slot_ms);
        let exported = file.export(&out)?;
        reopen(&exported.join("session.dicktator"), &file, tracks, false)?;
        if track.language == AUTO {
            check_exports(&exported, &cues, tracks)?;
        }
        println!(
            "File {} OK · {} cues · {}",
            i + 1,
            cues.len(),
            exported.display()
        );
    }
    println!("Bilingual Auto OK · TinyLID, TinyASR, RU↔EN, TXT, SRT, WebVTT, v1 and v2 projects");
    Ok(())
}
