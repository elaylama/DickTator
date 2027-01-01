use super::{LanguageModel, Result};
use crate::{LANGUAGES, Models, level::Boundary, studio::MODEL};
use std::sync::Arc;
use tinyasr::VadState;

mod replies;
use replies::Rapid;

// Silero consumes 32 ms frames at 16 kHz. All decisions are on this clock,
// so a file read, a Windows capture block and a Swift tap behave identically.
const FRAME: usize = 512;
const PAD: usize = 7 * FRAME;
const PAUSE: usize = 10 * FRAME;
const TURN_PAUSE: usize = 8 * FRAME;
const STABLE_SPEECH: usize = 40 * FRAME;
const RESET_VAD: usize = 5 * FRAME;
const FIRST_PAUSE: usize = 24 * FRAME;
const SILENT_LEAD: usize = 4 * crate::SAMPLE_RATE as usize;
const MIN_EVIDENCE: usize = 6 * FRAME;
const WINDOW: usize = 38 * FRAME;
const FIRST_LOOK: usize = 20;
const STEP: usize = 10 * FRAME;
const MAX_ONSET: usize = 88;
const ONSET_PROBES: [usize; 5] = [26, 32, 46, 62, MAX_ONSET];

/// Consecutive original samples of one track. The first position is zero.
/// Finish the old decoder on a language change, a restart or end of stream.
pub struct SpeechChunk<'a> {
    pub language: &'static str,
    pub start_sample: u64,
    /// The louder voice resumed after a confirmed quiet reply. Commit
    /// the reply even if both speakers use the same language.
    pub restart: bool,
    pub pcm: &'a [f32],
}

type Emit<'a> = dyn FnMut(SpeechChunk<'_>) -> Result<()> + 'a;

#[derive(Clone, Copy)]
enum Phase {
    Quiet,
    Onset(usize),
    Speech,
    Ended,
}

// This rule can delay an early pause. It never decides the language.
// A clear reply, a full pause and end of input can still flush immediately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OnsetPause {
    Normal,
    PossibleChange,
    AfterSilence,
}

impl OnsetPause {
    fn after_vote(self, different: bool, score: &Score) -> Self {
        if !different {
            Self::Normal
        } else if self == Self::AfterSilence {
            // All probes since a long silence favor the other language.
            Self::AfterSilence
        } else if score.strong(0.08, 0.80) {
            Self::PossibleChange
        } else {
            Self::Normal
        }
    }
}

/// TinyLID keeps some probability outside the two allowed languages. A
/// lopsided ratio of two very small numbers is weak evidence on short clips.
struct Score {
    language: &'static str,
    probability: f32,
    share: f32,
}

impl Score {
    fn strong(&self, probability: f32, share: f32) -> bool {
        self.probability >= probability && self.share >= share
    }

    // A brief interjection in a long monologue needs stronger support
    // than an isolated word or a reply between clearly separated turns.
    fn accept_short(&self, active: Option<&str>, distinct: bool) -> bool {
        if distinct {
            self.strong(0.03, 0.90)
        } else if active.is_some_and(|lang| lang != self.language) {
            self.strong(0.35, 0.99)
        } else {
            self.strong(0.08, 0.90)
        }
    }

    // Calibrated on FLEURS dev, with the same bounds in both directions.
    // Very short excerpts bias the forced choice toward Russian.
    fn enough(&self, frames: usize) -> bool {
        match frames {
            0..=26 => self.strong(0.85, 0.999),
            27..=32 => self.strong(0.42, 0.99),
            33..=46 => self.strong(0.35, 0.985),
            47..=62 => self.strong(0.20, 0.95),
            _ => self.strong(0.05, 0.75),
        }
    }

    // The first short window can still favor the previous language. Wait
    // for the next probe before relaxing its confidence threshold. A switch
    // needs either the normal score or two consecutive supporting votes.
    fn accept_onset(&self, frames: usize, active: Option<&str>, changing: bool) -> bool {
        self.enough(frames)
            || match active {
                Some(lang) if lang == self.language => {
                    frames >= ONSET_PROBES[1] && self.strong(0.20, 0.95)
                }
                Some(_) if changing => {
                    self.strong(0.35, 0.95)
                        || (frames >= ONSET_PROBES[2] && self.strong(0.15, 0.95))
                }
                None => frames == ONSET_PROBES[0] && self.strong(0.65, 0.999),
                _ => false,
            }
    }
}

/// One detector per independent stream. Only the read-only models and the ASR
/// worker pool are shared. PCM waits here for a bounded time *before* decoding,
/// so assessing a switch never transcribes the same audio twice.
pub struct StreamingDetector<'a> {
    models: &'a Models,
    lid: Arc<LanguageModel>,
    indices: [usize; 2],
    fallback: &'static str,
    active: Option<&'static str>,
    vad: VadState,
    phase: Phase,
    quiet: usize,
    silent: usize,
    changing: bool,
    weak_start: bool,
    onset_pause: OnsetPause,
    previous_short: bool,
    rapid: Rapid,
    pending: Vec<f32>,
    origin: u64,
    resumed: bool,
    previous: Option<&'static str>,
    start_sample: u64,
}

