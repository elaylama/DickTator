mod router;
mod timing;
use super::{Assets, Config, Control, Cue, Mode, Result, audio, export, record};
use crate::{Decoder, PRIME_MS, PRIMING, SAMPLE_RATE, append, suffix, translation::Translator};
use router::{Direction, Recognize, Stream};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tinyasr::{DEFAULT_BEAM, Event, Models, Transcription, Word};

const INFERENCE: &str = "Не удалось начать распознавание";
const PREVIEW_INTERVAL: Duration = Duration::from_millis(400);

// Allow two preview intervals of lag, measured against active capture
// time. ASR uses the decoder position to limit speculative full passes.
// Translation uses the input position: the detector normally holds back
// more than 800 ms even with no queueing. Final cues always translate.
fn preview_current(elapsed: Duration, offset_ms: u64, samples: u64) -> bool {
    let through = Duration::from_millis(offset_ms + ms(samples));
    elapsed.saturating_sub(through) <= PREVIEW_INTERVAL * 2
}

// Normally a final caption expires 6.5 s after speech ended. A slow
// translation can arrive after that. Give it at least 3 s of active
// capture time, unless a newer phrase on this track supersedes it.
fn late_caption(end_ms: u64, now: Duration) -> Option<u64> {
    let until = (now.as_millis() as u64).saturating_add(3000);
    (until > end_ms.saturating_add(6500)).then_some(until)
}

struct Lane<'a> {
    decoder: Decoder<'a>,
    samples: u64,
    cues: Phrases<'a>,
    last_draft: Option<Instant>,
    preview: Option<&'a Direction<'a>>,
}

/// File and live decoders publish the same timed, searchable phrases.
struct Phrases<'a> {
    index: usize,
    translator: Option<&'a Direction<'a>>,
    alternate: Option<&'a Direction<'a>>,
    lead_ms: u64,
    offset_ms: u64,
    language: Option<super::SpokenLanguage>,
    last_word: Option<Word>,
    correction: Option<(super::SpokenLanguage, u64)>,
    last_end: u64,
}

impl<'a> Phrases<'a> {
    fn new(index: usize, translator: Option<&'a Direction<'a>>) -> Self {
        Self {
            index,
            translator,
            alternate: None,
            lead_ms: PRIME_MS,
            offset_ms: 0,
            language: None,
            last_word: None,
            correction: None,
            last_end: 0,
        }
    }

    // An explicit selection bypasses script inference entirely. Only the
    // language assigned to this phrase and its translation can change.
    fn evidence<'b>(
        &self,
        start: f32,
        parts: impl IntoIterator<Item = &'b str>,
    ) -> Option<super::SpokenLanguage> {
        self.language?;
        // TinyASR aligns neighbouring words on a 40 ms grid. Carry the
        // correction across a split commit only within that word gap.
        let begin_ms = ((start * 1000.).round() as u64).saturating_sub(self.lead_ms);
        let previous = self
            .correction
            .and_then(|(lang, end)| (begin_ms <= end.saturating_add(120)).then_some(lang));
        crate::language::phrase_with_context(parts, previous)
    }

    fn after_feed(&self, detected: Option<super::SpokenLanguage>) -> Option<super::SpokenLanguage> {
        if detected == self.language
            && let Some((corrected, _)) = self.correction
        {
            return Some(corrected);
        }
        detected
    }

    fn direction(&self, source: Option<super::SpokenLanguage>) -> Option<&'a Direction<'a>> {
        if source == self.language {
            self.translator
        } else {
            self.alternate
        }
    }

    fn commit(&mut self, control: &Control, words: &[Word], limit_ms: u64) -> Result<()> {
        let skip =
            usize::from(self.last_word.is_some() && self.last_word.as_ref() == words.first());
        if let Some(w) = words.last() {
            self.last_word = Some(w.clone());
        }
        let mut words = &words[skip..];
        while !words.is_empty() {
            let end = words
                .windows(2)
                .position(|pair| {
                    !pair[1].join
                        && (sentence_end(&pair[0].text) || pair[1].start - pair[0].end >= 1.2)
                })
                .map_or(words.len(), |i| i + 1);
            let (sentence, rest) = words.split_at(end);
            words = rest;
            let mut cues = self.break_lines(sentence, limit_ms);
            if cues.is_empty() {
                continue;
            }
            let source = self
                .evidence(sentence[0].start, cues.iter().map(|c| c.original.as_str()))
                .or(self.language);
            self.correction = source
                .filter(|_| source != self.language)
                .map(|lang| (lang, self.last_end));
            let translation = self.direction(source).map(Direction::model).transpose();
            if let Ok(Some(engine)) = translation {
                let parts: Vec<_> = cues.iter().map(|c| c.original.as_str()).collect();
                if let Some(translations) = engine.sentence(&parts) {
                    for (cue, translated) in cues.iter_mut().zip(translations) {
                        cue.translated = translated;
                    }
                } else {
                    for cue in &mut cues {
                        cue.translated = engine.translate(&cue.original);
                    }
                }
            }
            let mut state = control.lock();
            if let Err(error) = translation {
                // Auto may first need this direction minutes into a call.
                // Publish the original and warning together. A failure is
                // cached only for this direction by Direction::model.
                if self.language.is_none() {
                    return Err(error);
                }
                state.view.translation_issue.get_or_insert(error);
            }
            if let Some(language) = source {
                state.view.meters[self.index].language = Some(language);
            }
            for mut cue in cues {
                cue.language = source;
                state.commit(cue);
            }
        }
        Ok(())
    }

    fn break_lines(&mut self, mut words: &[Word], limit_ms: u64) -> Vec<Cue> {
        let mut cues = Vec::new();
        while !words.is_empty() {
            let (line, rest) = words.split_at(line_end(words));
            words = rest;
            let mut original = String::new();
            append(&mut original, line);
            if original.is_empty() {
                continue;
            }
            let (start, end) = interval(
                &line[0],
                &line[line.len() - 1],
                self.last_end,
                limit_ms,
                self.lead_ms,
            );
            self.last_end = end;
            cues.push(Cue {
                language: self.language,
                track: self.index,
                start: self.offset_ms + start,
                end: self.offset_ms + end,
                original,
                translated: String::new(),
            });
        }
        cues
    }
}

