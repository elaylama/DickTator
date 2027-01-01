//! Feed three bilingual caption tracks at device speed. All audio and text
//! stay in this process. No microphone, output device or project folder.
use super::{Clip, Result, distance, tokens, wav};
use dicktator_core::{
    SAMPLE_RATE,
    studio::{AUTO, Assets, Config, Mode, SpeechModel, SpokenLanguage, Studio, Track},
};
use serde_json::json;
use std::{
    thread,
    time::{Duration, Instant},
};

const LANES: usize = 3;
const TURNS: usize = 12;
const PER_LANGUAGE: usize = LANES * TURNS / 2;
const BLOCK: usize = SAMPLE_RATE as usize / 50;

#[derive(Default)]
struct Conversation {
    audio: Vec<f32>,
    expected: Vec<SpokenLanguage>,
    words: Vec<String>,
}

fn assemble(ru: &[Clip], en: &[Clip]) -> Result<[Conversation; LANES]> {
    if ru.len().min(en.len()) < PER_LANGUAGE {
        return Err("The live check needs 18 clips in each language".into());
    }
    let mut tracks = std::array::from_fn(|_| Conversation::default());
    for (i, track) in tracks.iter_mut().enumerate() {
        for j in (i..PER_LANGUAGE).step_by(LANES) {
            let mut pair = [
                (&ru[j], SpokenLanguage::Russian),
                (&en[j], SpokenLanguage::English),
            ];
            if i % 2 == 1 {
                pair.reverse();
            }
            for (clip, language) in pair {
                track.audio.extend(wav::read(&clip.path)?);
                track.words.extend(tokens(&clip.normalized));
                track.expected.push(language);
            }
        }
    }
    let length = tracks
        .iter()
        .map(|v| v.audio.len())
        .max()
        .unwrap()
        .next_multiple_of(BLOCK);
    for track in &mut tracks {
        // Keep idle sources on the same clock after their last utterance.
        track.audio.resize(length, 0.);
    }
    Ok(tracks)
}

pub(super) fn check(ru: &[Clip], en: &[Clip], translate: bool) -> Result<()> {
    let tracks = assemble(ru, en)?;
    let config = Config {
        mode: Mode::Live,
        tracks: (0..LANES)
            .map(|i| Track {
                name: format!("Input {}", i + 1),
                language: AUTO.into(),
            })
            .collect(),
        translate,
        input: None,
        audio_track: None,
        fallback_language: Some(SpokenLanguage::Russian),
        initial_gain: vec![],
        text: String::new(),
        output: None,
    };
    let job = Studio::start(
        config,
        Assets {
            speech: SpeechModel::Files(".build/Models".into()),
            translations: "Vendor/Models".into(),
        },
    )?;
    let start = Instant::now();
    let mut late = Duration::ZERO;
    let mut refused = false;
    let mut drafts = [0u32; LANES];
    let mut translated = [0u32; LANES];
    let span = Duration::from_millis(20);
    'feed: for offset in (0..tracks[0].audio.len()).step_by(BLOCK) {
        let first = start + span * (offset / BLOCK) as u32;
        let ready = first + span;
        thread::sleep(ready.saturating_duration_since(Instant::now()));
        late = late.max(ready.elapsed());
        for (i, track) in tracks.iter().enumerate() {
            let pcm = &track.audio[offset..offset + BLOCK];
            if !job.feed_timed(i, SAMPLE_RATE, 1, pcm, Some(first.elapsed())) {
                refused = true;
                break 'feed;
            }
        }
        // Sample at the visible Studio refresh rate, before stop. A
        // correct final translation can mask a missing live preview.
        if (offset / BLOCK + 1).is_multiple_of(5) {
            for (i, meter) in job.snapshot().meters.iter().enumerate() {
                if !meter.draft.is_empty() {
                    drafts[i] += 1;
                    translated[i] += u32::from(!meter.translated.is_empty());
                }
            }
        }
    }
    let stop = Instant::now();
    job.stop();
    let state = loop {
        let state = job.snapshot();
        if state.done {
            break state;
        }
        if stop.elapsed() > Duration::from_secs(120) {
            return Err("Timed out finishing live captions".into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    let finish_ms = stop.elapsed().as_millis();
    if !state.error.is_empty() {
        return Err(state.error.into());
    }
    if refused || state.folder.is_some() {
        return Err("Live input was rejected or created a recording".into());
    }

    let cues = job.cues();
    let mut ordered = 0;
    let mut mistakes = 0;
    let mut total = 0;
    for (i, track) in tracks.iter().enumerate() {
        let mut order = vec![];
        let mut words = vec![];
        for cue in cues.iter().filter(|c| c.track == i) {
            let language = cue.language.ok_or("Missing automatic language")?;
            if order.last() != Some(&language) {
                order.push(language);
            }
            if cue.start >= cue.end
                || cue.end > state.duration_ms
                || cue.original.trim().is_empty()
                || (translate && cue.translated.trim().is_empty())
            {
                return Err("Invalid live cue or missing translation".into());
            }
            words.extend(tokens(&cue.original));
        }
        if words.is_empty() || track.words.is_empty() {
            return Err("Empty caption track or reference".into());
        }
        ordered += usize::from(order == track.expected);
        mistakes += distance(&track.words, &words);
        total += track.words.len();
    }
    println!(
        "{}",
        json!({
            "mode":"live", "translate":translate, "tracks":LANES, "turns_per_track":TURNS,
            "duration_ms":state.duration_ms, "max_packet_delay_ms":late.as_millis(),
            "draft_snapshots":drafts, "translated_draft_snapshots":translated,
            "finish_ms":finish_ms, "cues":cues.len(), "tracks_in_expected_order":ordered,
            "words":total, "word_errors":mistakes, "wer_percent":mistakes as f64 * 100. / total as f64,
        })
    );
    Ok(())
}
