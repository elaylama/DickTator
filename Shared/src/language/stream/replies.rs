//! Short turns can finish before the normal language probes. These
//! checks only choose a decoder and a cut in the original PCM.
use super::{
    FIRST_LOOK, FRAME, MIN_EVIDENCE, ONSET_PROBES, Phase, RESET_VAD, STEP, Score,
    StreamingDetector, WINDOW,
};

const GAP_POWER: f32 = 3e-8; // approximately −75 dBFS
const SHORT_LIMIT: usize = 34 * FRAME;
const SHORT_CONTEXT: usize = 12 * FRAME;

#[derive(Clone, Copy)]
pub(super) enum Rapid {
    // First is a digitally separated opening word. Ready holds the already
    // confirmed second reply until the next frame or a stop. Follow permits
    // further brief replies until sustained speech or a longer pause.
    Off,
    First,
    Ready {
        length: usize,
        language: &'static str,
    },
    Follow,
}

impl StreamingDetector<'_> {
    // A short reply can end before the first normal probe. A 48 ms
    // digital gap or a sustained drop in level can mark its boundary.
    pub(super) fn short_boundary(&self) -> Option<&'static str> {
        let Phase::Onset(start) = self.phase else {
            return None;
        };
        let n = self.pending.len();
        let end = n.saturating_sub(self.quiet);
        if self.quiet == 0 || end < start + MIN_EVIDENCE || end > start + WINDOW {
            return None;
        }
        // A quiet consonant or a low noise floor can cross -80 dBFS.
        // Only a run of exact zeros signals a digitally separated turn.
        let edge = n - FRAME * 3 / 2;
        let digital = self.silent >= FRAME
            && self.pending[edge..].iter().all(|&v| v == 0.)
            && self.pending[edge - FRAME..edge].iter().any(|&v| v != 0.);
        // At the very start a brief hesitation can belong to a longer
        // sentence. Until its language is known, require a digital gap or
        // let the regular detector wait for more words.
        let pause = self.active.is_some() && self.quiet == RESET_VAD && self.silent == 0 && {
            let power = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
            power(&self.pending[n - 2 * FRAME..]) < 0.02 * power(&self.pending[start..end])
        };
        if digital || pause {
            self.short_language(start, end, digital || self.previous_short)
        } else {
            None
        }
    }

    pub(super) fn short_language(
        &self,
        start: usize,
        end: usize,
        distinct: bool,
    ) -> Option<&'static str> {
        self.word_vote(start, end, distinct, SHORT_CONTEXT)
    }

    fn word_vote(
        &self,
        start: usize,
        end: usize,
        distinct: bool,
        context: usize,
    ) -> Option<&'static str> {
        if end > start + WINDOW {
            return None;
        }
        let input = &self.pending[start..(end + FRAME).min(self.pending.len())];
        self.short_score(input, context)
            .filter(|score| score.accept_short(self.active, distinct))
            .map(|score| score.language)
    }

    fn short_score(&self, input: &[f32], context: usize) -> Option<Score> {
        let peak = input.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
        if peak < 0.0005 {
            return None;
        }
        // Keep 20 ms around the audible part. TinyLID is sensitive to the
        // amount of leading quiet on one-word inputs. Symmetric context is
        // for language identification only. The decoder receives the exact PCM.
        const EDGE: usize = crate::SAMPLE_RATE as usize / 50;
        let audible = |x: &f32| x.abs() >= peak * 0.02;
        let a = input.iter().position(audible)?.saturating_sub(EDGE);
        let b = (input.iter().rposition(audible)? + 1 + EDGE).min(input.len());
        if !(MIN_EVIDENCE..=SHORT_LIMIT).contains(&(b - a)) {
            return None;
        }
        let mut window = vec![0.; b - a + 2 * context];
        window[context..context + b - a].copy_from_slice(&input[a..b]);
        // Transferring weight from related languages can overwhelm a single
        // word. Use the two original probabilities for this decision.
        Some(self.pair(&self.models.language_probabilities(&self.lid, &window)))
    }

    // The gain stage verified both edges of a quiet reply. Use the same
    // padded word probes as for an audible interjection. When both are
    // weak, accept only if both agree with a strong unpadded vote too.
    pub(super) fn quiet_reply(&self) -> Option<&'static str> {
        let Phase::Onset(start) = self.phase else {
            return None;
        };
        if self.start_sample != 0 || self.active.is_some() || self.previous.is_none() {
            return None;
        }
        let word = &self.pending[start..];
        if !(MIN_EVIDENCE..=WINDOW).contains(&word.len()) {
            return None;
        }
        let plain = self.short_score(word, SHORT_CONTEXT)?;
        if plain.accept_short(None, true) {
            return Some(plain.language);
        }
        let longer = self.short_score(word, SHORT_CONTEXT + 2 * FRAME)?;
        if longer.language != plain.language {
            return None;
        }
        if longer.accept_short(None, true) {
            return Some(longer.language);
        }
        let full = self.score(word);
        (full.language == plain.language && full.strong(0.35, 0.95)).then_some(full.language)
    }

    // Check only the opening two turns, at stop or before committing a
    // buffer that ends in silence. A normal onset probe may already have
    // emitted the first word when we stop.
    pub(super) fn final_pair(&self) -> Option<(usize, &'static str, &'static str)> {
        let n = self.pending.len();
        let end = n.saturating_sub(self.quiet);
        match self.phase {
            Phase::Onset(start)
                if self.start_sample == 0
                    && self.active.is_none()
                    && (start + MIN_EVIDENCE..=start + 2 * WINDOW).contains(&end) =>
            {
                self.opening_pair(start, end, true)
            }
            Phase::Speech
                if self.start_sample <= (ONSET_PROBES[1] * FRAME) as u64 && n <= WINDOW =>
            {
                let previous = self.active?;
                let cut = final_gap(&self.pending[..end], 0)?;
                let word = &self.pending[cut..(end + FRAME).min(n)];
                let next = self.short_score(word, SHORT_CONTEXT)?;
                (previous != next.language && next.accept_short(self.active, false)).then_some((
                    cut,
                    previous,
                    next.language,
                ))
            }
            _ => None,
        }
    }

    // At the actual end of capture, check the last 8 ms, even if they
    // arrived in a partial Silero frame. The endpoint alone is not a gap.
    pub(super) fn clean_ending(&self) -> bool {
        self.active.is_some()
            && self.origin == 0
            && self.start_sample >= (FIRST_LOOK * FRAME) as u64
            && self.quiet < super::TURN_PAUSE
            && self.pending.len() >= MIN_EVIDENCE
            && quiet(&self.pending[self.pending.len() - FRAME / 4..], GAP_POWER)
    }

    // A committed speaker can leave the next word in Onset after a
    // digital boundary. Require two complete frames of exact zeros.
    pub(super) fn isolated_onset(&self, start: usize, end: usize) -> bool {
        let word = &self.pending[start..end];
        (MIN_EVIDENCE..=WINDOW).contains(&word.len())
            && word[..2 * FRAME].iter().all(|&x| x == 0.)
            && release_word(word)
    }

    // The first speaker can already be committed when a short reply
    // follows with almost no pause. Require a completed turn, a deeper
    // gap than for opening words and audible speech on both sides.
    pub(super) fn late_reply(&self, end: usize, released: bool) -> Option<(usize, &'static str)> {
        let previous = self.active?;
        if !matches!(self.phase, Phase::Speech)
            || (!released && (self.quiet < super::TURN_PAUSE || self.silent < 2 * FRAME))
        {
            return None;
        }
        let cut = late_gap(&self.pending[..end])?;
        if released && !release_word(&self.pending[cut..end]) {
            return None;
        }
        // Use the longer short-word context once. Padding goes only to
        // TinyLID, so neither the audio nor the time of delivery changes.
        let language = self.word_vote(cut, end, true, SHORT_CONTEXT + 2 * FRAME)?;
        (language != previous).then_some((cut, language))
    }

    // If an isolated word is still undecided when recording stops, a
    // long silence can dominate its score. Try half the context once,
    // with the same threshold. Never revise a live decision.
    pub(super) fn isolated_word(&self, start: usize, end: usize) -> Option<&'static str> {
        if self.start_sample != 0
            || self.active.is_some()
            || self.pending.len() > 2 * crate::SAMPLE_RATE as usize
        {
            return None;
        }
        self.word_vote(start, end, true, SHORT_CONTEXT / 2)
    }

    // Both words need independent evidence. At a final boundary, a pause
    // below −70 dBFS lets us use the same gate as a digitally isolated
    // word. A less distinct dip needs two strong votes, as in live audio.
    fn opening_pair(
        &self,
        start: usize,
        end: usize,
        stopped: bool,
    ) -> Option<(usize, &'static str, &'static str)> {
        let split = if stopped {
            start + final_gap(&self.pending[start..end], MIN_EVIDENCE)?
        } else {
            trough(&self.pending[..end], false)?
        };
        if split < start + MIN_EVIDENCE || split > start + WINDOW || end > split + WINDOW {
            return None;
        }
        let distinct = stopped && quiet(&self.pending[split - FRAME / 8..split + FRAME / 8], 1e-7);
        let clear = |score: &Score| {
            if distinct {
                score.accept_short(None, true)
            } else {
                score.strong(0.10, 0.96)
            }
        };
        let left = self
            .short_score(&self.pending[start..split], SHORT_CONTEXT)
            .filter(clear)?
            .language;
        let right = self
            .short_score(&self.pending[split..end], SHORT_CONTEXT)
            .filter(clear)?
            .language;
        (left != right).then_some((split, left, right))
    }

    // Emit a short, independently identified reply between two other
    // voices. A fresh onset already has a left edge. During continuous
    // speech we need two clear boundaries, both still in the buffer.
    pub(super) fn intervening_reply(&self) -> Option<(usize, usize, &'static str)> {
        let previous = self.active_language()?;
        if self.previous_short || self.silent != 0 || !matches!(self.rapid, Rapid::Off) {
            return None;
        }
        let onset = match self.phase {
            Phase::Onset(start) if self.pending.len() <= start + WINDOW + STEP => Some(start),
            Phase::Speech if self.active.is_some() => None,
            _ => return None,
        };
        let end = resumed(&self.pending)?;
        let (from, start) = if let Some(start) = onset {
            if end < start + MIN_EVIDENCE
                || end > start + WINDOW
                || quiet(&self.pending[start..end], 1e-4)
            {
                return None;
            }
            // The old decoder can take exact digital silence preceding the
            // padded onset. Keep every nonzero sample with the original turn.
            let from = if self.active.is_some() && self.pending[..start].iter().all(|&v| v == 0.) {
                start
            } else {
                0
            };
            (from, start)
        } else {
            let cut = preceding_gap(&self.pending[..end])?;
            (cut, cut)
        };
        let word = &self.pending[start..end];
        // Leading silence is not part of the reply. Require at least
        // one monitor step from an audible sample to the next edge.
        if !word[..word.len().saturating_sub(STEP)]
            .iter()
            .any(|v| v.abs() > 0.003)
        {
            return None;
        }
        let score = self.short_score(word, SHORT_CONTEXT + 2 * FRAME)?;
        if score.language == previous {
            return None;
        }
        if !score.accept_short(self.active, true) {
            if !score.strong(0.02, 0.80) {
                return None;
            }
            let next = self.short_score(word, SHORT_CONTEXT)?;
            if next.language != score.language || !next.accept_short(self.active, true) {
                return None;
            }
        }
        // Only the last cut needs to stay on the Silero frame clock.
        Some((from, (end + FRAME / 2) / FRAME * FRAME, score.language))
    }

    // A dip alone must never split an established monologue. To enter this
    // path we need two short, confident replies in different languages. A
    // first one already emitted at a digital pause need not be scored again.
    pub(super) fn quick_reply(&mut self) -> Option<(usize, &'static str)> {
        let n = self.pending.len();
        let start = match self.phase {
            Phase::Onset(start) => start,
            // A longer reply can pass the normal onset check before it
            // ends. Allow only its same-language tail, up to the first
            // regular monitor window, to complete this exchange.
            Phase::Speech if matches!(self.rapid, Rapid::Follow) => {
                if n >= WINDOW {
                    self.rapid = Rapid::Off;
                    return None;
                }
                0
            }
            _ => return None,
        };
        let initial = matches!(self.rapid, Rapid::Off);
        if initial && self.active.is_some() {
            return None;
        }
        let minimum = if initial {
            FIRST_LOOK * FRAME
        } else {
            7 * FRAME
        };
        if n < start + minimum || n > start + WINDOW + STEP {
            return None;
        }
        let cut = trough(&self.pending, true)?;
        if cut < start + MIN_EVIDENCE {
            return None;
        }
        // Preserve the VAD clock and forward unmodified PCM, including the gap.
        let frame = |pos: usize| (pos + FRAME / 2) / FRAME * FRAME;
        if initial {
            let (split, first, second) = self.opening_pair(start, cut, false)?;
            self.rapid = Rapid::Ready {
                length: frame(cut) - frame(split),
                language: second,
            };
            return Some((frame(split), first));
        }
        // A dip inside a word must not reset the ongoing phrase. Require
        // 8 ms of digital silence for a same-language continuation.
        let digital = self.pending[cut - FRAME / 8..cut + FRAME / 8]
            .iter()
            .all(|&v| v == 0.);
        let continuing = matches!(self.phase, Phase::Speech);
        if continuing && !digital {
            return None;
        }
        let input = &self.pending[start..cut];
        let score = self.short_score(input, SHORT_CONTEXT)?;
        if continuing {
            return (score.language == self.current() && score.strong(0.10, 0.96))
                .then_some((frame(cut), score.language));
        }
        if matches!(self.rapid, Rapid::Follow) {
            if !digital && score.language == self.current() {
                return None;
            }
            // A clearly separated but inconclusive word stays with the
            // current decoder. A weak score can never switch languages.
            if digital && score.probability < 0.05 && !score.strong(0.02, 0.80) {
                return Some((frame(cut), self.current()));
            }
        }
        if matches!(self.rapid, Rapid::First) {
            if !score.strong(0.10, 0.96) || score.language == self.current() {
                return None;
            }
        } else if !score.accept_short(self.active, true) {
            // Confirm a borderline word with more context only during a
            // rapid exchange. A weak or contradictory vote waits as usual.
            if !score.strong(0.02, 0.80) {
                return None;
            }
            let second = self.short_score(input, SHORT_CONTEXT + 2 * FRAME)?;
            if !second.accept_short(self.active, true) || second.language != score.language {
                return None;
            }
        }
        self.rapid = Rapid::Follow;
        Some((frame(cut), score.language))
    }
}

