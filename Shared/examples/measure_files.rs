//! Offline FLEURS evaluation of file import, live captions and dictation.
//! No network, transcripts, filenames or per-clip results in the report.
//! --auto uses the opposite fallback so a correct transcript cannot come
//! from supplying the expected language to the detector. --dictation
//! compares both choices on identical PCM blocks. --dialogues tests
//! automatic language changes between two consecutive speakers.
#[path = "measure/dialogues.rs"]
mod dialogues;
#[path = "measure/dictation.rs"]
mod dictation;
#[path = "measure/live.rs"]
mod live;
#[path = "measure/wav.rs"]
mod wav;

use dicktator_core::studio::{
    AUTO, Assets, Config, Cue, Mode, SpeechModel, SpokenLanguage, Studio, Track,
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Component, Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Clip {
    id: u64,
    path: PathBuf,
    raw: String,
    normalized: String,
}

fn corpus(dir: &Path) -> Result<Vec<Clip>> {
    let mut clips = Vec::new();
    let mut seen = HashSet::new();
    for line in fs::read_to_string(dir.join("rows.tsv"))?.lines() {
        let fields = line.split('\t').collect::<Vec<_>>();
        let [id, file, raw, normalized, ..] = fields.as_slice() else {
            return Err("Invalid FLEURS row".into());
        };
        let path = Path::new(file);
        if !matches!(
            path.components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) || !file.ends_with(".wav")
            || !seen.insert(file.to_string())
            || normalized.is_empty()
        {
            return Err("Expected a distinct WAV basename and non-empty reference".into());
        }
        let path = dir.join(path);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err("Expected an unpacked regular WAV file".into());
        }
        clips.push(Clip {
            id: id.parse()?,
            path,
            raw: raw.to_string(),
            normalized: normalized.to_string(),
        });
    }
    if clips.is_empty() {
        return Err("No clips in split".into());
    }
    Ok(clips)
}

fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn distance<T: Eq>(a: &[T], b: &[T]) -> usize {
    let mut row = (0..=b.len()).collect::<Vec<_>>();
    for (i, x) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (row[j].min(row[j + 1]) + 1).min(previous + usize::from(x != y));
            previous = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

// Corpus chrF2. Count clipped character n-grams separately per clip so
// words from a neighbouring recording cannot match a missing translation.
#[derive(Default)]
struct ChrF {
    counts: [(usize, usize, usize); 6],
}

impl ChrF {
    fn add(&mut self, reference: &str, hypothesis: &str) {
        let chars = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<Vec<_>>();
        let (a, b) = (chars(reference), chars(hypothesis));
        for (i, (refs, hyps, hits)) in self.counts.iter_mut().enumerate() {
            let n = i + 1;
            *refs += a.windows(n).len();
            *hyps += b.windows(n).len();
            let mut left = HashMap::<_, usize>::new();
            for group in a.windows(n) {
                *left.entry(group).or_default() += 1;
            }
            for group in b.windows(n) {
                if let Some(count) = left.get_mut(group)
                    && *count > 0
                {
                    *hits += 1;
                    *count -= 1;
                }
            }
        }
    }

    fn score(&self) -> f64 {
        let (mut p, mut r, mut n) = (0., 0., 0.);
        for (refs, hyps, hits) in self.counts {
            if refs > 0 && hyps > 0 {
                p += hits as f64 / hyps as f64;
                r += hits as f64 / refs as f64;
                n += 1.;
            }
        }
        if p == 0. {
            return 0.;
        }
        500. * p * r / (n * (4. * p + r))
    }
}

fn transcribe(
    path: &Path,
    selection: &str,
    fallback: Option<SpokenLanguage>,
    translate: bool,
) -> Result<(u64, Vec<Cue>)> {
    let config = Config {
        mode: Mode::File,
        tracks: vec![Track {
            name: "FLEURS".into(),
            language: selection.into(),
        }],
        translate,
        input: Some(path.to_owned()),
        audio_track: None,
        fallback_language: fallback,
        initial_gain: vec![],
        text: String::new(),
        output: None,
    };
    let assets = Assets {
        speech: SpeechModel::Files(".build/Models".into()),
        translations: "Vendor/Models".into(),
    };
    let start = Instant::now();
    let job = Studio::start(config, assets)?;
    let state = loop {
        let view = job.snapshot();
        if view.done {
            break view;
        }
        if start.elapsed() > Duration::from_secs(120) {
            job.stop();
            return Err("Timed out processing a clip".into());
        }
        thread::sleep(Duration::from_millis(1));
    };
    if !state.error.is_empty() {
        return Err(state.error.into());
    }
    Ok((state.duration_ms, job.cues()))
}

fn evaluate(
    source: &[Clip],
    target: &[Clip],
    language: &str,
    translate: bool,
    auto: bool,
) -> Result<()> {
    let selection = if auto { AUTO } else { language };
    let opposite = if language == "ru" {
        SpokenLanguage::English
    } else {
        SpokenLanguage::Russian
    };
    let mut other_language = 0;
    let mut references = HashMap::new();
    for row in target {
        if let Some(old) = references.insert(row.id, &row.raw)
            && old != &row.raw
        {
            return Err("Conflicting target references for one sentence ID".into());
        }
    }
    let mut elapsed = Vec::new();
    let (mut words, mut word_errors, mut chars, mut char_errors) = (0, 0, 0, 0);
    let (mut audio_ms, mut empty, mut invalid, mut missing, mut paired) = (0_u64, 0, 0, 0, 0);
    let mut prompts = HashSet::new();
    let mut score = ChrF::default();
    for clip in source {
        let start = Instant::now();
        let (duration_ms, cues) =
            transcribe(&clip.path, selection, auto.then_some(opposite), translate)?;
        if auto
            && cues
                .iter()
                .any(|cue| cue.language.map(SpokenLanguage::code) != Some(language))
        {
            other_language += 1;
        }
        let mut original = String::new();
        let mut translated = String::new();
        for cue in cues {
            invalid += usize::from(cue.start >= cue.end || cue.end > duration_ms);
            original.push_str(&cue.original);
            original.push(' ');
            translated.push_str(&cue.translated);
            translated.push(' ');
        }
        elapsed.push(start.elapsed().as_secs_f64() * 1000.);
        audio_ms += duration_ms;
        let expected = tokens(&clip.normalized);
        let actual = tokens(&original);
        empty += usize::from(actual.is_empty());
        words += expected.len();
        word_errors += distance(&expected, &actual);
        let letters = |list: &[String]| list.concat().chars().collect::<Vec<_>>();
        let expected = letters(&expected);
        chars += expected.len();
        char_errors += distance(&expected, &letters(&actual));
        if translate {
            missing += usize::from(translated.trim().is_empty());
            if let Some(reference) = references.get(&clip.id) {
                paired += 1;
                prompts.insert(clip.id);
                score.add(reference, &translated);
            }
        }
    }
    if words == 0 || audio_ms == 0 {
        return Err("Empty reference or audio".into());
    }
    let first = elapsed[0];
    elapsed.sort_by(f64::total_cmp);
    let percentile = |p: usize| elapsed[(elapsed.len() * p).div_ceil(100) - 1];
    let ms = elapsed.iter().sum::<f64>();
    println!(
        "{}",
        json!({
            "language": language, "selection": selection, "clips": source.len(), "audio_ms": audio_ms,
            "clips_with_unexpected_language": auto.then_some(other_language),
            "total_ms": ms, "real_time_factor": ms / audio_ms as f64, "first_ms": first,
            "p50_ms": percentile(50), "p95_ms": percentile(95),
            "word_errors": word_errors, "words": words, "wer_percent": word_errors as f64 * 100. / words as f64,
            "character_errors": char_errors, "characters": chars, "cer_percent": char_errors as f64 * 100. / chars as f64,
            "empty_transcripts": empty, "invalid_cues": invalid,
            "paired_clips": paired, "paired_prompts": prompts.len(),
            "chrf2": (paired > 0).then(|| score.score()), "empty_translations": translate.then_some(missing)
        })
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let base = PathBuf::from(args.next().ok_or("Expected FLEURS root")?);
    let split = args.next().ok_or("Expected dev or test")?;
    let mut args = args.peekable();
    let limit = args
        .next_if(|v| !v.starts_with("--"))
        .map(|v| v.parse::<usize>())
        .transpose()?
        .unwrap_or(usize::MAX);
    let mut dialogues = false;
    let (mut translate, mut auto, mut dictation, mut live) = (true, false, false, false);
    for flag in args {
        match flag.as_str() {
            "--asr-only" if translate => translate = false,
            "--auto" if !auto => auto = true,
            "--dialogues" if !dialogues => dialogues = true,
            "--dictation" if !dictation => dictation = true,
            "--live" if !live => live = true,
            _ => {
                return Err(
                    "Expected --asr-only, --auto, --dialogues, --dictation or --live once each"
                        .into(),
                );
            }
        }
    }
    if !matches!(split.as_str(), "dev" | "test")
        || limit == 0
        || dictation && (auto || !translate || live)
        || live && (limit != usize::MAX || auto)
        || dialogues && (dictation || live || auto)
    {
        return Err(
            "Usage: measure_files ROOT dev|test [--live [--asr-only] | [COUNT_PER_LANGUAGE] [--dictation | [--asr-only] [--auto | --dialogues]]]".into(),
        );
    }
    let ru = corpus(&base.join("ru").join(&split))?;
    let en = corpus(&base.join("en").join(&split))?;
    if dialogues {
        let count = if limit == usize::MAX { 64 } else { limit };
        return dialogues::check(&ru, &en, count, translate);
    }
    if live {
        return live::check(&ru, &en, translate);
    }
    if dictation {
        dictation::compare(&ru[..limit.min(ru.len())], "ru")?;
        return dictation::compare(&en[..limit.min(en.len())], "en");
    }
    evaluate(&ru[..limit.min(ru.len())], &en, "ru", translate, auto)?;
    evaluate(&en[..limit.min(en.len())], &ru, "en", translate, auto)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_metrics_include_deletions_and_substitutions() {
        assert_eq!(tokens("Ёлка, TEST 42!"), ["елка", "test", "42"]);
        assert_eq!(distance(&tokens("one two three"), &tokens("two four")), 2);
        assert_eq!(distance(&tokens("hello"), &[]), 1);
        assert_eq!(distance(&[], &tokens("hello")), 1);
    }

    #[test]
    fn chrf_ignores_whitespace_but_counts_case_and_clips_repeated_grams() {
        let mut metric = ChrF::default();
        metric.add("абв г д", "абвгд");
        assert!((metric.score() - 100.).abs() < 1e-9);
        let mut repeated = ChrF::default();
        repeated.add("A", "AAAAAA");
        assert_eq!(repeated.counts[0], (1, 6, 1));
        repeated.add("A", "a");
        assert!(repeated.score() > 0. && repeated.score() < 50.);
    }
}