pub(super) fn sentence_end(value: &str) -> bool {
    value
        .trim_end_matches(['"', '»', '”', ')', ']'])
        .ends_with(['.', '?', '!', '…'])
}

// Prefer clauses and audible pauses. Balance a short final remainder
// instead of sending the last one or two words to a cue of their own.
fn line_end(words: &[Word]) -> usize {
    let mut limit = 0;
    let mut chars = 0;
    for (i, word) in words.iter().enumerate() {
        chars += word.text.chars().count() + usize::from(i > 0 && !word.join);
        if words.get(i + 1).is_some_and(|next| next.join) {
            continue;
        }
        if limit > 0 && (i >= 14 || word.end - words[0].start > 6. || chars > 84) {
            break;
        }
        limit = i + 1;
    }
    if limit == words.len() {
        return limit;
    }
    let target = if words.len() - limit < 4 {
        words.len().div_ceil(2).min(limit)
    } else {
        limit
    };
    (1..=limit)
        .filter(|&i| !words[i].join && i >= target.div_ceil(2))
        .max_by_key(|&i| {
            let clause = words[i - 1].text.ends_with([',', ';', ':', '—']);
            let pause = (words[i].start - words[i - 1].end).clamp(0., 0.5);
            i32::from(clause) * 6 + (pause * 12.) as i32
                - i.abs_diff(target) as i32
                - i32::from(words.len() - i < 3) * 8
        })
        .unwrap_or(limit)
}

// TinyASR pads a partial final frame with zeros. Never export the padding.
fn interval(first: &Word, last: &Word, previous: u64, limit: u64, lead_ms: u64) -> (u64, u64) {
    let time = |s: f32| ((s * 1000.).round() as u64).saturating_sub(lead_ms);
    let begin = time(first.start).max(previous).min(limit.saturating_sub(1));
    (begin, time(last.end).max(begin + 1).min(limit))
}