// A long pause inside the returning speaker's sentence can look like
// the start of a new reply. Require speech within 96 ms of the cut.
// If an earlier gap also separates two plausible words, keep listening.
fn preceding_gap(input: &[f32]) -> Option<usize> {
    let cut = late_gap(input)?;
    if quiet(&input[cut..cut + 3 * FRAME], 1e-6) || late_gap(&input[..cut]).is_some() {
        return None;
    }
    Some(cut)
}

// A speaker can resume immediately after a short reply. Wait for 32 ms
// of returned energy and consider each deep gap just once.
fn resumed(input: &[f32]) -> Option<usize> {
    const BLOCK: usize = FRAME / 8;
    const LIMIT: f32 = 1e-7;
    let n = input.len();
    if n < MIN_EVIDENCE + FRAME {
        return None;
    }
    for i in 0..FRAME / BLOCK {
        let end = n - FRAME - i * BLOCK;
        // One loud sample alone can rule out a quiet 4 ms block.
        if input[end - 1].abs() > 0.003
            || !quiet(&input[end - BLOCK..end], LIMIT)
            || !quiet(&input[end - 2 * BLOCK..end - BLOCK], LIMIT)
            || quiet(&input[end..end + BLOCK], LIMIT)
            || quiet(&input[end..end + FRAME / 2], 1e-5)
            || quiet(&input[end + FRAME / 2..end + FRAME], 1e-4)
        {
            continue;
        }
        let mut start = end - 2 * BLOCK;
        while start >= BLOCK && quiet(&input[start - BLOCK..start], LIMIT) {
            start -= BLOCK;
            if end - start > 3 * FRAME {
                return None;
            }
        }
        // A stop consonant can make a brief deep dip too. Require a
        // sustained rise across the gap, with 32 ms of audio on each side.
        let power = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
        let right = power(&input[end..end + FRAME]);
        if start < FRAME
            || right < 1e-4 * FRAME as f32
            || right < 16. * power(&input[start - FRAME..start])
        {
            continue;
        }
        let cut = (start + end) / 2;
        if cut >= MIN_EVIDENCE {
            return Some(cut);
        }
    }
    None
}

