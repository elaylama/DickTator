//! Real-time, three-source recording check. Reads only synthetic signed PCM,
//! never the microphone or system audio. The third track has inverted
//! polarity on the right to check the speech mix. Run from the repository root:
//! cargo run --manifest-path Shared/Cargo.toml --release --example check_streams -- DIR 60
//! DIR must contain ru.pcm and en.pcm in 16 kHz mono s16le. Use 3660 seconds
//! to cross the hour boundary. Budget about 1.5 GB per hour. Append --auto
//! to alternate RU and EN every ten seconds on each independent input.
use dicktator_core::{
    studio::{AUTO, Assets, Config, Cue, Mode, Playback, SpeechModel, Studio, Track},
    translation::text_language,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const SOURCES: [(u32, usize, &str); 3] = [(16000, 1, "ru"), (48000, 2, "en"), (44100, 2, "ru")];
const STEP: u64 = 50;
const PERIOD: u64 = 10_000;
const HOUR: u64 = 3_600_000;

fn recovery_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|item| item.unwrap().path())
        .filter(|p| {
            p.file_stem()
                .unwrap()
                .to_string_lossy()
                .starts_with("recovery-")
                && p.extension().is_some_and(|ext| ext == "dicktator")
        })
        .collect()
}

fn language(first: &'static str, turn: u64) -> &'static str {
    match (first, turn % 2) {
        (_, 0) => first,
        ("ru", _) => "en",
        _ => "ru",
    }
}

// Cues can split or join within a sentence. Check the languages by
// audio time, including all complete turns on both sides of an hour.
fn check_turns(cues: &[Cue], track: usize, length: u64) {
    let first = u64::from(track == 2); // the third input starts muted
    let mut heard = vec![false; (length / PERIOD) as usize];
    for cue in cues.iter().filter(|cue| cue.track == track) {
        let turn = (cue.start + cue.end) / 2 / PERIOD;
        assert!(turn >= first, "speech during mute on track {}", track + 1);
        if let Some(present) = heard.get_mut(turn as usize) {
            let expected = language(SOURCES[track].2, turn);
            assert_eq!(
                cue.language.map(|s| s.code()),
                Some(expected),
                "track {}, turn {}",
                track + 1,
                turn + 1
            );
            // The synthetic scripts have no borrowed names or numbers.
            // Check the actual text even if the acoustic label was right.
            assert_eq!(
                text_language(&cue.original),
                Some(expected),
                "original on track {}, turn {}",
                track + 1,
                turn + 1
            );
            assert_eq!(
                text_language(&cue.translated),
                Some(language(expected, 1)),
                "translation on track {}, turn {}",
                track + 1,
                turn + 1
            );
            *present = true;
        }
    }
    for (turn, present) in heard.iter().enumerate().skip(first as usize) {
        assert!(
            present,
            "missing speech on track {}, turn {}",
            track + 1,
            turn + 1
        );
    }
    println!(
        "Track {} · {} bilingual turns verified",
        track + 1,
        heard.len() - first as usize
    );
}

// Check the mix and each solo path across every complete rollover.
// The third synthetic voice starts two seconds after the split.
fn check_hourly_seeks(project: &Studio, duration_ms: u64) {
    const FRAMES_PER_MS: usize = Playback::RATE as usize / 1000;
    const LEAD_MS: u64 = 417;
    const LEAD: usize = LEAD_MS as usize * FRAMES_PER_MS;
    const BLOCK_MS: usize = 125;
    const BLOCK: usize = BLOCK_MS * FRAMES_PER_MS;
    for split in (HOUR..duration_ms.saturating_sub(4_000)).step_by(HOUR as usize) {
        for track in std::iter::once(None).chain((0..SOURCES.len()).map(Some)) {
            let mut sequential = project.playback(split - LEAD_MS, track).unwrap();
            let mut direct = project.playback(split, track).unwrap();
            let mut lead = vec![0.; LEAD * Playback::CHANNELS];
            assert_eq!(sequential.read(&mut lead).unwrap(), LEAD);
            let mut left = vec![0.; BLOCK * Playback::CHANNELS];
            let mut right = vec![0.; left.len()];
            for _ in 0..4_000 / BLOCK_MS {
                assert_eq!(sequential.read(&mut left).unwrap(), BLOCK);
                assert_eq!(direct.read(&mut right).unwrap(), BLOCK);
                assert!(left == right, "seek at {split} ms, track {track:?}");
            }
        }
        println!("Sample-exact seek at {split} ms · mix and all tracks");
    }
}

fn main() {
    let folder = PathBuf::from(env::args_os().nth(1).expect("synthetic speech directory"))
        .canonicalize()
        .unwrap();
    let seconds = env::args().nth(2).map_or(60, |s| s.parse::<u64>().unwrap());
    assert!((20..=86_400).contains(&seconds));
    let auto = match env::args().nth(3).as_deref() {
        None => false,
        Some("--auto") => true,
        _ => panic!("expected --auto after duration"),
    };
    let cycle_ms = if auto { 2 * PERIOD } else { PERIOD };
    let mut tracks = Vec::new();
    let mut samples = Vec::new();
    for (i, (rate, channels, lang)) in SOURCES.into_iter().enumerate() {
        let mut cycle = Vec::new();
        for turn in 0..cycle_ms / PERIOD {
            let voice = language(lang, turn);
            let input = fs::read(folder.join(format!("{voice}.pcm"))).unwrap();
            let speech: Vec<_> = input
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| f32::from(i16::from_le_bytes(*s)) / 32768.)
                .collect();
            assert!(!speech.is_empty());
            let frames = rate as usize * PERIOD as usize / 1000;
            let shift = rate as usize * i;
            let mut block = vec![0.; frames * channels];
            for frame in shift..frames {
                let at = (frame - shift) * 16000 / rate as usize;
                if at >= speech.len() {
                    break;
                }
                block[frame * channels..(frame + 1) * channels].fill(speech[at]);
                if i == 2 {
                    block[frame * channels + 1] = -speech[at];
                }
            }
            cycle.extend(block);
        }
        samples.push(cycle);
        tracks.push(Track {
            name: format!("Test {}", i + 1),
            language: if auto { AUTO } else { lang }.into(),
        });
    }
    let session = Studio::start(
        Config {
            mode: Mode::Record,
            tracks,
            translate: true,
            fallback_language: None,
            initial_gain: vec![100, 75, 0],
            input: None,
            audio_track: None,
            output: Some(folder.join("studio-test")),
            text: String::new(),
        },
        Assets {
            speech: SpeechModel::Files(".build/Models".into()),
            translations: "Vendor/Models".into(),
        },
    )
    .unwrap();
    for (i, (rate, channels, _)) in SOURCES.into_iter().enumerate() {
        assert!(session.feed(i, rate, channels, &[]));
    }
    let mut started = Instant::now();
    let span = Duration::from_millis(STEP);
    let length = seconds * 1000;
    for ms in (0..length).step_by(STEP as usize) {
        if ms == PERIOD {
            assert!(session.set_gain(2, 50));
            let files = recovery_files(session.snapshot().folder.as_deref().unwrap());
            assert_eq!(files.len(), 1);
            let restored = Studio::open_project(&files[0]).unwrap().snapshot();
            assert!(restored.restored.unwrap().recovery);
            assert!((5_000..=ms + 500).contains(&restored.duration_ms));
        }
        if ms == length / 2 {
            session.pause(true);
            let before = session.snapshot().duration_ms;
            thread::sleep(Duration::from_secs(1));
            assert_eq!(session.snapshot().duration_ms, before);
            session.pause(false);
            started += Duration::from_secs(1);
        }
        let due = started + Duration::from_millis(ms);
        thread::sleep((due + span).saturating_duration_since(Instant::now()));
        for (i, (rate, channels, _)) in SOURCES.into_iter().enumerate() {
            // A loopback device may stop sending packets while idle.
            if i == 2 && ms % PERIOD >= 8000 {
                continue;
            }
            let offset = (ms % cycle_ms) as usize * rate as usize / 1000 * channels;
            let count = STEP as usize * rate as usize / 1000 * channels;
            assert!(
                session.feed_timed(
                    i,
                    rate,
                    channels,
                    &samples[i][offset..offset + count],
                    Some(due.elapsed())
                ),
                "{}",
                session.snapshot().error
            );
        }
        if (ms + STEP).is_multiple_of(60_000) {
            let view = session.snapshot();
            println!(
                "{} s · {} cues · {} ms · {}",
                (ms + STEP) / 1000,
                view.count,
                view.duration_ms,
                view.error
            );
        }
    }
    session.stop();
    let end = Instant::now();
    while !session.snapshot().done {
        assert!(end.elapsed() < Duration::from_secs(120));
        thread::sleep(Duration::from_millis(40));
    }
    let state = session.snapshot();
    assert!(state.error.is_empty(), "{}", state.error);
    assert!(state.duration_ms.abs_diff(length) < 500);
    println!("Finalized in {} ms", end.elapsed().as_millis());
    let dir = state.folder.unwrap();
    assert!(recovery_files(&dir).is_empty());
    println!(
        "{} cues · {} ms · {}",
        state.count,
        state.duration_ms,
        dir.display()
    );
    let reopened = Studio::open_project(&dir.join("session.dicktator")).unwrap();
    let cues = reopened.cues();
    assert_eq!(cues, session.cues());
    assert!(cues.windows(2).all(|w| w[0].start <= w[1].start));
    assert!(
        cues.iter()
            .all(|cue| cue.start < cue.end && cue.end <= state.duration_ms),
        "a cue lies outside the recording"
    );
    assert!(
        cues.iter()
            .all(|c| !c.original.is_empty() && !c.translated.is_empty())
    );
    // Restore from PCM16 independently, across segment boundaries. The
    // recording pass measured Float32, so allow for WAV quantization.
    let original = session.waveform().unwrap();
    let scan = Instant::now();
    let restored = loop {
        if let Some(rows) = reopened.waveform() {
            break rows;
        }
        assert!(scan.elapsed() < Duration::from_secs(120));
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(restored.len(), SOURCES.len());
    assert_eq!(original.len(), restored.len());
    for (a, b) in original.iter().zip(restored.iter()) {
        assert!(!a.is_empty() && a.len() == b.len());
        assert!(a.iter().any(|v| *v > 0));
        assert!(a.iter().zip(b).all(|(&x, &y)| x.abs_diff(y) <= 2));
    }
    println!("Waveforms restored in {} ms", scan.elapsed().as_millis());
    for (i, (rate, channels, _)) in SOURCES.into_iter().enumerate() {
        let count = cues.iter().filter(|cue| cue.track == i).count();
        assert!(count > 0);
        if auto {
            check_turns(&cues, i, length);
        }
        let mut frames = 0u64;
        for part in 1..=state.duration_ms.div_ceil(HOUR) {
            let suffix = if part == 1 {
                String::new()
            } else {
                format!("-{part:03}")
            };
            let file = dir.join(format!("track-{:02}{suffix}.wav", i + 1));
            let reader = hound::WavReader::open(file).unwrap();
            assert_eq!(reader.spec().sample_rate, rate);
            assert_eq!(reader.spec().channels as usize, channels);
            if part * HOUR < state.duration_ms {
                assert_eq!(reader.duration(), rate * 3600);
            }
            frames += u64::from(reader.duration());
        }
        let ms = frames * 1000 / u64::from(rate);
        assert!(ms.abs_diff(state.duration_ms) < 2);
        println!(
            "Track {} · {rate} Hz · {channels} ch · {ms} ms · {count} cues",
            i + 1
        );
    }
    check_hourly_seeks(&reopened, state.duration_ms);
    for start in [
        state.duration_ms.saturating_sub(10_000),
        HOUR - 1500,
        HOUR + 500,
    ] {
        if start >= state.duration_ms {
            continue;
        }
        let mut mix = reopened.playback(start, None).unwrap();
        let mut frames = 0u64;
        let mut buf = vec![0.; 16384];
        loop {
            let read = mix.read(&mut buf).unwrap();
            if read == 0 {
                break;
            }
            frames += read as u64;
        }
        assert!((frames / 48).abs_diff(state.duration_ms - start) < 5);
        println!("Seek {start} ms · decoded {} ms", frames / 48);
    }
    println!("All streams, timings and playback verified.");
}