impl Lane<'_> {
    fn publish(&mut self, control: &Control, words: &[Word], limit: u64) -> Result<()> {
        let previous = self.cues.last_end;
        self.cues.commit(control, words, limit)?;
        self.reset_draft(control, self.cues.last_end != previous);
        Ok(())
    }

    fn reset_draft(&mut self, control: &Control, published: bool) {
        // Read the clock before taking the state lock. A pause must
        // suspend this deadline along with the rest of the recording.
        let now = published.then(|| control.time().duration());
        self.last_draft = None;
        self.preview = None;
        let mut state = control.lock();
        let meter = &mut state.view.meters[self.cues.index];
        meter.draft.clear();
        meter.translated.clear();
        if let Some(now) = now {
            meter.caption_until_ms = late_caption(self.cues.offset_ms + self.cues.last_end, now);
        }
    }

    fn update(&mut self, control: &Control, events: Vec<Event>) -> Result<()> {
        let limit = if self.cues.language.is_some() {
            ms(self.samples)
        } else {
            u64::MAX
        };
        for event in events {
            match event {
                Event::Eou { .. } => {}
                Event::Commit(words) => {
                    self.publish(control, &words, limit)?;
                }
                Event::Replace(words) => {
                    // Replace only this language segment, preserving earlier turns.
                    {
                        let mut state = control.lock();
                        state.cues.retain(|cue| {
                            cue.track != self.cues.index || cue.start < self.cues.offset_ms
                        });
                        state.view.count = state.cues.len();
                        state.view.meters[self.cues.index].caption_until_ms = None;
                        state.view.recent.retain(|cue| {
                            cue.track != self.cues.index || cue.start < self.cues.offset_ms
                        });
                    }
                    self.cues.last_end = 0;
                    self.cues.last_word = None;
                    self.cues.correction = None;
                    self.publish(control, &words, limit)?;
                }
                Event::Partial { open, tail } => {
                    let mut draft = String::new();
                    append(&mut draft, &open);
                    append(&mut draft, &tail);
                    let next = suffix(&draft, 300).to_owned();
                    let evidence = open
                        .first()
                        .or(tail.first())
                        .and_then(|first| self.cues.evidence(first.start, [next.as_str()]));
                    let direction = self.cues.direction(evidence.or(self.cues.language));
                    let mut state = control.lock();
                    let meter = &mut state.view.meters[self.cues.index];
                    if meter.draft != next {
                        // A correction can even flip a negation. Never show the
                        // previous translation underneath the new draft.
                        meter.translated.clear();
                        self.preview = direction.filter(|_| !next.is_empty());
                        if evidence.is_some() {
                            meter.language = evidence;
                        }
                        meter.draft = next;
                    }
                }
            }
        }
        Ok(())
    }
}

impl<'a> Recognize<'a> for Lane<'a> {
    fn begin(models: &'a Models, language: &'static str, cues: Phrases<'a>) -> Result<Self> {
        Ok(Self {
            decoder: Decoder::new(models, language).map_err(|_| INFERENCE)?,
            samples: 0,
            cues,
            last_draft: None,
            preview: None,
        })
    }

    fn feed(&mut self, control: &Control, pcm: &[f32]) -> Result<()> {
        let elapsed = control.time().duration();
        for chunk in pcm.chunks(1600) {
            self.samples += chunk.len() as u64;
            let behind = !preview_current(elapsed, self.cues.offset_ms, self.samples);
            let events = self.decoder.session.push_with_backlog(chunk, behind);
            self.update(control, events)?;
        }
        Ok(())
    }

    fn preview(&mut self, control: &Control, received: u64) -> Result<()> {
        // Only the latest draft survives this input block. A language
        // switch has already committed the previous decoder's words.
        if let Some(engine) = self.preview
            && !control.stopped()
            && self
                .last_draft
                .is_none_or(|t| t.elapsed() >= PREVIEW_INTERVAL)
            && preview_current(control.time().duration(), 0, received)
        {
            self.preview = None;
            self.last_draft = Some(Instant::now());
            let model = match engine.model() {
                Ok(model) => model,
                // A draft can change languages before commit. Report a
                // missing model only if a final phrase needs that direction.
                Err(_) if self.cues.language.is_some() => return Ok(()),
                Err(error) => return Err(error),
            };
            let draft = control.lock().view.meters[self.cues.index].draft.clone();
            let preview = model.translate(&draft);
            control.lock().view.meters[self.cues.index].translated = preview;
        }
        Ok(())
    }

    fn phrases(&self) -> &Phrases<'a> {
        &self.cues
    }

    fn end(mut self, control: &Control) -> Result<()> {
        let events = self.decoder.session.finish();
        self.update(control, events)?;
        if self.cues.language.is_some() {
            self.reset_draft(control, false);
        }
        Ok(())
    }
}