fn quiet(samples: &[f32], power: f32) -> bool {
    samples.iter().map(|x| x * x).sum::<f32>() < samples.len() as f32 * power
}

// Without a full trailing pause, keep the established decoder for
// low-level audio (below −30 dBFS) or a second gap inside the word.
// Two separated sounds can be repetitions in the same language.
fn release_word(word: &[f32]) -> bool {
    !quiet(word, 1e-3) && reply_gap(word, MIN_EVIDENCE, GAP_POWER).is_none()
}

// A short dip inside continuous speech can be a consonant. After the
// first turn, insist on a gap below −75 dBFS and both sides above −40.
fn late_gap(input: &[f32]) -> Option<usize> {
    let cut = reply_gap(input, 0, GAP_POWER)?;
    (cut >= FRAME
        && input.len() - cut <= WINDOW
        && !quiet(&input[..cut], 1e-4)
        && !quiet(&input[cut..], 1e-4))
    .then_some(cut)
}

// With both short replies buffered, prefer the longest pause of 8–224 ms.
// A zero minimum allows the first word to have already left the buffer.
// In both cases require speech after the gap and room for a second vote.
fn final_gap(input: &[f32], minimum: usize) -> Option<usize> {
    reply_gap(input, minimum, 1e-6)
}

fn reply_gap(input: &[f32], minimum: usize, power: f32) -> Option<usize> {
    const BLOCK: usize = FRAME / 8;
    if input.len() < minimum + MIN_EVIDENCE + 2 * BLOCK {
        return None;
    }
    let audible = |x: &[f32]| x.iter().any(|v| v.abs() > 0.003);
    let mut longest = 0;
    let mut found = None;
    let mut run = 0;
    for (i, block) in input.as_chunks::<BLOCK>().0.iter().enumerate() {
        if quiet(block, power) {
            run += BLOCK;
            continue;
        }
        let len = std::mem::take(&mut run);
        if len <= longest || !(2 * BLOCK..=7 * FRAME).contains(&len) {
            continue;
        }
        let edge = i * BLOCK;
        let split = edge - len / 2;
        if split < minimum || split + MIN_EVIDENCE > input.len() || edge + FRAME > input.len() {
            continue;
        }
        if minimum > 0 && (edge <= len + FRAME || !audible(&input[edge - len - FRAME..edge - len]))
        {
            continue;
        }
        if audible(&input[edge..edge + FRAME]) {
            longest = len;
            found = Some(split);
        }
    }
    found
}

