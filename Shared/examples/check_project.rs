//! End-to-end check with two synthetic (never personal) 16 kHz s16le inputs.
//! Run from the repository root. An optional second argument imports a file.
use dicktator_core::studio::{Assets, Config, Mode, SpeechModel, Studio, Track};
use std::{
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

fn assets() -> Assets {
    Assets {
        speech: SpeechModel::Files(".build/Models".into()),
        translations: "Vendor/Models".into(),
    }
}
fn track(label: &str, language: &str) -> Track {
    Track {
        name: label.into(),
        language: language.into(),
    }
}
fn wait(session: &Studio) {
    let start = Instant::now();
    while !session.snapshot().done {
        assert!(start.elapsed() < Duration::from_secs(90), "timeout");
        thread::sleep(Duration::from_millis(25));
    }
    let state = session.snapshot();
    assert!(state.error.is_empty(), "{}", state.error);
    assert!(state.count > 0);
    for cue in &state.recent {
        assert!(cue.start < cue.end);
        assert!(!cue.translated.is_empty());
    }
}
fn load(path: &Path) -> Vec<f32> {
    fs::read(path)
        .unwrap()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes(*x) as f32 / 32768.)
        .collect()
}
// Compare the actual signal with a continuous decode. Duration alone cannot
// detect a seek to the wrong phrase or a cold decoder losing one packet.
fn compare_seeks(session: &Studio) {
    let mut reference = Vec::new();
    let mut continuous = session.playback(0, None).unwrap();
    let mut data = [0.; 8192];
    while reference.len() < 17 * 48000 * 2 {
        let frames = continuous.read(&mut data).unwrap();
        if frames == 0 {
            break;
        }
        reference.extend_from_slice(&data[..frames * 2]);
    }
    let mut checked = 0;
    for ms in [11, 747, 2321, 5593, 8961, 14483, 15511] {
        if ms >= session.snapshot().duration_ms {
            continue;
        }
        let mut player = session.playback(ms, None).unwrap();
        let mut delta = 0.;
        let mut energy = 0.;
        let start = ms as usize * 96;
        let end = reference.len().min(start + 96000);
        assert!(end > start);
        for chunk in reference[start..end].chunks(8192) {
            let frames = player.read(&mut data[..chunk.len()]).unwrap();
            assert_eq!(frames * 2, chunk.len());
            for (a, b) in chunk.iter().zip(data.iter()) {
                delta += f64::from(a - b).powi(2);
                energy += f64::from(*a).powi(2);
            }
        }
        // Lossy codecs can synthesize slightly different background noise
        // after a restart. Keep the residual below 0.5% of signal energy.
        assert!(delta <= 0.005 * energy + 1e-7, "misaligned at {ms} ms");
        checked += 1;
    }
    println!("Matched {checked} seeks to continuous playback");
}