pub(super) fn run(
    config: &Config,
    assets: Assets,
    control: &Control,
    rx: mpsc::Receiver<record::Input>,
    recovery: &mut super::recovery::Recovery,
) -> Result<()> {
    let (send, speech) = mpsc::sync_channel(1024);
    if !config.mode.streams() {
        return infer(config, assets, control, speech);
    }
    let folder = if config.mode == Mode::Record {
        Some(export::create_folder(
            config.output.as_deref().ok_or("Выбери папку")?,
        )?)
    } else {
        None
    };
    control.lock().view.folder.clone_from(&folder);
    // Start writing immediately. A cold translation model can take longer to
    // load than the raw audio queue holds, especially with several sources.
    thread::scope(|scope| {
        let count = config.tracks.len();
        let checkpoints = folder.as_deref().and_then(|dir| {
            let (tx, rx) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("studio-recovery".into())
                .spawn_scoped(scope, move || {
                    recovery.listen(dir, control, &config.tracks, rx)
                })
                .ok()
                .map(|_| tx)
        });
        let dir = folder.as_deref();
        let writer = scope.spawn(move || {
            let result = record::collect(control, count, dir, rx, send, checkpoints);
            control.stop();
            result
        });
        let inference = infer(config, assets, control, speech);
        control.stop();
        let saved = writer.join().map_err(|_| "Сбой записи звука")?;
        inference.and(saved)
    })
}

fn infer(
    config: &Config,
    assets: Assets,
    control: &Control,
    speech: mpsc::Receiver<record::Block>,
) -> Result<()> {
    if config.mode == Mode::Text {
        let translator = Translator::load(&assets.translations, &config.tracks[0].language)?;
        control.lock().view.loading = false;
        return super::document::run(&config.text, &translator, control);
    }
    if config.mode == Mode::File
        && let Some(path) = config.input.as_deref().filter(|p| super::is_subtitle(p))
    {
        let translator = config
            .translate
            .then(|| Translator::load(&assets.translations, &config.tracks[0].language))
            .transpose()?;
        return super::subtitles::run(path, translator.as_ref(), control);
    }

    let auto = config
        .tracks
        .iter()
        .any(|track| track.language == super::AUTO);
    let detector = auto.then(|| assets.speech.detector().load()).transpose()?;
    let models = assets.speech.load()?;
    let directions = crate::LANGUAGES.map(|code| Direction::new(&assets.translations, code));
    let translations: &[_] = if config.translate { &directions } else { &[] };
    if config.mode == Mode::File {
        let lane = Stream::<Offline>::new(config, 0, &models, translations, detector.as_ref())?;
        return transcribe(config, control, lane);
    }
    let count = config.tracks.len();
    let create =
        |index| Stream::<Lane>::new(config, index, &models, translations, detector.as_ref());
    if config.mode.streams() && (2..=super::SpeechModel::threads()).contains(&count) {
        return live_tracks(control, speech, count, create);
    }
    let mut lanes = (0..count).map(create).collect::<Result<Vec<_>>>()?;
    control.lock().view.loading = false;
    for block in speech {
        lanes[block.track].push(control, &block.pcm)?;
    }
    for lane in lanes {
        lane.finish(control)?;
    }
    Ok(())
}

// Each track has one worker and a bounded queue. A long decode can overlap
// with the other tracks without blocking active capture or WAV writes.
// The dispatcher transfers ownership of each buffer without copying it.
fn live_tracks<'a>(
    control: &Control,
    speech: mpsc::Receiver<record::Block>,
    count: usize,
    create: impl Fn(usize) -> Result<Stream<'a, Lane<'a>>> + Sync,
) -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let loading = AtomicUsize::new(count);
    thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(count);
        let mut inputs = Vec::with_capacity(count);
        for index in 0..count {
            let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(8);
            let loading = &loading;
            let create = &create;
            let job = thread::Builder::new()
                .name(format!("studio-live-{index}"))
                .spawn_scoped(scope, move || {
                    let result = Models::on_current_thread(|| {
                        let mut lane = create(index)?;
                        if loading.fetch_sub(1, Ordering::AcqRel) == 1 {
                            control.lock().view.loading = false;
                        }
                        for pcm in rx {
                            lane.push(control, &pcm)?;
                        }
                        lane.finish(control)
                    });
                    if result.is_err() {
                        control.stop();
                    }
                    result
                })
                .map_err(|_| INFERENCE)?;
            inputs.push(tx);
            jobs.push(job);
        }
        for block in speech {
            if inputs[block.track].send(block.pcm).is_err() {
                break; // the failed worker owns the original error
            }
        }
        drop(inputs);
        let mut result = Ok(());
        for job in jobs {
            result = result.and(job.join().unwrap_or(Err(INFERENCE)));
        }
        result
    })
}