// Search for 16–96 ms below −60 dBFS. Very short dips can be consonants.
// Require activity on both sides and wait for a sustained return of speech.
// Each new edge is eligible for just one frame. An earlier one must leave
// enough audio for an independent probe of the second reply.
fn trough(x: &[f32], recent: bool) -> Option<usize> {
    const STEP: usize = FRAME / 8;
    const MAX_GAP: usize = 3 * FRAME;
    let tail = if recent {
        FRAME..2 * FRAME
    } else {
        7 * FRAME..WINDOW
    };
    let mut i = x.len().saturating_sub(tail.start.saturating_sub(MAX_GAP)) / STEP * STEP;
    let min = x.len().saturating_sub(tail.end + MAX_GAP);
    let mut end = 0;
    while i >= min + STEP && i > MIN_EVIDENCE {
        let a = i - STEP;
        if quiet(&x[a..i], 1e-6) {
            if end == 0 {
                end = i;
            }
        } else if end > 0 {
            if x.len() - end >= tail.end {
                return None;
            }
            if tail.contains(&(x.len() - end))
                && (FRAME / 2..=MAX_GAP).contains(&(end - i))
                && x[i - FRAME..i].iter().any(|v| v.abs() > 0.003)
                && x[end + FRAME / 2..end + FRAME]
                    .iter()
                    .map(|v| v * v)
                    .sum::<f32>()
                    > 4e-6 * (FRAME / 2) as f32
            {
                return Some((i + end) / 2);
            }
            end = 0;
        }
        i = a;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::SpeechChunk;
    use super::*;
    use std::sync::Arc;

    #[test]
    fn stop_does_not_relax_the_threshold_for_quiet_or_repeated_words() {
        let mut voice = vec![0.05; 18 * FRAME];
        assert!(release_word(&voice));
        voice[..2 * FRAME].fill(0.);
        assert!(release_word(&voice));
        voice[8 * FRAME..11 * FRAME].fill(0.);
        assert!(!release_word(&voice));
        voice.fill(0.015);
        assert!(!release_word(&voice));
    }

    #[test]
    #[ignore = "requires the pinned speech and language models"]
    fn stopped_reply_needs_a_confirmed_turn_and_a_real_quiet_ending() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut d = StreamingDetector::new(&model, lid, "ru").unwrap();
        d.start_sample = (FIRST_LOOK * FRAME) as u64;
        let n = 12 * FRAME + 13;
        d.pending = vec![0.05; n];
        d.pending[..2 * FRAME].fill(0.);
        d.pending[n - FRAME / 4..].fill(0.);
        assert!(!d.clean_ending());
        d.active = Some("ru");
        assert!(d.clean_ending());
        assert!(d.isolated_onset(0, n));

        d.pending[n - 1] = 0.05;
        assert!(!d.clean_ending());
        d.pending[n - 1] = 0.;
        d.origin = 1;
        assert!(!d.clean_ending());
        d.pending[0] = 1. / 32768.;
        assert!(!d.isolated_onset(0, n));
        d.pending.fill(0.);
        assert!(!d.isolated_onset(0, n));
    }

    #[test]
    fn late_reply_requires_two_voices_and_a_deeper_gap_than_an_opening_pair() {
        let mut input = vec![0.05; 22 * FRAME];
        let split = 4 * FRAME;
        // A longer dip between syllables is not as quiet as the handoff.
        input[10 * FRAME..11 * FRAME].fill(0.0004);
        assert_eq!(final_gap(&input, 0), Some(10 * FRAME + FRAME / 2));
        assert_eq!(late_gap(&input), None);
        input[split - FRAME / 8..split + FRAME / 8].fill(0.);
        assert_eq!(late_gap(&input), Some(split));

        let mut long = input.clone();
        long.resize(split + WINDOW + 1, 0.05);
        assert_eq!(late_gap(&long), None);

        let mut weak = input.clone();
        weak[..split - FRAME / 8].fill(0.003);
        assert_eq!(late_gap(&weak), None);
        input[split + FRAME / 8..].fill(0.004);
        assert_eq!(late_gap(&input), None);
    }

    #[test]
    fn a_live_reply_needs_one_unambiguous_left_edge() {
        let mut audio = [0.05; 32 * FRAME];
        audio[14 * FRAME..16 * FRAME].fill(0.);
        assert_eq!(preceding_gap(&audio), Some(15 * FRAME));
        audio[4 * FRAME..5 * FRAME].fill(0.);
        assert_eq!(preceding_gap(&audio), None);
        audio[4 * FRAME..5 * FRAME].fill(0.05);
        audio[9 * FRAME..16 * FRAME].fill(0.);
        assert!(late_gap(&audio).is_some());
        assert_eq!(preceding_gap(&audio), None);
    }

    #[test]
    fn a_reply_needs_a_separate_renewed_voice() {
        let mut samples = [0.06; 20 * FRAME];
        let end = samples.len() - FRAME;
        let gap = FRAME / 4;
        assert_eq!(resumed(&samples), None);
        samples[end - gap..end].fill(0.0001);
        assert_eq!(resumed(&samples), None);
        samples[end - gap - FRAME..end - gap].fill(0.008);
        assert_eq!(resumed(&samples[..end]), None);
        assert_eq!(resumed(&samples), Some(end - gap / 2));
        samples[end - gap..end].fill(0.0009);
        assert_eq!(resumed(&samples), None);
        samples[end - gap..end].fill(0.);
        samples[end..].fill(0.);
        samples[end] = 0.5;
        assert_eq!(resumed(&samples), None);
        samples[end..].fill(0.06);
        samples[end - 4 * FRAME..end].fill(0.);
        assert_eq!(resumed(&samples), None);
        assert_eq!(resumed(&[]), None);
    }

    #[test]
    fn a_gap_is_checked_on_exactly_one_frame() {
        for offset in 0..8 {
            let mut samples = [0.06; 24 * FRAME];
            let end = 20 * FRAME - offset * FRAME / 8;
            let gap = FRAME / 2;
            samples[end - gap - FRAME..end - gap].fill(0.008);
            samples[end - gap..end].fill(-0.);
            let result = (0..=24)
                .filter_map(|i| resumed(&samples[..i * FRAME]))
                .collect::<Vec<_>>();
            assert_eq!(result, [end - gap / 2]);
        }
    }

    #[test]
    fn stop_chooses_the_longest_internal_pause_with_two_audible_sides() {
        for sign in [1., -1.] {
            let mut samples = vec![0.05 * sign; 28 * FRAME];
            assert_eq!(final_gap(&samples, MIN_EVIDENCE), None);
            samples[3 * FRAME..5 * FRAME].fill(0.);
            samples[8 * FRAME..9 * FRAME].fill(0.);
            samples[16 * FRAME..18 * FRAME].fill(0.);
            samples[24 * FRAME..].fill(0.);
            assert_eq!(final_gap(&samples, MIN_EVIDENCE), Some(17 * FRAME));
            samples[18 * FRAME..].fill(0.);
            assert_eq!(
                final_gap(&samples, MIN_EVIDENCE),
                Some(8 * FRAME + FRAME / 2)
            );
        }
    }

    #[test]
    fn a_leading_gap_only_counts_after_the_first_word_has_been_emitted() {
        let mut samples = [0.1; 16 * FRAME];
        samples[..FRAME].fill(0.);
        assert_eq!(final_gap(&samples, MIN_EVIDENCE), None);
        assert_eq!(final_gap(&samples, 0), Some(FRAME / 2));
        samples[..8 * FRAME].fill(0.);
        assert_eq!(final_gap(&samples, 0), None);
        samples.fill(0.);
        assert_eq!(final_gap(&samples, 0), None);
        assert_eq!(final_gap(&[], 0), None);
    }

    #[test]
    fn a_reply_gap_needs_a_quiet_run_and_resumed_speech() {
        let mut pcm = vec![0.04; 16 * FRAME];
        let end = pcm.len() - FRAME;
        pcm[end - FRAME / 2..end].fill(0.0002);
        let cut = Some(end - FRAME / 4);
        assert_eq!(trough(&pcm, true), cut);
        assert_eq!(trough(&pcm[..end], true), None);
        assert_eq!(trough(&pcm, false), None);
        // A quiet following frame or a click by itself is not speech.
        pcm[end..].fill(0.);
        pcm[end] = 0.04;
        assert_eq!(trough(&pcm, true), None);
        // Once the edge has moved on it is only eligible as the first
        // boundary of a pair. The cut does not shift on later frames.
        pcm[end..].fill(0.04);
        pcm.extend(vec![0.04; 6 * FRAME]);
        assert_eq!(trough(&pcm, true), None);
        assert_eq!(trough(&pcm, false), cut);
    }

    #[test]
    fn a_short_dip_or_leading_silence_cannot_anchor_a_reply() {
        let mut pcm = vec![0.04; 12 * FRAME];
        let end = pcm.len() - FRAME;
        pcm[end - FRAME / 4..end].fill(0.);
        assert_eq!(trough(&pcm, true), None);
        pcm[..end].fill(0.);
        assert_eq!(trough(&pcm, true), None);
        pcm[..end - 4 * FRAME].fill(0.04);
        assert_eq!(trough(&pcm, true), None);
        for n in 0..=pcm.len() {
            assert_eq!(trough(&pcm[..n], false), None);
        }
    }

    #[test]
    #[ignore = "requires the pinned speech and language models"]
    fn confirmed_reply_is_emitted_once_even_if_capture_stops_between_frames() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        // The first language has already been emitted. The next reply is
        // confirmed, with one extra frame in the buffer beyond its boundary.
        const START: u64 = (17 * FRAME) as u64;
        const REPLY: usize = 8 * FRAME;
        const HELD: usize = REPLY + FRAME;
        let pcm: Vec<f32> = (0..HELD + FRAME + 13)
            .map(|i| match i % 17 {
                0 => -0.0,
                1 => 1. / 32768.,
                _ => 0.,
            })
            .collect();
        let ready = || {
            let mut d = StreamingDetector::new(&model, Arc::clone(&lid), "ru").unwrap();
            d.phase = Phase::Onset(0);
            d.active = Some("ru");
            d.start_sample = START;
            d.pending.extend_from_slice(&pcm[..HELD]);
            d.rapid = Rapid::Ready {
                length: REPLY,
                language: "en",
            };
            d
        };

        for extra in [0, 13, FRAME - 1, FRAME, FRAME + 13] {
            let mut d = ready();
            let mut sent = 0;
            let mut check = |c: SpeechChunk<'_>| {
                assert_eq!(c.start_sample, START + sent as u64);
                assert_eq!(c.language, "en");
                assert!(!c.pcm.is_empty());
                for v in c.pcm {
                    assert_eq!(v.to_bits(), pcm[sent].to_bits());
                    sent += 1;
                }
                Ok(())
            };
            d.push(&pcm[HELD..HELD + extra], &mut check).unwrap();
            let released = if extra >= FRAME { REPLY } else { 0 };
            assert_eq!(d.start_sample, START + released as u64);
            d.finish(&mut check).unwrap();
            assert_eq!(sent, HELD + extra);
            assert_eq!(d.active_language(), Some("en"));
            d.finish(|_| panic!("duplicate reply")).unwrap();
        }

        for stop_early in [false, true] {
            let mut d = ready();
            let result = if stop_early {
                d.finish(|_| Err("stop"))
            } else {
                d.push(&pcm[HELD..], |_| Err("stop"))
            };
            assert_eq!(result, Err("stop"));
            d.finish(|_| panic!("cancelled reply")).unwrap();
            assert!(d.push(&[0.], |_| panic!("closed stream")).is_err());
        }
    }
}
