//! Offline, balanced RU/EN FLEURS evaluation. Run from the repository root:
//! cargo run --release --manifest-path Shared/Cargo.toml --example measure_language -- DIR test 64
//! For aligned perturbations, append --reference CLEAN_DIR. Speech spans come
//! from same-length, same-name clean WAVs. Only DIR is sent to the detector.
//! DIR/{ru,en}/{dev,test} contains rows.tsv and its unpacked WAVs. Only totals
//! are printed. The opposite fallback prevents a guess from passing as a detection.
use dicktator_core::{
    LANGUAGES, Models,
    language::{DetectorModel, LanguageModel, SpeechChunk, StreamingDetector},
    studio::SpeechModel,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tinyasr::VadState;

#[path = "measure/wav.rs"]
mod wav;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str =
    "measure_language <fleurs-directory> <dev|test> [pairs] [--reference CLEAN_DIR]";
const FRAME: usize = 512;

fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for row in fs::read_to_string(dir.join("rows.tsv"))?.lines() {
        let name = row.split('\t').nth(1).ok_or("Missing WAV column")?;
        let path = Path::new(name);
        if !matches!(
            path.components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) || !name.ends_with(".wav")
            || !seen.insert(name.to_owned())
            || !fs::symlink_metadata(dir.join(path))?.is_file()
        {
            return Err("Expected unique, unpacked WAV basenames".into());
        }
        paths.push(dir.join(path));
    }
    Ok(paths)
}

struct Clip {
    audio: Vec<f32>,
    speech: Range<usize>,
}

impl Clip {
    fn read(models: &Models, path: &Path, reference: Option<&Path>) -> Result<Self> {
        let audio = wav::read(path)?;
        let aligned = if let Some(dir) = reference {
            let file = dir.join(path.file_name().ok_or(USAGE)?);
            if !fs::symlink_metadata(&file)?.is_file() {
                return Err("Expected an unpacked reference WAV".into());
            }
            let clean = wav::read(&file)?;
            if clean.len() != audio.len() {
                return Err("Reference WAV length mismatch".into());
            }
            Some(clean)
        } else {
            None
        };
        let timing = aligned.as_ref().unwrap_or(&audio);
        let mut state = VadState::new();
        let mut start = None;
        let mut end = 0;
        for (i, frame) in timing.as_chunks::<FRAME>().0.iter().enumerate() {
            let p = models.voice_activity().chunk(&mut state, frame);
            if p > 0.5 {
                start.get_or_insert(i * FRAME);
            }
            if p > 0.35 {
                end = (i + 1) * FRAME;
            }
        }
        let start = start.ok_or("No speech in FLEURS sample")?;
        Ok(Self {
            audio,
            speech: start..end,
        })
    }

    // Artificial hard cut, including mid-word splices. This is a turn-taking
    // stress test, not a test of overlapping speakers.
    fn turn(&self) -> &[f32] {
        let voice = &self.audio[self.speech.clone()];
        &voice[..voice.len().min(56_000)]
    }
}

#[derive(Default)]
struct Changes {
    ordered_ms: Vec<usize>,
    wrong_ms: Vec<usize>,
    early: usize,
    repeated: usize,
    missing: usize,
    flush: usize,
}

impl Changes {
    fn add(&mut self, tags: &[(&str, usize, bool)], first: usize, split: usize, missed: usize) {
        self.wrong_ms.push(missed / 16);
        match tags {
            &[(a, t, _), (b, u, flush)] if a == LANGUAGES[first] && b == LANGUAGES[1 - first] => {
                if u <= split {
                    self.early += 1;
                } else if t > split {
                    self.missing += 1;
                } else {
                    self.ordered_ms.push((u - split) / 16);
                    self.flush += usize::from(flush);
                }
            }
            many if many.len() > 2 => self.repeated += 1,
            _ => self.missing += 1,
        }
    }