fn ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(SAMPLE_RATE)
}

const FILE_WINDOW: usize = SAMPLE_RATE as usize * 8;

fn file_decoder<'a>(models: &'a Models, language: &str) -> Result<(Transcription<'a>, u64)> {
    let mut decoder = Transcription::new(models, language, DEFAULT_BEAM).map_err(|_| INFERENCE)?;
    // On the FLEURS development split a shorter pre-roll reduced Russian
    // word errors. Keep the full 200 ms for English and all live streams.
    let lead_ms = if language == "ru" { 80 } else { PRIME_MS };
    decoder.push(&PRIMING[..lead_ms as usize * SAMPLE_RATE as usize / 1000]);
    Ok((decoder, lead_ms))
}

// A finished recording has no use for repeated live previews. Drain decoded
// pieces as PCM arrives so the recognizer can discard its older audio window.
struct Offline<'a> {
    decoder: Transcription<'a>,
    phrases: Phrases<'a>,
    count: u64,
    remaining: usize,
}

impl Offline<'_> {
    fn drain(&mut self, control: &Control) -> Result<()> {
        if control.stopped() {
            return Err(super::STOPPED);
        }
        for words in &mut self.decoder {
            if control.stopped() {
                return Err(super::STOPPED);
            }
            self.phrases.commit(control, &words, ms(self.count))?;
        }
        Ok(())
    }
}

impl<'a> Recognize<'a> for Offline<'a> {
    fn begin(models: &'a Models, language: &'static str, mut phrases: Phrases<'a>) -> Result<Self> {
        let (decoder, lead_ms) = file_decoder(models, language)?;
        phrases.lead_ms = lead_ms;
        Ok(Self {
            decoder,
            phrases,
            count: 0,
            remaining: FILE_WINDOW,
        })
    }

    fn feed(&mut self, control: &Control, mut pcm: &[f32]) -> Result<()> {
        // Keep the same full-context pulls for WAV, Opus, AAC and all other
        // codecs, irrespective of the input packet or detector block size.
        while !pcm.is_empty() {
            let (chunk, rest) = pcm.split_at(pcm.len().min(self.remaining));
            self.decoder.push(chunk);
            pcm = rest;
            self.count += chunk.len() as u64;
            self.remaining -= chunk.len();
            if self.remaining == 0 {
                self.drain(control)?;
                self.remaining = FILE_WINDOW;
            }
        }
        Ok(())
    }

    fn phrases(&self) -> &Phrases<'a> {
        &self.phrases
    }

    fn end(mut self, control: &Control) -> Result<()> {
        self.decoder.finish();
        self.drain(control)
    }
}

