//! Replay the same 50 ms microphone blocks through manual and Auto dictation.
//! Keep the two transcripts only until the paired comparison is complete.
use super::{Clip, Result, distance, tokens, wav};
use dicktator_core::{
    Decoder, Models,
    language::{AutoDecoder, DetectorModel, Dictation, LanguageModel},
    studio::SpeechModel,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

const BLOCK: usize = 800;

#[derive(Default)]
struct Stats {
    errors: usize,
    empty: usize,
    unexpected: usize,
    incorrect_final: usize,
    unknown_final: usize,
    cost_ms: f64,
    finish_ms: Vec<f64>,
}

fn percentile(values: &[f64], p: usize) -> Option<f64> {
    values
        .get((values.len() * p).div_ceil(100).checked_sub(1)?)
        .copied()
}

impl Stats {
    fn run(
        &mut self,
        model: &Models,
        detector: Option<&Arc<LanguageModel>>,
        language: &'static str,
        input: &[f32],
        reference: &[String],
    ) -> Result<(String, Option<f64>)> {
        let start = Instant::now();
        let mut session = if let Some(lid) = detector {
            let opposite = if language == "ru" { "en" } else { "ru" };
            Dictation::Auto(AutoDecoder::new(model, lid.clone(), opposite)?)
        } else {
            Dictation::Manual(Decoder::new(model, language)?)
        };
        // Submit blocks without sleeping. Model the queue behind a real-time
        // producer but exclude device, display and paste latency.
        let mut ready = 0.0_f64;
        let mut first = None;
        let mut wrong = false;
        let mut samples = 0;
        for block in input.chunks(BLOCK) {
            let tick = Instant::now();
            let draft = session.try_push(block)?;
            wrong |= session
                .active_language()
                .is_some_and(|lang| lang != language);
            samples += block.len();
            ready = ready.max(samples as f64 / 16.) + tick.elapsed().as_secs_f64() * 1000.;
            if first.is_none() && draft.is_some_and(|s| !s.trim().is_empty()) {
                first = Some(ready);
            }
        }
        let end = Instant::now();
        let (text, last) = session.try_finish()?;
        self.finish_ms.push(end.elapsed().as_secs_f64() * 1000.);
        self.cost_ms += start.elapsed().as_secs_f64() * 1000.;
        let incorrect = last.is_some_and(|lang| lang != language);
        self.unexpected += usize::from(wrong || incorrect);
        self.incorrect_final += usize::from(incorrect);
        self.unknown_final += usize::from(last.is_none());
        let actual = tokens(&text);
        self.errors += distance(reference, &actual);
        self.empty += usize::from(actual.is_empty());
        Ok((text, first))
    }

    fn summary(&mut self, words: usize, audio_ms: f64) -> Value {
        self.finish_ms.sort_by(f64::total_cmp);
        json!({
            "word_errors":self.errors, "wer_percent":self.errors as f64 * 100. / words as f64,
            "empty_transcripts":self.empty, "clips_with_unexpected_language":self.unexpected,
            "incorrect_final":self.incorrect_final, "unknown_final":self.unknown_final,
            "total_ms":self.cost_ms, "real_time_factor":self.cost_ms/audio_ms,
            "finish_p50_ms":percentile(&self.finish_ms, 50),
            "finish_p95_ms":percentile(&self.finish_ms, 95),
        })
    }
}

pub(super) fn compare(clips: &[Clip], language: &'static str) -> Result<()> {
    let model = SpeechModel::Files(".build/Models".into()).load()?;
    let lid = DetectorModel::Files(".build/Models".into()).load()?;
    let (mut manual, mut auto) = (Stats::default(), Stats::default());
    let (mut same, mut words, mut count) = (0, 0, 0_u64);
    let mut delays = Vec::new();
    for (i, clip) in clips.iter().enumerate() {
        let audio = wav::read(&clip.path)?;
        let reference = tokens(&clip.normalized);
        count += audio.len() as u64;
        words += reference.len();
        let run =
            |stats: &mut Stats, detector| stats.run(&model, detector, language, &audio, &reference);
        let ((fixed, t0), (detected, t1)) = if i.is_multiple_of(2) {
            (run(&mut manual, None)?, run(&mut auto, Some(&lid))?)
        } else {
            let result = run(&mut auto, Some(&lid))?;
            (run(&mut manual, None)?, result)
        };
        same += usize::from(fixed == detected);
        if let (Some(a), Some(b)) = (t0, t1) {
            delays.push(b - a);
        }
    }
    if words == 0 || count == 0 {
        return Err("Empty reference or audio".into());
    }
    let duration = count as f64 / 16.;
    delays.sort_by(f64::total_cmp);
    println!(
        "{}",
        json!({
            "mode":"dictation", "language":language, "clips":clips.len(), "words":words,
            "audio_ms":duration, "identical_transcripts":same,
            "manual":manual.summary(words, duration), "auto":auto.summary(words, duration),
            "paired_drafts":delays.len(),
            "draft_delta_p50_ms":percentile(&delays, 50),
            "draft_delta_p95_ms":percentile(&delays, 95),
        })
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_drafts_do_not_become_zero_delay() {
        assert_eq!(percentile(&[], 50), None);
        assert_eq!(percentile(&[-32., 80., 420.], 50), Some(80.));
        assert_eq!(percentile(&[-32., 80., 420.], 95), Some(420.));
    }
}