    fn report(&mut self) -> Option<serde_json::Value> {
        if self.wrong_ms.is_empty() {
            return None;
        }
        self.ordered_ms.sort_unstable();
        self.wrong_ms.sort_unstable();
        Some(json!({
            "ordered": self.ordered_ms.len(), "flush_only": self.flush,
            "early": self.early, "repeated": self.repeated, "missing_or_out_of_order": self.missing,
            "second_p50_ms": percentile(&self.ordered_ms, 50), "second_p95_ms": percentile(&self.ordered_ms, 95),
            "wrong_p50_ms": percentile(&self.wrong_ms, 50), "wrong_p95_ms": percentile(&self.wrong_ms, 95)
        }))
    }
}

fn percentile(sorted: &[usize], q: usize) -> Option<usize> {
    sorted
        .get((sorted.len() * q).div_ceil(100).saturating_sub(1))
        .copied()
}

#[derive(Default)]
struct Stats {
    changes: Changes,
    runs: usize,
    first_right: usize,
    unknown: usize,
    majority: usize,
    exact: usize,
    samples: usize,
    wrong: usize,
    audio: usize,
    elapsed_us: u128,
    delays: Vec<usize>,
}

impl Stats {
    fn run(
        &mut self,
        models: &Models,
        lid: &Arc<LanguageModel>,
        pcm: &[f32],
        first: usize,
        spans: &[Range<usize>],
    ) -> Result<()> {
        let start = Instant::now();
        let mut detector = StreamingDetector::new(models, Arc::clone(lid), LANGUAGES[1 - first])?;
        let mut sent = 0;
        let mut missed = [0; 2];
        let mut record = |chunk: SpeechChunk<'_>| {
            let end = sent + chunk.pcm.len();
            if chunk.start_sample != sent as u64 || pcm.get(sent..end) != Some(chunk.pcm) {
                return Err("Lost, repeated or altered PCM");
            }
            for (i, span) in spans.iter().enumerate() {
                if chunk.language != LANGUAGES[first ^ i] {
                    missed[i] += end.min(span.end).saturating_sub(sent.max(span.start));
                }
            }
            sent = end;
            Ok(())
        };
        // Times describe the amount of input needed to see each label.
        // Keep a decision made only at flush distinct from a live switch.
        let mut tags = Vec::with_capacity(spans.len());
        let mut observe = |language: Option<&'static str>, at, flush| {
            if let Some(lang) = language
                && tags.last().map(|&(s, _, _)| s) != Some(lang)
            {
                tags.push((lang, at, flush));
            }
        };
        for (i, frame) in pcm.chunks(FRAME).enumerate() {
            detector.push(frame, &mut record)?;
            observe(
                detector.active_language(),
                ((i + 1) * FRAME).min(pcm.len()),
                false,
            );
        }
        detector.finish(record)?;
        observe(detector.active_language(), pcm.len(), true);
        if sent != pcm.len() {
            return Err("Missing final samples".into());
        }
        self.elapsed_us += start.elapsed().as_micros();
        self.runs += 1;
        self.audio += pcm.len();
        self.samples += spans.iter().map(Range::len).sum::<usize>();
        self.wrong += missed.iter().sum::<usize>();
        self.exact += usize::from(missed == [0, 0]);
        self.majority += usize::from(spans.iter().zip(missed).all(|(s, n)| 2 * n < s.len()));
        if let [_, second] = spans {
            self.changes
                .add(&tags, first, second.start, missed.iter().sum());
        }
        if let Some(&(language, at, _)) = tags.first() {
            self.first_right += usize::from(language == LANGUAGES[first]);
            self.delays.push(at.saturating_sub(spans[0].start) / 16);
        } else {
            self.unknown += 1;
        }
        Ok(())
    }

    fn print(mut self, test: &str) {
        self.delays.sort_unstable();
        println!(
            "{}",
            json!({
                "scenario": test, "switch": self.changes.report(), "runs": self.runs, "first_correct": self.first_right,
                "unknown": self.unknown, "majority_every_turn": self.majority,
                "all_samples_correct": self.exact, "labeled_samples": self.samples,
                "wrong_samples": self.wrong, "audio_ms": self.audio / 16,
                "detector_us": self.elapsed_us, "first_p50_ms": percentile(&self.delays, 50),
                "first_p95_ms": percentile(&self.delays, 95),
            })
        );
    }
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let root = PathBuf::from(args.next().ok_or(USAGE)?);
    let split = args
        .next()
        .filter(|v| v == "dev" || v == "test")
        .ok_or(USAGE)?;
    let [ru, en] = LANGUAGES.map(|lang| files(&root.join(lang).join(&split)));
    let corpus = [ru?, en?];
    let available = corpus[0].len().min(corpus[1].len());
    let count = match args.next_if(|s| s != "--reference") {
        Some(n) => n.to_str().ok_or(USAGE)?.parse::<usize>()?,
        None => available,
    };
    let reference = match args.next() {
        Some(flag) if flag == "--reference" => Some(PathBuf::from(args.next().ok_or(USAGE)?)),
        Some(_) => return Err(USAGE.into()),
        None => None,
    };
    let [ref_ru, ref_en] =
        LANGUAGES.map(|lang| reference.as_ref().map(|dir| dir.join(lang).join(&split)));
    if count == 0 || count > available || args.next().is_some() {
        return Err(USAGE.into());
    }
    let models = SpeechModel::Files(".build/Models".into()).load()?;
    let start = Instant::now();
    let lid = DetectorModel::Files(".build/Models".into()).load()?;
    println!(
        "{}",
        json!({"pairs": count, "tinylid_load_us": start.elapsed().as_micros(), "reference_timing": reference.is_some()})
    );
    let mut results = BTreeMap::<String, Stats>::new();
    for index in 0..count {
        let clips = [
            Clip::read(&models, &corpus[0][index], ref_ru.as_deref())?,
            Clip::read(&models, &corpus[1][index], ref_en.as_deref())?,
        ];
        for (first, clip) in clips.iter().enumerate() {
            let mut evaluate = |test, pcm: &[f32], spans: &[Range<usize>]| {
                results
                    .entry(test)
                    .or_default()
                    .run(&models, &lid, pcm, first, spans)
            };
            evaluate(
                "full".into(),
                &clip.audio,
                std::slice::from_ref(&clip.speech),
            )?;
            for ms in [500, 1000, 2000, 4000] {
                let start = clip.speech.start.saturating_sub(1024);
                let end = (clip.speech.start + ms * 16).min(clip.speech.end);
                let span = (clip.speech.start - start)..(end - start);
                evaluate(
                    format!("prefix_{ms}ms"),
                    &clip.audio[start..end],
                    std::slice::from_ref(&span),
                )?;
            }
            for gap in [0, 100, 400] {
                let mut pcm = clip.turn().to_vec();
                let end = pcm.len();
                let next = end + gap * 16;
                pcm.resize(next, 0.);
                pcm.extend_from_slice(clips[1 - first].turn());
                evaluate(format!("switch_{gap}ms"), &pcm, &[0..end, next..pcm.len()])?;
            }
        }
    }
    for (test, stats) in results {
        stats.print(&test);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_visible_ordered_changes_and_reports_flush_separately() {
        let [ru, en] = LANGUAGES;
        let mut stats = Changes::default();
        assert!(stats.report().is_none());
        let split = 16_000;
        let first = (ru, split / 2, false);
        let second = (en, split + 8_000, false);
        for tags in [
            &[first, second][..],
            &[first, (en, split + 16_000, true)],
            &[first, (en, split, false)],
            &[first, second, (ru, split + 9_000, true)],
            &[(ru, split + 10, false), second],
            &[(en, split, false)],
            &[],
        ] {
            stats.add(tags, 0, split, 320);
        }
        let report = stats.report().unwrap();
        assert_eq!(report["ordered"], 2);
        assert_eq!(report["flush_only"], 1);
        assert_eq!(report["early"], 1);
        assert_eq!(report["repeated"], 1);
        assert_eq!(report["missing_or_out_of_order"], 3);
        assert_eq!(report["second_p50_ms"], 500);
        assert_eq!(report["second_p95_ms"], 1000);
        assert_eq!(report["wrong_p50_ms"], 20);
    }
}