fn transcribe<'a>(
    config: &Config,
    control: &Control,
    mut lane: Stream<'a, Offline<'a>>,
) -> Result<()> {
    let path = config.input.as_deref().ok_or("Выбери аудиофайл")?;
    let mut count = 0_u64;
    control.lock().view.loading = false;
    let (index, envelope) = audio::decode_file(path, config.audio_track, |pcm, frames, total| {
        if control.stopped() {
            return Err(super::STOPPED);
        }
        lane.push(control, pcm)?;
        count += pcm.len() as u64;
        let mut state = control.lock();
        state.view.duration_ms = ms(count);
        state.view.progress = total
            .filter(|&n| n > 0)
            .map(|n| (frames.saturating_mul(100) / n).min(99) as u8);
        Ok(())
    })?;
    lane.finish(control)?;
    let _ = control.media.set(index);
    let row = envelope.finish(ms(count));
    let _ = control.waveform.set(std::sync::Arc::new(vec![row]));
    control.lock().view.progress = Some(100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the verified speech models"]
    fn silence_noise_and_tones_do_not_create_subtitles() {
        let models = super::super::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let rate = SAMPLE_RATE as usize;
        let mut seed = 7_u32;
        let samples = (0..rate * 10)
            .map(|i| {
                let t = i as f32 / rate as f32;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                match i / rate {
                    2..=4 => ((seed >> 8) as f32 / 16_777_216. - 0.5) * 0.04,
                    6..=8 => (std::f32::consts::TAU * 520. * t).sin() * 0.012,
                    _ => 0.,
                }
            })
            .collect::<Vec<_>>();
        for language in ["ru", "en"] {
            let (mut file, _) = file_decoder(&models, language).unwrap();
            for chunk in samples.chunks(FILE_WINDOW) {
                file.push(chunk);
                if chunk.len() == FILE_WINDOW {
                    assert!(file.next().is_none());
                }
            }
            file.finish();
            assert!(file.next().is_none());
        }
    }

    #[test]
    fn a_clear_sentence_can_repair_auto_translation_without_changing_the_decoder() {
        use super::super::SpokenLanguage::{English, Russian};
        let path = std::path::Path::new("");
        let ru = Direction::new(path, "ru");
        let en = Direction::new(path, "en");
        let mut cues = Phrases::new(0, Some(&ru));
        let speech = ["Hello, how are you?"];
        assert_eq!(cues.evidence(0., speech), None);
        assert!(std::ptr::eq(cues.direction(None).unwrap(), &ru));

        cues.language = Some(Russian);
        cues.alternate = Some(&en);
        let source = cues.evidence(0., speech).or(cues.language);
        assert_eq!(source, Some(English));
        assert!(std::ptr::eq(cues.direction(source).unwrap(), &en));
        assert_eq!(cues.language, Some(Russian));
        assert_eq!(cues.evidence(0., ["London"]), None);
        assert_eq!(cues.evidence(0., ["Проверим связь", "hello world"]), None);
        assert!(std::ptr::eq(
            cues.direction(cues.evidence(0., ["Всё в порядке."]).or(cues.language))
                .unwrap(),
            &ru
        ));

        // An auto project still records the corrected language with translation off.
        let mut no_translation = Phrases::new(0, None);
        no_translation.language = Some(English);
        let source = no_translation.evidence(0., ["Сегодня", "отличная погода."]);
        assert_eq!(source, Some(Russian));
        assert!(no_translation.direction(source).is_none());
    }

    #[test]
    fn a_short_tail_keeps_the_language_only_at_a_matching_word_boundary() {
        use super::super::SpokenLanguage::{English, Russian};
        for (chosen, actual, tail, different) in [
            (Russian, English, "today.", "Нет."),
            (English, Russian, "сегодня.", "No."),
        ] {
            let mut cues = Phrases::new(0, None);
            cues.language = Some(chosen);
            cues.last_end = 9800;
            cues.offset_ms = 40000;
            assert_eq!(cues.evidence(10., [tail]), None);
            cues.correction = Some((actual, cues.last_end));
            assert_eq!(cues.evidence(10., [tail]), Some(actual));
            assert_eq!(cues.evidence(10.12, [tail]), Some(actual));
            for word in [
                different,
                "42",
                "https://example.org",
                "Windows",
                "API",
                "test или нет",
            ] {
                assert_eq!(cues.evidence(10., [word]), None);
            }
            assert_eq!(cues.evidence(10.16, [tail]), None);
            cues.language = None;
            assert_eq!(cues.evidence(10., [tail]), None);
        }
    }

    fn control() -> Control {
        use super::super::{Clock, Meter};
        let control = Control {
            restore_waveform: std::sync::Once::new(),
            state: Default::default(),
            waveform: Default::default(),
            media: Default::default(),
            stop: Default::default(),
            clock: std::sync::Mutex::new(Clock {
                start: None,
                end: None,
                before: Duration::ZERO,
                history: Default::default(),
                gains: Vec::new(),
            }),
        };
        control.lock().view.meters = vec![Meter::default(); 2];
        control
    }

    fn word(text: &str, start: f32, end: f32) -> Word {
        Word {
            text: text.to_owned(),
            start,
            end,
            join: false,
        }
    }

    #[test]
    fn lazy_translator_failure_keeps_auto_text_and_the_first_error() {
        use super::super::SpokenLanguage::{English, Russian};
        let control = control();
        let missing = Direction::new(std::path::Path::new("missing-translations"), "en");
        let mut phrases = Phrases::new(0, Some(&missing));
        phrases.language = Some(English);
        phrases.offset_ms = 3000;
        assert!(
            serde_json::to_value(&control.lock().view)
                .unwrap()
                .get("translation_issue")
                .is_none()
        );
        phrases
            .commit(&control, &[word("Hello!", 0.2, 0.8)], 1500)
            .unwrap();
        let error = missing.model().err().unwrap();
        {
            let mut state = control.lock();
            assert_eq!(state.view.translation_issue, Some(error));
            assert_eq!(
                serde_json::to_value(&state.view).unwrap()["translation_issue"],
                error
            );
            assert!(state.view.error.is_empty());
            assert!(!state.view.has_translation);
            assert_eq!(state.cues[0].original, "Hello!");
            assert_eq!(state.cues[0].language, Some(English));
            assert_eq!((state.cues[0].start, state.cues[0].end), (3000, 3600));
            state.view.error = "Recording failed".into();
        }
        // A different error on another worker must not obscure the first
        // warning or a fatal error reported by the recording thread.
        let other = Direction::new(std::path::Path::new("unused"), "invalid");
        let mut second = Phrases::new(1, Some(&other));
        second.language = Some(Russian);
        second
            .commit(&control, &[word("Привет!", 0.2, 0.9)], 1500)
            .unwrap();
        let mut state = control.lock();
        state.refresh_translation_status();
        assert_eq!(state.view.count, 2);
        assert_eq!(state.cues[1].original, "Привет!");
        assert!(state.cues.iter().all(|cue| cue.translated.is_empty()));
        assert_eq!(state.view.translation_issue, Some(error));
        assert_eq!(state.view.error, "Recording failed");
    }

    #[test]
    #[ignore = "requires the pinned speech and translation models"]
    fn a_failed_lazy_translator_preview_keeps_the_other_direction_available() {
        use super::super::SpokenLanguage::{English, Russian};
        let control = control();
        let models = super::super::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        let root = std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
            .unwrap_or_else(|| "../Vendor/Models".into());
        let ru = Direction::new(std::path::Path::new(&root), "ru");
        let en = Direction::new(std::path::Path::new("missing-translations"), "en");
        let mut phrases = Phrases::new(0, Some(&ru));
        phrases.language = Some(Russian);
        phrases.alternate = Some(&en);
        let mut lane = Lane::begin(&models, "ru", phrases).unwrap();
        lane.samples = 4 * SAMPLE_RATE as u64;
        let english = vec![word("Hello, how are you?", 0.2, 1.4)];
        lane.update(
            &control,
            vec![Event::Partial {
                open: english.clone(),
                tail: vec![],
            }],
        )
        .unwrap();
        lane.preview(&control, lane.samples).unwrap();
        {
            let state = control.lock();
            assert_eq!(state.view.translation_issue, None);
            assert_eq!(state.view.meters[0].draft, "Hello, how are you?");
            assert!(state.view.meters[0].translated.is_empty());
        }
        lane.update(
            &control,
            vec![
                Event::Commit(english),
                Event::Commit(vec![word("Сегодня хорошая погода.", 1.7, 3.2)]),
            ],
        )
        .unwrap();
        let state = control.lock();
        assert_eq!(state.cues.len(), 2);
        assert_eq!(state.cues[0].language, Some(English));
        assert!(state.cues[0].translated.is_empty());
        assert_eq!(state.cues[1].language, Some(Russian));
        assert!(state.cues[1].translated.to_lowercase().contains("weather"));
        assert!(state.view.has_translation && state.view.error.is_empty());
        assert_eq!(state.view.translation_issue, en.model().err());
    }

    #[test]
    fn a_split_commit_updates_only_its_own_track_and_keeps_real_replies() {
        use super::super::SpokenLanguage::{English, Russian};
        let control = control();
        let mut a = Phrases::new(0, None);
        let mut b = Phrases::new(1, None);
        a.language = Some(Russian);
        b.language = Some(Russian);
        a.offset_ms = 5000;
        a.commit(
            &control,
            &[
                word("The", 0.2, 0.4),
                word("weather", 0.4, 0.9),
                word("is", 0.9, 1.),
                word("nice", 1., 1.2),
            ],
            2000,
        )
        .unwrap();
        // The acoustic badge is updated just after a feed callback.
        assert_eq!(a.after_feed(Some(Russian)), Some(English));
        assert_eq!(b.after_feed(Some(Russian)), Some(Russian));
        assert_eq!(a.after_feed(None), None);
        let tail = word("today.", 1.2, 1.6);
        a.commit(&control, std::slice::from_ref(&tail), 2000)
            .unwrap();
        b.commit(&control, &[tail], 2000).unwrap();
        {
            let state = control.lock();
            assert_eq!(state.cues[1].language, Some(English));
            assert_eq!((state.cues[1].start, state.cues[1].end), (6000, 6400));
            assert_eq!(state.cues[2].language, Some(Russian));
            assert_eq!(state.view.meters[0].language, Some(English));
            assert_eq!(state.view.meters[1].language, Some(Russian));
        }
        a.commit(&control, &[word("Да.", 1.6, 1.92)], 2000).unwrap();
        let state = control.lock();
        assert_eq!(a.after_feed(Some(Russian)), Some(Russian));
        assert_eq!(state.cues[3].language, Some(Russian));
        assert_eq!(state.cues[3].original, "Да.");
        assert_eq!(state.view.meters[0].language, Some(Russian));
    }

    #[test]
    fn a_delayed_translation_does_not_expire_before_it_can_be_read() {
        let deadline = |now| late_caption(8_000, Duration::from_millis(now));
        assert_eq!(deadline(7_980), None);
        assert_eq!(deadline(11_500), None);
        assert_eq!(deadline(11_501), Some(14_501));
        assert_eq!(deadline(18_000), Some(21_000));
    }

    #[test]
    fn preview_tracks_the_absolute_audio_clock_across_language_switches() {
        let now = Duration::from_millis(30_000);
        assert!(!preview_current(now, 28_000, 16_000));
        assert!(preview_current(now, 28_200, 16_000));
        assert!(preview_current(now, 29_000, 16_000));
        assert!(preview_current(now, 30_000, 16_000));
    }

    #[test]
    fn detector_lookahead_is_not_translation_backlog() {
        // A lane has accepted ten seconds of audio. Its new decoder
        // starts at 7 s, and the detector is holding 28 Silero frames.
        let now = Duration::from_secs(10);
        let received = 10 * SAMPLE_RATE as u64;
        let decoded = 3 * SAMPLE_RATE as u64 - 28 * 512;
        assert!(!preview_current(now, 7000, decoded));
        assert!(preview_current(now, 0, received));
        assert!(!preview_current(
            now + Duration::from_millis(801),
            0,
            received
        ));
    }

    #[test]
    fn captions_prefer_pauses_and_do_not_leave_orphan_words() {
        let words: Vec<Word> =
            "I will send you a message once our train finally arrives at the next station."
                .split_whitespace()
                .enumerate()
                .map(|(i, text)| {
                    let start = i as f32 * 0.25 + if i >= 6 { 0.5 } else { 0. };
                    Word {
                        text: text.into(),
                        start,
                        end: start + 0.25,
                        join: false,
                    }
                })
                .collect();
        let cues = Phrases::new(1, None).break_lines(&words, 6000);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].original, "I will send you a message");
        assert_eq!(
            cues[1].original,
            "once our train finally arrives at the next station."
        );
        assert!(cues[0].end < cues[1].start);
        assert!(cues.iter().all(|cue| cue.track == 1));
    }

    #[test]
    fn quoted_endings_and_joined_tokens_survive_line_breaks() {
        assert!(sentence_end("да!»"));
        let mut words: Vec<Word> = (0..29)
            .map(|i| Word {
                text: "слово".to_string(),
                start: i as f32 * 0.35,
                end: (i + 1) as f32 * 0.35,
                join: false,
            })
            .collect();
        words[14].join = true;
        words[14].text = "-то".into();
        let cues = Phrases::new(0, None).break_lines(&words, u64::MAX);
        assert!(cues.iter().any(|c| c.original.contains("слово-то")));
        assert!(cues.iter().all(|c| c.original.chars().count() <= 84));
        let mut original = String::new();
        append(&mut original, &words);
        assert_eq!(
            cues.iter()
                .map(|c| c.original.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            original
        );
    }

    #[test]
    fn file_cue_ignores_leading_and_trailing_padding() {
        let word = Word {
            text: "ok".into(),
            join: false,
            start: 0.19,
            end: 1.24,
        };
        assert_eq!(interval(&word, &word, 0, 1001, PRIME_MS), (0, 1001));
        assert_eq!(interval(&word, &word, 950, 1001, PRIME_MS), (950, 1001));
        assert_eq!(interval(&word, &word, 0, u64::MAX, PRIME_MS), (0, 1040));
        assert_eq!(interval(&word, &word, 0, u64::MAX, 80).1, 1160);
    }
}