impl<'a> StreamingDetector<'a> {
    pub fn new(models: &'a Models, lid: Arc<LanguageModel>, fallback: &str) -> Result<Self> {
        let fallback = LANGUAGES
            .into_iter()
            .find(|&s| s == fallback)
            .ok_or(MODEL)?;
        let names = models.langs();
        let mut indices = [0; 2];
        for (index, code) in indices.iter_mut().zip(LANGUAGES) {
            if !names.contains(&code) {
                return Err(MODEL);
            }
            *index = lid
                .languages()
                .iter()
                .position(|x| x == code)
                .ok_or(MODEL)?;
        }
        Ok(Self {
            models,
            lid,
            indices,
            fallback,
            active: None,
            vad: VadState::new(),
            phase: Phase::Quiet,
            quiet: 0,
            silent: 0,
            changing: false,
            weak_start: false,
            onset_pause: OnsetPause::Normal,
            previous_short: false,
            rapid: Rapid::Off,
            pending: Vec::new(),
            origin: 0,
            resumed: false,
            previous: None,
            start_sample: 0,
        })
    }

    /// No language is reported for initial silence, even when very long
    /// silence is forwarded using the configured fallback to bound memory.
    pub fn active_language(&self) -> Option<&'static str> {
        self.active.or(self.previous)
    }

    // Measure only a final quieter reply, never the returning voice. We have
    // its exact sample count and the number of complete non-voice frames
    // at the end. Never estimate past a saturated silence counter.
    pub(crate) fn final_reply_span(&self) -> Option<(u64, u64)> {
        if self.origin == 0
            || self.resumed
            || !matches!(self.phase, Phase::Ended)
            || self.quiet >= FIRST_PAUSE
        {
            return None;
        }
        let mut length = self.start_sample;
        if self.quiet != 0 {
            length -= length % FRAME as u64;
            length = length.saturating_sub(self.quiet as u64);
        }
        (MIN_EVIDENCE as u64..=FIRST_PAUSE as u64)
            .contains(&length)
            .then_some((self.origin, self.origin + length))
    }

    // A large drop asks for fresh evidence. On return, also commit the
    // quiet segment so a louder voice cannot erase its final words.
    pub(crate) fn push_with_reply(
        &mut self,
        pcm: &[f32],
        boundary: Boundary,
        mut emit: impl FnMut(SpeechChunk<'_>) -> Result<()>,
    ) -> Result<()> {
        self.begin_level(boundary, &mut emit)?;
        self.push(pcm, emit)
    }

    // Finish the old detector before the first sample at the new level.
    // Studio can still use the quiet reply's own VAD and absolute clock.
    pub(crate) fn begin_level(
        &mut self,
        boundary: Boundary,
        mut emit: impl FnMut(SpeechChunk<'_>) -> Result<()>,
    ) -> Result<Option<(u64, u64)>> {
        if boundary == Boundary::Continuous || matches!(self.phase, Phase::Ended) {
            return Ok(None);
        }
        self.drain(Some(boundary), &mut emit)?;
        let mut next = Self::new(self.models, Arc::clone(&self.lid), self.current())?;
        // Short-word probes use a local origin. Captions and saved
        // projects require sample positions on the original timeline.
        next.origin = self.origin + self.start_sample;
        next.previous = self.active_language();
        next.resumed = boundary == Boundary::Resumed;
        next.pending = std::mem::take(&mut self.pending);
        let reply = if next.resumed {
            self.final_reply_span()
        } else {
            None
        };
        *self = next;
        Ok(reply)
    }

    /// Consume 16 kHz mono PCM in arbitrary block sizes. A callback error
    /// cancels the stream and is returned unchanged to the worker.
    pub fn push(
        &mut self,
        mut pcm: &[f32],
        mut emit: impl FnMut(SpeechChunk<'_>) -> Result<()>,
    ) -> Result<()> {
        if matches!(self.phase, Phase::Ended) {
            return Err("Обработка отменена");
        }
        while !pcm.is_empty() {
            let n = (FRAME - self.pending.len() % FRAME).min(pcm.len());
            self.pending.extend_from_slice(&pcm[..n]);
            pcm = &pcm[n..];
            if self.pending.len().is_multiple_of(FRAME) {
                let frame = &self.pending[self.pending.len() - FRAME..];
                let probability = self.models.voice_activity().chunk(&mut self.vad, frame);
                self.advance(probability, &mut emit)?;
            }
        }
        Ok(())
    }

    /// Drain the short tail, including the last incomplete Silero frame.
    pub fn finish(&mut self, mut emit: impl FnMut(SpeechChunk<'_>) -> Result<()>) -> Result<()> {
        self.drain(None, &mut emit)
    }

    // A gain change can flush this detector while the caller is still
    // recording. Only a real end of stream can confirm a final short turn.
    fn drain(&mut self, next: Option<Boundary>, emit: &mut Emit<'_>) -> Result<()> {
        if !matches!(self.phase, Phase::Ended) {
            if let Rapid::Ready { language, .. } = self.rapid {
                self.active = Some(language);
                self.send(self.pending.len(), language, emit)?;
            } else if let Some((split, first, second)) = self.final_pair() {
                self.send(split, first, emit)?;
                self.active = Some(second);
                self.send(self.pending.len(), second, emit)?;
            } else if next == Some(Boundary::Resumed)
                && let Some(language) = self.quiet_reply()
            {
                self.active = Some(language);
                self.send(self.pending.len(), language, emit)?;
            } else {
                self.resolve(0, next.is_none(), emit)?;
            }
            self.phase = Phase::Ended;
        }
        Ok(())
    }

    fn hear_frame(&mut self, p: f32) -> bool {
        let frame = &self.pending[self.pending.len() - FRAME..];
        // Two frames below -80 dBFS can mark even a very short digital gap.
        // Silence can update the VAD, but is never evidence for a language.
        let silent = frame.iter().all(|x| x.abs() < 0.0001);
        self.silent = if silent {
            (self.silent + FRAME).min(FIRST_PAUSE)
        } else {
            0
        };
        let voice = !silent && (p > 0.5 || (!matches!(self.phase, Phase::Quiet) && p > 0.35));
        // After a long pause, the first syllable may only reach Silero's
        // continuation threshold. Give the onset up to two more steps to
        // arrive before sending these samples to the previous decoder.
        if !matches!(self.phase, Phase::Quiet) || voice || self.silent >= 4 * FRAME {
            self.weak_start = false;
        } else if self.active.is_some() && self.quiet >= FIRST_PAUSE && !silent && p > 0.35 {
            self.weak_start = true;
        }
        self.quiet = if voice {
            0
        } else {
            (self.quiet + FRAME).min(FIRST_PAUSE)
        };
        // Do not let a loud speaker's recurrent state mask the next, quieter one.
        if self.quiet == RESET_VAD && !matches!(self.phase, Phase::Quiet) {
            self.vad = VadState::new();
        }
        voice
    }

    // Short gaps also occur inside phrases. Flush one early only when the
    // buffered words still support the current language. Otherwise keep the
    // first syllables of a potentially new speaker until the next probe.
    fn digital_boundary(&self) -> bool {
        if self.silent != 2 * FRAME || self.active.is_none() {
            return false;
        }
        let end = self.pending.len().saturating_sub(self.quiet);
        let start = match self.phase {
            Phase::Speech => end.saturating_sub(WINDOW),
            Phase::Onset(start) => start,
            _ => return false,
        };
        if end < start + MIN_EVIDENCE {
            return matches!(self.phase, Phase::Speech);
        }
        let score = self.score(&self.pending[start..end]);
        // Exact zeros can come from a muted digital source. A quiet
        // consonant or a pause inside a phrase needs stronger evidence.
        let clean = self.pending[self.pending.len().saturating_sub(2 * FRAME)..]
            .iter()
            .all(|&s| s == 0.);
        score.language == self.current()
            && (score.strong(0.20, 0.95) || (clean && score.strong(0.03, 0.75)))
    }

    // After a confirmed language, a 256 ms pause can already mark a turn.
    // Keep hesitant first words until there is enough evidence to score them.
    fn turn_pause(&self) -> bool {
        if self.active.is_none() || self.quiet < TURN_PAUSE {
            return false;
        }
        let n = self.pending.len();
        let ready = match self.phase {
            Phase::Speech => true,
            Phase::Onset(start) => {
                let evidence = match self.onset_pause {
                    OnsetPause::Normal => ONSET_PROBES[0] * FRAME,
                    OnsetPause::PossibleChange => STABLE_SPEECH,
                    OnsetPause::AfterSilence => return false,
                };
                n >= start + self.quiet + evidence
            }
            _ => false,
        };
        // A syllable can resume before the VAD turns on. Only shorten
        // the pause if the last frame is still below -50 dBFS.
        ready && self.pending[n - FRAME..].iter().map(|x| x * x).sum::<f32>() < FRAME as f32 * 1e-5
    }

    // Give the first word a chance at 640 ms. Both the unmodified
    // distribution and the one including related languages must agree.
    fn early_language(&self, audio: &[f32]) -> Option<&'static str> {
        let raw = self.models.language_probabilities(&self.lid, audio);
        let direct = self.pair(&raw);
        if !direct.strong(0.35, 0.99) {
            return None;
        }
        let grouped = self.pair(&self.lid.restrict(&raw, &LANGUAGES));
        (direct.language == grouped.language && grouped.strong(0.35, 0.95))
            .then_some(direct.language)
    }

    // A long trailing silence can let an onset vote or the pause itself
    // commit two opening replies as one. Use the same evidence as finish()
    // immediately before a decision, without polling on every quiet frame.
    fn split_opening(&mut self, emit: &mut Emit<'_>) -> Result<Option<&'static str>> {
        if self.active.is_none()
            && self.silent >= FRAME
            && let Some((split, first, second)) = self.final_pair()
        {
            self.send(split, first, emit)?;
            self.active = Some(first);
            self.rapid = Rapid::First;
            return Ok(Some(second));
        }
        Ok(None)
    }

    fn advance(&mut self, probability: f32, emit: &mut Emit<'_>) -> Result<()> {
        let n = self.pending.len();
        let quiet = self.quiet;
        let voice = self.hear_frame(probability);
        if let Rapid::Ready { length, language } = self.rapid {
            self.rapid = Rapid::Follow;
            self.active = Some(language);
            return self.send(length, language, emit);
        }
        let quick = if let Some((start, end, language)) = self.intervening_reply() {
            if start > 0 {
                self.send(start, self.current(), emit)?;
            }
            Some((end - start, language))
        } else {
            self.quick_reply()
        };
        if let Some((through, language)) = quick {
            self.active = Some(language);
            self.phase = Phase::Onset(0);
            self.onset_pause = OnsetPause::Normal;
            self.previous_short = true;
            self.changing = false;
            self.quiet = 0;
            self.silent = 0;
            return self.send(through, language, emit);
        }
        let pause = self.quiet >= FIRST_PAUSE
            || (matches!(self.phase, Phase::Speech) && self.quiet >= PAUSE)
            || self.turn_pause();
        let short = if pause { None } else { self.short_boundary() };
        let early = short.is_some() || (!pause && self.digital_boundary());
        match self.phase {
            Phase::Quiet if voice => {
                self.onset_pause = if self.active.is_some() && quiet >= FIRST_PAUSE {
                    OnsetPause::AfterSilence
                } else {
                    OnsetPause::Normal
                };
                self.phase = Phase::Onset(n.saturating_sub(PAD));
            }
            Phase::Quiet => {
                if self.silent >= 4 * FRAME {
                    self.rapid = Rapid::Off;
                }
                // Avoid creating a throwaway decoder for leading silence.
                // Once started, stream silence in the same steps as speech.
                let lead = if self.start_sample == 0 {
                    SILENT_LEAD
                } else {
                    STEP
                };
                let extra = if self.weak_start { 2 * STEP } else { 0 };
                if n >= PAD + lead + extra {
                    self.weak_start = false;
                    self.previous_short = false;
                    self.rapid = Rapid::Off;
                    self.send(n - PAD, self.current(), emit)?;
                }
            }
            _ if pause || early => {
                let short = self.split_opening(emit)?.or(short);
                self.rapid = match (short, self.active, self.rapid) {
                    (None, _, _) => Rapid::Off,
                    (Some(_), None, _) => Rapid::First,
                    (Some(new), Some(old), Rapid::First) if new != old => Rapid::Follow,
                    _ => self.rapid,
                };
                self.previous_short = short.is_some();
                if let Some(language) = short {
                    self.active = Some(language);
                }
                let keep = (self.quiet / (2 * FRAME) * FRAME).min(PAD);
                if early || short.is_some() {
                    // The detected boundary already established its language.
                    self.send(
                        self.pending.len().saturating_sub(keep),
                        self.current(),
                        emit,
                    )?;
                } else {
                    self.resolve(keep, false, emit)?;
                }
                self.phase = Phase::Quiet;
                self.changing = false;
                if self.quiet < RESET_VAD {
                    self.vad = VadState::new();
                }
            }
            Phase::Onset(start) => {
                let prior = self.active;
                let frames = (n - start) / FRAME;
                if self.active.is_none() && frames == FIRST_LOOK && self.quiet == 0 {
                    let Some(lang) = self.early_language(&self.pending[start..]) else {
                        return Ok(());
                    };
                    self.active = Some(lang);
                } else if ONSET_PROBES.contains(&frames) {
                    let score = self.score(&self.pending[start..]);
                    if score.accept_onset(frames, self.active, self.changing) {
                        self.active = Some(self.split_opening(emit)?.unwrap_or(score.language));
                    } else if frames < MAX_ONSET {
                        let different = self.active.is_some_and(|lang| score.language != lang);
                        self.onset_pause = self.onset_pause.after_vote(different, &score);
                        self.changing = different && score.strong(0.20, 0.80);
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
                self.changing = false;
                self.previous_short = false;
                self.send(self.pending.len(), self.current(), emit)?;
                if prior != self.active || !matches!(self.rapid, Rapid::Follow) {
                    self.rapid = Rapid::Off;
                }
                self.phase = Phase::Speech;
            }
            Phase::Speech => self.monitor(emit)?,
            Phase::Ended => unreachable!(),
        }
        Ok(())
    }

    // Without a pause, recheck every 320 ms. Keep the uncertain tail until a
    // second observation or a strong vote, then confirm on a shifted window.
    fn monitor(&mut self, emit: &mut Emit<'_>) -> Result<()> {
        let n = self.pending.len();
        if n < WINDOW || !(n - WINDOW).is_multiple_of(STEP) {
            return Ok(());
        }
        let start = level_change(&self.pending, n - 18 * FRAME).unwrap_or(9 * FRAME);
        let score = self.score(&self.pending[start..]);
        let changed = score.language != self.current();
        if self.active.is_none() && !changed && score.strong(0.35, 0.985) {
            self.active = Some(score.language);
        }
        let repeated = self.changing;
        self.changing = changed && score.strong(0.08, 0.88);
        if !changed && score.strong(0.10, 0.85) {
            // A gap shorter than a VAD frame can still separate two
            // sources. Preserve one more step if the longer probe was
            // ambiguous across such a gap. The bound below still applies.
            let uncertain = n >= WINDOW + 2 * STEP
                && !score.strong(0.15, 0.92)
                && self
                    .pending
                    .as_chunks::<64>()
                    .0
                    .iter()
                    .any(|b| b.iter().all(|&s| s == 0.));
            if !uncertain {
                return self.send(n - WINDOW + STEP, self.current(), emit);
            }
        }
        if n >= WINDOW + STEP
            && changed
            && (score.strong(0.75, 0.997) || repeated && score.strong(0.20, 0.965))
        {
            let recent = self.score(&self.pending[n - 30 * FRAME..]);
            if recent.language == score.language
                && (recent.strong(0.15, 0.90) || score.strong(0.65, 0.995))
            {
                return self.switch(n, score.language, emit);
            }
        }
        if n >= WINDOW + 2 * STEP {
            self.send(STEP, self.current(), emit)?;
        }
        Ok(())
    }

    fn resolve(&mut self, keep: usize, stopped: bool, emit: &mut Emit<'_>) -> Result<()> {
        // The previous onset decision may already have sent part of this pause.
        let n = self.pending.len().saturating_sub(keep);
        let end = self.pending.len().saturating_sub(self.quiet);
        let released = stopped && self.clean_ending();
        match self.phase {
            Phase::Onset(start) if end >= start + MIN_EVIDENCE => {
                let distinct = self.previous_short
                    || (keep == 0 && self.active.is_none())
                    || (released && self.isolated_onset(start, end));
                if let Some(lang) = self.short_language(start, end, distinct) {
                    self.active = Some(lang);
                    return self.send(n, lang, emit);
                }
                let duration = end - start;
                let score = self.score(&self.pending[start..end]);
                if score.enough(duration / FRAME)
                    || (self.active.is_none() && duration >= 14 * FRAME && score.strong(0.15, 0.94))
                    || (self.active.is_none() && duration >= 25 * FRAME && score.strong(0.06, 0.85))
                    || (duration >= STABLE_SPEECH && score.strong(0.15, 0.95))
                    || (self.changing
                        && duration >= ONSET_PROBES[0] * FRAME
                        && score.strong(0.20, 0.985))
                {
                    self.active = Some(score.language);
                } else if keep == 0 && self.active.is_none() {
                    self.active = self.isolated_word(start, end);
                }
            }
            Phase::Speech if end >= 24 * FRAME => {
                let score = self.score(&self.pending[end.saturating_sub(WINDOW)..end]);
                if score.language != self.current() && score.strong(0.55, 0.99) {
                    return self.switch(n, score.language, emit);
                }
            }
            _ => {}
        }
        if let Some((cut, language)) = self.late_reply(end, released) {
            self.send(cut, self.current(), emit)?;
            self.active = Some(language);
            return self.send(n - cut, language, emit);
        }
        // A weak first syllable followed by a hesitation can still be
        // decoded together with the next word. Stop always drains it now.
        if keep > 0
            && self.start_sample == 0
            && self.active.is_none()
            && self.pending.len() < SILENT_LEAD
        {
            return Ok(());
        }
        self.send(n, self.current(), emit)
    }

    fn current(&self) -> &'static str {
        self.active.unwrap_or(self.fallback)
    }

    fn score(&self, audio: &[f32]) -> Score {
        let raw = self.models.language_probabilities(&self.lid, audio);
        self.pair(&self.lid.restrict(&raw, &LANGUAGES))
    }

    fn pair(&self, probabilities: &[f32]) -> Score {
        let [a, b] = self.indices.map(|i| probabilities[i]);
        let probability = a.max(b);
        Score {
            language: LANGUAGES[usize::from(b > a)],
            probability,
            share: probability / (a + b).max(f32::MIN_POSITIVE),
        }
    }

    fn switch(&mut self, n: usize, language: &'static str, emit: &mut Emit<'_>) -> Result<()> {
        // Prefer a low-energy word boundary in the overlap. The original
        // samples on both sides are sent once, with no edits or crossfade.
        // Protect a full initial probe of the new language from being
        // attached to the old decoder, even if a later pause is quieter.
        let before = n.saturating_sub(ONSET_PROBES[0] * FRAME).min(4 * STEP);
        let old = before >= 20 * FRAME
            && self.score(&self.pending[..20 * FRAME]).language == self.current();
        let cut = if old {
            short_pause(&self.pending[..n], before)
                .or_else(|| level_change(&self.pending[..n], before))
                .unwrap_or_else(|| quietest(&self.pending, 12 * FRAME, before))
        } else {
            quietest(&self.pending, 0, before.min(14 * FRAME))
        };
        self.send(cut, self.current(), emit)?;
        self.active = Some(language);
        self.changing = false;
        self.send(n - cut, language, emit)
    }

    fn send(&mut self, n: usize, language: &'static str, emit: &mut Emit<'_>) -> Result<()> {
        if n != 0 {
            if let Err(err) = emit(SpeechChunk {
                language,
                start_sample: self.origin + self.start_sample,
                restart: self.resumed && self.start_sample == 0,
                pcm: &self.pending[..n],
            }) {
                self.phase = Phase::Ended;
                self.pending.clear();
                return Err(err);
            }
            self.pending.drain(..n);
            self.start_sample += n as u64;
        }
        Ok(())
    }
}

// A sustained level change helps locate a speaker boundary when one source
// is much quieter. Compare up to 288 ms on each side. This only places the
// probe or cut in the original PCM. The decision itself belongs to TinyLID.
fn level_change(samples: &[f32], before: usize) -> Option<usize> {
    let mut energy = [0.; (WINDOW + 2 * STEP) / FRAME];
    for (power, frame) in energy.iter_mut().zip(samples.as_chunks::<FRAME>().0) {
        *power = frame.iter().map(|v| v * v).sum::<f32>() + 1e-8;
    }
    let mut best = 40.; // about 16 dB in power
    let mut cut = None;
    let limit = (before / FRAME).min(energy.len() - 9);
    for i in 3..limit {
        let left = energy[i.saturating_sub(9)..i].iter().sum::<f32>() / i.min(9) as f32;
        let right = energy[i..i + 9].iter().sum::<f32>() / 9.;
        let jump = (left / right).max(right / left);
        if jump > best {
            best = jump;
            cut = Some(i * FRAME);
        }
    }
    cut
}

// With similar levels on both sides, a short fade between words
// is a better boundary than a longer pause after the new speaker's
// first word. Only scan for this after TinyLID confirms a switch.
fn short_pause(samples: &[f32], before: usize) -> Option<usize> {
    const EDGE: usize = 12 * FRAME;
    const BLOCK: usize = FRAME / 8; // 4 ms
    let energy = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
    let left = energy(&samples[..EDGE]);
    let right = energy(&samples[samples.len() - EDGE..]);
    if left.max(right) > 40. * left.min(right) {
        return None;
    }
    // At least 8 ms below both -60 dBFS and the quieter side by 30 dB.
    let threshold = (left.min(right) / (EDGE as f32 * 1000.)).min(1e-6) * BLOCK as f32;
    let mut quiet = 0;
    for (i, block) in samples[EDGE..before]
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
    {
        if energy(block) < threshold {
            quiet += 1;
        } else if quiet >= 2 {
            return Some(EDGE + i * BLOCK - quiet * BLOCK / 2);
        } else {
            quiet = 0;
        }
    }
    None
}

// Use 8 ms resolution only when placing an actual cut.
fn quietest(samples: &[f32], from: usize, to: usize) -> usize {
    const BLOCK: usize = FRAME / 4;
    samples[from..to]
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
        .map(|(i, block)| {
            (
                from + i * BLOCK + BLOCK / 2,
                block.iter().map(|v| v * v).sum::<f32>(),
            )
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map_or(0, |(offset, _)| offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the verified speech models"]
    fn a_quiet_reply_gets_a_fresh_probe_on_the_same_timeline() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut detector = StreamingDetector::new(&model, lid, "ru").unwrap();
        // The previous speaker overrode the fallback. Silence after a
        // possible change of speaker cannot force a switch back.
        detector.active = Some("en");
        let mut intervals = vec![];
        let mut emit = |chunk: SpeechChunk<'_>| {
            intervals.push((chunk.start_sample, chunk.pcm.len(), chunk.language));
            Ok(())
        };
        detector.push(&[0.; 233], &mut emit).unwrap();
        for size in [609, 37] {
            detector
                .push_with_reply(&vec![0.; size], Boundary::QuietReply, &mut emit)
                .unwrap();
            assert_eq!(detector.active_language(), Some("en"));
            assert!(detector.active.is_none());
            assert_eq!(detector.start_sample, 0);
        }
        detector.finish(&mut emit).unwrap();
        assert_eq!(
            intervals,
            [(0, 233, "en"), (233, 609, "en"), (842, 37, "en")]
        );
        assert!(
            detector
                .push_with_reply(&[0.], Boundary::QuietReply, |_| Ok(()))
                .is_err()
        );
        assert_eq!(detector.final_reply_span(), None);
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn only_the_first_packet_of_the_returning_voice_starts_a_new_decoder() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut detector = StreamingDetector::new(&model, lid, "ru").unwrap();
        detector.active = Some("en");
        let mut sent = 0;
        let mut restarts = Vec::new();
        let mut emit = |piece: SpeechChunk<'_>| {
            assert_eq!(piece.start_sample, sent);
            assert_eq!(piece.language, "en");
            assert!(!piece.pcm.is_empty());
            if piece.restart {
                restarts.push(sent);
            }
            sent += piece.pcm.len() as u64;
            Ok(())
        };
        detector.push(&[0.; 503], &mut emit).unwrap();
        detector
            .push_with_reply(&[0.; 5337], Boundary::QuietReply, &mut emit)
            .unwrap();
        detector
            .push_with_reply(&[0.; 13], Boundary::Resumed, &mut emit)
            .unwrap();
        detector
            .push(&vec![0.; SILENT_LEAD + 2 * STEP], &mut emit)
            .unwrap();
        detector.finish(&mut emit).unwrap();
        detector
            .finish(|_| panic!("second finish replayed the boundary"))
            .unwrap();
        assert_eq!(sent, (503 + 5337 + 13 + SILENT_LEAD + 2 * STEP) as u64);
        assert_eq!(restarts, [503 + 5337]);
        assert_eq!(detector.final_reply_span(), None);
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn resume_reports_the_quiet_span_before_replacing_its_clock() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut d = StreamingDetector::new(&models, lid, "ru").unwrap();
        d.origin = 997;
        d.active = Some("ru");
        d.start_sample = 8 * FRAME as u64;
        d.pending = vec![0.; 2 * FRAME + 17];
        d.quiet = 2 * FRAME;
        let mut sent = vec![];
        let mut emit = |s: SpeechChunk<'_>| {
            sent.push((s.start_sample, s.pcm.len(), s.restart, s.language));
            Ok(())
        };
        let reply = d.begin_level(Boundary::Resumed, &mut emit).unwrap();
        let end = 997 + 8 * FRAME as u64;
        assert_eq!(reply, Some((997, end)));
        d.push(&[0.25; 13], &mut emit).unwrap();
        d.finish(&mut emit).unwrap();
        d.finish(|_| panic!("duplicate stop")).unwrap();
        assert_eq!(
            sent,
            [
                (end, 2 * FRAME + 17, false, "ru"),
                (end + 2 * FRAME as u64 + 17, 13, true, "ru"),
            ]
        );
        assert_eq!(d.final_reply_span(), None);
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn reply_bounds_ignore_complete_quiet_frames_and_an_incomplete_tail() {
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut d = StreamingDetector::new(&models, lid, "ru").unwrap();
        let prefix = 997;
        d.start_sample = MIN_EVIDENCE as u64 + 2 * FRAME as u64 + 31;
        d.quiet = 2 * FRAME;
        d.phase = Phase::Ended;
        assert_eq!(d.final_reply_span(), None);
        d.origin = prefix;
        assert_eq!(
            d.final_reply_span(),
            Some((prefix, prefix + MIN_EVIDENCE as u64))
        );
        d.resumed = true;
        assert_eq!(d.final_reply_span(), None);
        d.resumed = false;
        d.quiet = 0;
        assert_eq!(
            d.final_reply_span(),
            Some((prefix, prefix + d.start_sample))
        );
        d.phase = Phase::Speech;
        assert_eq!(d.final_reply_span(), None);
        d.phase = Phase::Ended;
        d.start_sample = (FIRST_PAUSE + MIN_EVIDENCE) as u64;
        assert_eq!(d.final_reply_span(), None);
        d.quiet = FIRST_PAUSE;
        assert_eq!(d.final_reply_span(), None);
    }

    #[test]
    fn low_absolute_confidence_cannot_force_a_language() {
        let weak = Score {
            language: "en",
            probability: 0.001,
            share: 1.,
        };
        let ambiguous = Score {
            language: "ru",
            probability: 0.50,
            share: 0.51,
        };
        for frames in ONSET_PROBES {
            assert!(!weak.enough(frames));
            assert!(!ambiguous.enough(frames));
        }
    }

    #[test]
    fn ambiguous_short_reply_cannot_change_a_long_monologue() {
        let uncertain = Score {
            language: "en",
            probability: 0.08,
            share: 0.76,
        };
        assert!(!uncertain.accept_short(None, true));
        let clear = Score {
            language: "en",
            probability: 0.12,
            share: 0.98,
        };
        assert!(clear.accept_short(None, true));
        assert!(clear.accept_short(Some("ru"), true));
        assert!(!clear.accept_short(Some("ru"), false));

        let continuation = Score {
            language: "en",
            probability: 0.31,
            share: 0.995,
        };
        assert!(!continuation.accept_short(Some("ru"), false));
        assert!(continuation.accept_short(Some("en"), false));
    }

    #[test]
    fn early_confidence_only_relaxes_the_initial_vote() {
        let strong = Score {
            language: "en",
            probability: 0.70,
            share: 0.9995,
        };
        assert!(strong.accept_onset(ONSET_PROBES[0], None, false));
        assert!(!strong.accept_onset(ONSET_PROBES[0], Some("ru"), false));
        assert!(!strong.accept_onset(ONSET_PROBES[0], Some("en"), false));
    }

    #[test]
    fn first_vote_following_a_pause_cannot_reuse_a_weak_previous_language() {
        let previous = Score {
            language: "ru",
            probability: 0.68,
            share: 0.983,
        };
        assert!(!previous.accept_onset(ONSET_PROBES[0], Some("ru"), false));
        assert!(previous.accept_onset(ONSET_PROBES[1], Some("ru"), false));

        let next = Score {
            language: "en",
            probability: 0.3,
            share: 0.998,
        };
        assert!(!next.accept_onset(ONSET_PROBES[1], Some("ru"), true));
        assert!(!next.accept_onset(ONSET_PROBES[2], Some("ru"), false));
        assert!(next.accept_onset(ONSET_PROBES[2], Some("ru"), true));
    }

    #[test]
    fn a_tentative_change_can_extend_the_pause_but_cannot_select_a_language() {
        let tentative = Score {
            language: "en",
            probability: 0.17,
            share: 0.96,
        };
        let pause = OnsetPause::Normal.after_vote(true, &tentative);
        assert_eq!(pause, OnsetPause::PossibleChange);
        assert_eq!(pause.after_vote(false, &tentative), OnsetPause::Normal);
        let long = OnsetPause::AfterSilence.after_vote(true, &tentative);
        assert_eq!(long, OnsetPause::AfterSilence);
        assert_eq!(long.after_vote(false, &tentative), OnsetPause::Normal);

        assert!(!tentative.accept_onset(ONSET_PROBES[2], Some("ru"), false));
        assert!(!tentative.accept_onset(ONSET_PROBES[1], Some("ru"), true));
        assert!(tentative.accept_onset(ONSET_PROBES[2], Some("ru"), true));
        assert!(
            !Score {
                share: 0.94,
                ..tentative
            }
            .accept_onset(ONSET_PROBES[2], Some("ru"), true)
        );
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn a_soft_start_waits_for_voice_but_cannot_hold_the_stream_indefinitely() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load_with_threads(1)
            .unwrap();
        let lid = crate::language::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        for confirms in [false, true] {
            let mut d = StreamingDetector::new(&model, Arc::clone(&lid), "en").unwrap();
            d.start_sample = FRAME as u64;
            d.active = Some("ru");
            d.quiet = FIRST_PAUSE;
            // A weak frame at the usual release point is not voice.
            // Supply VAD probabilities directly so the test also covers
            // the exact upper bound without depending on a recording.
            let mut sent = vec![];
            let mut emit = |chunk: SpeechChunk<'_>| {
                assert_eq!(chunk.start_sample as usize, FRAME + sent.len());
                assert_eq!(chunk.language, "ru");
                sent.extend_from_slice(chunk.pcm);
                Ok(())
            };
            let mut original = vec![];
            let limit = PAD + 3 * STEP;
            for n in (FRAME..=limit).step_by(FRAME) {
                let frame = [0.0002 * (n / FRAME) as f32; FRAME];
                d.pending.extend_from_slice(&frame);
                original.extend_from_slice(&frame);
                let probability = if n == PAD + STEP {
                    0.36
                } else if n == limit && confirms {
                    0.51
                } else {
                    0.
                };
                d.advance(probability, &mut emit).unwrap();
                if n < limit {
                    assert!(matches!(d.phase, Phase::Quiet));
                    assert_eq!(d.pending.len(), n);
                }
            }
            if confirms {
                assert!(matches!(d.phase, Phase::Onset(_)));
                assert_eq!(d.onset_pause, OnsetPause::AfterSilence);
                assert_eq!(d.pending.len(), limit);
            } else {
                assert!(matches!(d.phase, Phase::Quiet));
                assert_eq!(d.pending.len(), PAD);
            }
            d.finish(&mut emit).unwrap();
            assert_eq!(sent, original);
        }
    }

    #[test]
    fn short_quiet_boundary_preserves_the_new_utterance() {
        let mut pcm = [0.2; FRAME * 4];
        pcm[FRAME..FRAME + 128].fill(0.001);
        pcm[3 * FRAME..].fill(0.);
        assert_eq!(quietest(&pcm, 0, 3 * FRAME), FRAME + 64);
        assert_eq!(quietest(&pcm, 0, 0), 0);
    }

    #[test]
    fn first_short_pause_precedes_an_internal_word_gap() {
        let mut pcm = vec![0.12; WINDOW + 2 * STEP];
        let before = 32 * FRAME;
        pcm[13 * FRAME..13 * FRAME + 64].fill(0.);
        assert_eq!(short_pause(&pcm, before), None);
        pcm[15 * FRAME..16 * FRAME].fill(0.0001);
        pcm[24 * FRAME..30 * FRAME].fill(0.);
        assert_eq!(short_pause(&pcm, before), Some(15 * FRAME + FRAME / 2));
        // A large level difference is handled by level_change instead.
        pcm[32 * FRAME..].fill(0.001);
        assert_eq!(short_pause(&pcm, before), None);
    }

    #[test]
    fn level_boundary_is_symmetric_and_requires_a_sustained_change() {
        let mut pcm = vec![0.1; WINDOW];
        assert_eq!(level_change(&pcm, 24 * FRAME), None);
        for (a, b) in [(0.5, 0.01), (0.01, 0.5)] {
            pcm[..12 * FRAME].fill(a);
            pcm[12 * FRAME..].fill(b);
            assert_eq!(level_change(&pcm, 24 * FRAME), Some(12 * FRAME));
            assert_eq!(level_change(&pcm, 0), None);
        }
    }

    #[test]
    #[ignore = "requires the pinned speech and language models"]
    fn pause_already_sent_with_the_first_decision_cannot_be_sent_twice() {
        let model = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let lid = super::super::DetectorModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let mut detector = StreamingDetector::new(&model, lid, "en").unwrap();
        detector.phase = Phase::Speech;
        detector.active = Some("ru");
        detector.quiet = PAUSE - FRAME;
        detector.start_sample = 32 * FRAME as u64;
        detector
            .push(&[0.; FRAME], |_| panic!("pause exceeded pending audio"))
            .unwrap();
        let mut emitted = 0;
        detector
            .finish(|chunk| {
                assert_eq!(
                    (chunk.start_sample, chunk.language),
                    (32 * FRAME as u64, "ru")
                );
                emitted += chunk.pcm.len();
                Ok(())
            })
            .unwrap();
        assert_eq!(emitted, FRAME);
    }
}