fn main() {
    let folder = PathBuf::from(env::args_os().nth(1).expect("synthetic fixture directory"));
    let out = folder.canonicalize().unwrap().join("studio-test");
    let config = Config {
        mode: Mode::Record,
        translate: true,
        text: String::new(),
        tracks: vec![track("Микрофон", "ru"), track("Player", "en")],
        input: None,
        audio_track: None,
        fallback_language: None,
        initial_gain: vec![],
        output: Some(out.clone()),
    };
    if let Some(input) = env::args_os().nth(2) {
        let input = PathBuf::from(input);
        let streams = dicktator_core::studio::audio_tracks(&input).unwrap();
        println!("Audio tracks: {streams:?}");
        let index = env::args().nth(3).map(|s| s.parse::<usize>().unwrap());
        let selected = index.map(|i| streams[i].id);
        let language = env::args().nth(4).unwrap_or("ru".into());
        let imported = Studio::start(
            Config {
                mode: Mode::File,
                input: Some(input),
                audio_track: selected,
                tracks: vec![track("Audio", &language)],
                ..config
            },
            assets(),
        )
        .unwrap();
        wait(&imported);
        println!(
            "{} ms · {} · {}",
            imported.snapshot().duration_ms,
            imported.text(false).trim(),
            imported.text(true).trim()
        );
        let needle = if language == "en" {
            "hello"
        } else {
            "привет"
        };
        assert!(imported.text(false).to_lowercase().contains(needle));
        compare_seeks(&imported);
        let mut data = [0.; 4096];
        for start in [0, imported.snapshot().duration_ms / 2] {
            let mut player = imported.playback(start, None).unwrap();
            let mut frames = 0;
            let mut peak = 0f32;
            loop {
                let n = player.read(&mut data).unwrap();
                if n == 0 {
                    break;
                }
                frames += n;
                peak = data.iter().fold(peak, |prev, v| prev.max(v.abs()));
            }
            assert!(peak > 0.01 && peak <= 1.);
            let expected = imported.snapshot().duration_ms - start;
            println!(
                "Review {start} ms · {} ms decoded · expected {expected}",
                frames / 48
            );
            assert!((frames as u64 / 48).abs_diff(expected) < 100);
        }
        return;
    }
    let mut russian = load(&folder.join("ru.pcm"));
    let mut english = load(&folder.join("en.pcm"));
    let len = russian.len().max(english.len()) + 24000;
    russian.resize(len, 0.);
    english.resize(len, 0.);
    let record = Studio::start(config.clone(), assets()).unwrap();
    record.pause(true);
    assert!(record.feed(0, 16000, 1, &[1.; 800]));
    let elapsed = record.snapshot().duration_ms;
    thread::sleep(Duration::from_millis(70));
    assert_eq!(record.snapshot().duration_ms, elapsed);
    record.pause(false);
    let mut draft = false;
    let start = Instant::now();
    for (i, (left, right)) in russian.chunks(800).zip(english.chunks(800)).enumerate() {
        thread::sleep(Duration::from_millis((i as u64 + 1) * 50).saturating_sub(start.elapsed()));
        assert!(record.feed(0, 16000, 1, left));
        let stereo: Vec<f32> = right.iter().flat_map(|x| [*x, *x]).collect();
        assert!(record.feed(1, 16000, 2, &stereo));
        draft |= record
            .snapshot()
            .meters
            .iter()
            .any(|m| !m.draft.is_empty() && !m.translated.is_empty());
    }
    record.stop();
    wait(&record);
    assert!(draft, "no live translation");
    let state = record.snapshot();
    let mut mixed = record.playback(250, None).unwrap();
    let mut a = record.playback(250, Some(0)).unwrap();
    let mut b = record.playback(250, Some(1)).unwrap();
    assert!(record.playback(250, Some(2)).is_err());
    let mut buffers = [[0.; 4096]; 3];
    loop {
        let count = mixed.read(&mut buffers[0]).unwrap();
        assert_eq!(count, a.read(&mut buffers[1]).unwrap());
        assert_eq!(count, b.read(&mut buffers[2]).unwrap());
        if count == 0 {
            break;
        }
        for i in 0..count * 2 {
            assert_eq!(buffers[0][i], (buffers[1][i] + buffers[2][i]) * 0.5);
        }
    }
    assert!(state.meters.iter().all(|m| m.active));
    assert!(!record.feed(0, 16000, 1, &[1.; 800]));
    let dir = state.folder.unwrap();
    let reopened = Studio::open_project(&dir.join("session.dicktator")).unwrap();
    assert_eq!(reopened.cues(), record.cues());
    assert_eq!(reopened.snapshot().duration_ms, state.duration_ms);
    assert_eq!(reopened.snapshot().restored.unwrap().tracks.len(), 2);
    let mut restored = reopened.playback(250, Some(1)).unwrap();
    assert_eq!(restored.read(&mut buffers[0]).unwrap(), 2048);
    assert_eq!(
        record
            .playback(250, Some(1))
            .unwrap()
            .read(&mut buffers[1])
            .unwrap(),
        2048
    );
    assert_eq!(buffers[0], buffers[1]);
    println!(
        "Captured {} ms and {} cues in {}",
        state.duration_ms,
        state.count,
        dir.display()
    );
    let text = record.text(false).to_lowercase();
    println!("{text}{}", record.text(true));
    assert!(text.contains("привет") && text.contains("hello"));
    assert!(record.text(true).to_lowercase().contains("weather"));
    for ext in ["vtt", "srt", "txt"] {
        let ru = fs::read_to_string(dir.join(format!("ru.{ext}")))
            .unwrap()
            .to_lowercase();
        let en = fs::read_to_string(dir.join(format!("en.{ext}")))
            .unwrap()
            .to_lowercase();
        assert!(ru.contains("привет") && !ru.contains("hello"));
        assert!(en.contains("weather") && en.contains("hello"));
    }
    let mut lengths = vec![];
    for i in 0..2 {
        let file = dir.join(format!("track-0{}.wav", i + 1));
        let reader = hound::WavReader::open(&file).unwrap();
        assert_eq!(reader.spec().channels, (i + 1) as u16);
        lengths.push(reader.duration());
        let imported = Studio::start(
            Config {
                mode: Mode::File,
                input: Some(file),
                tracks: vec![config.tracks[i].clone()],
                ..config.clone()
            },
            assets(),
        )
        .unwrap();
        wait(&imported);
        let one = imported.text(false).to_lowercase();
        assert!(one.contains(if i == 0 { "привет" } else { "hello" }));
        let first = imported.export(&out).unwrap();
        let other = imported.export(&out).unwrap();
        assert_ne!(first, other);
        for suffix in ["txt", "srt", "vtt"] {
            for stem in ["transcript", "translation"] {
                let f = format!("{stem}.{suffix}");
                assert!(fs::metadata(dir.join(&f)).unwrap().len() > 10);
                assert_eq!(
                    fs::read(first.join(&f)).unwrap(),
                    fs::read(other.join(&f)).unwrap()
                );
            }
        }
    }
    assert_eq!(lengths[0], lengths[1]);
    let live = Studio::start(
        Config {
            mode: Mode::Live,
            ..config
        },
        assets(),
    )
    .unwrap();
    for block in russian.chunks(800) {
        assert!(live.feed(0, 16000, 1, block));
    }
    live.stop();
    wait(&live);
    assert!(live.snapshot().folder.is_none());
    assert!(live.playback(0, None).is_err());
    println!(
        "OK · pause, stereo, simultaneous speech, translation, live privacy, reimport and export"
    );
}
