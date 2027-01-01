//! A separate detector for each automatic source. Both the streaming decoder
//! and the file decoder see each sample exactly once. A change of language
//! or a return from a quiet reply closes only the current segment.
use super::super::{AUTO, SpokenLanguage};
use super::timing::VoiceTail;
use super::{Config, Control, Models, Phrases, Result, Translator};
use crate::language::{LanguageModel, SpeechChunk, StreamingDetector};
use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

/// One slot per direction, shared by every track of a session.
/// Initial silence, or a recording in one language, never loads the other model.
pub(super) struct Direction<'a> {
    directory: &'a Path,
    language: &'static str,
    translator: OnceLock<Result<Translator>>,
}

impl<'a> Direction<'a> {
    pub(super) fn new(directory: &'a Path, language: &'static str) -> Self {
        Self {
            directory,
            language,
            translator: OnceLock::new(),
        }
    }

    pub(super) fn model(&self) -> Result<&Translator> {
        self.translator
            .get_or_init(|| Translator::load(self.directory, self.language))
            .as_ref()
            .map_err(|e| *e)
    }
}

pub(super) trait Recognize<'a>: Sized {
    fn begin(models: &'a Models, language: &'static str, cues: Phrases<'a>) -> Result<Self>;
    fn feed(&mut self, control: &Control, pcm: &[f32]) -> Result<()>;
    fn preview(&mut self, _control: &Control, _received: u64) -> Result<()> {
        Ok(())
    }
    fn phrases(&self) -> &Phrases<'a>;
    fn end(self, control: &Control) -> Result<()>;
}

pub(super) struct Stream<'a, R> {
    level: crate::level::Level<'a>,
    detector: Option<StreamingDetector<'a>>,
    shown: Option<&'static str>,
    received: u64,
    part: Part<'a, R>,
}

struct Part<'a, R> {
    voice: VoiceTail,
    models: &'a Models,
    translations: &'a [Direction<'a>],
    index: usize,
    current: Option<(SpokenLanguage, R)>,
}

impl<'a, R: Recognize<'a>> Part<'a, R> {
    fn start(&mut self, language: SpokenLanguage, offset: Option<u64>) -> Result<()> {
        let translator = self
            .translations
            .iter()
            .find(|t| t.language == language.code());
        if offset.is_none()
            && let Some(direction) = translator
        {
            // Keep the early model checks for explicitly configured sources.
            direction.model()?;
        }
        let mut cues = Phrases::new(self.index, translator);
        if let Some(start) = offset {
            cues.language = Some(language);
            cues.alternate = self
                .translations
                .iter()
                .find(|t| t.language != language.code());
            cues.offset_ms = super::ms(start);
        }
        self.current = Some((language, R::begin(self.models, language.code(), cues)?));
        Ok(())
    }

    fn route(
        &mut self,
        control: &Control,
        detector: &mut StreamingDetector<'a>,
        pcm: &[f32],
        boundary: crate::level::Boundary,
    ) -> Result<()> {
        if let Some(reply) = detector.begin_level(boundary, |piece| self.feed(control, piece))? {
            // Close even a same-language reply before the returning voice
            // can affect its last audible stretch or its final words.
            self.end(control, Some(reply))?;
        }
        detector.push(pcm, |piece| self.feed(control, piece))
    }

    fn feed(&mut self, control: &Control, piece: SpeechChunk<'_>) -> Result<()> {
        let language = SpokenLanguage::from_code(piece.language)?;
        if piece.restart || !self.current.as_ref().is_some_and(|s| s.0 == language) {
            self.end(control, None)?;
            self.start(language, Some(piece.start_sample))?;
        }
        self.voice.observe(&piece);
        self.send(control, piece.pcm)
    }

    fn send(&mut self, control: &Control, pcm: &[f32]) -> Result<()> {
        let (_, decoder) = self.current.as_mut().ok_or(super::INFERENCE)?;
        decoder.feed(control, pcm)
    }

    fn end(&mut self, control: &Control, final_voice: Option<(u64, u64)>) -> Result<()> {
        if let Some((_, decoder)) = self.current.take() {
            let offset = decoder.phrases().offset_ms;
            decoder.end(control)?;
            let final_voice = final_voice.map(|(from, to)| (super::ms(from), super::ms(to)));
            std::mem::take(&mut self.voice).finish(control, self.index, offset, final_voice);
        }
        Ok(())
    }
}

impl<'a, R: Recognize<'a>> Stream<'a, R> {
    pub(super) fn new(
        config: &Config,
        index: usize,
        models: &'a Models,
        translations: &'a [Direction<'a>],
        detector_model: Option<&Arc<LanguageModel>>,
    ) -> Result<Self> {
        let language = &config.tracks[index].language;
        let mut part = Part {
            voice: VoiceTail::default(),
            models,
            translations,
            index,
            current: None,
        };
        let detector = if language == AUTO {
            let fallback = config.fallback_language.unwrap_or(SpokenLanguage::Russian);
            let lid = detector_model.ok_or(super::INFERENCE)?;
            Some(StreamingDetector::new(
                models,
                Arc::clone(lid),
                fallback.code(),
            )?)
        } else {
            part.start(SpokenLanguage::from_code(language)?, None)?;
            None
        };
        Ok(Self {
            level: crate::level::Level::new(models),
            detector,
            shown: None,
            received: 0,
            part,
        })
    }

    fn show(&mut self, control: &Control) -> Result<()> {
        let active = self
            .detector
            .as_ref()
            .and_then(StreamingDetector::active_language);
        if active != self.shown {
            self.shown = active;
            let language = active.map(SpokenLanguage::from_code).transpose()?;
            // The callback may already have committed and corrected a
            // whole phrase in the new decoder. There might be no later
            // words at end of stream to restore its displayed language.
            let indicated = self.part.current.as_ref().map_or(language, |(_, decoder)| {
                decoder.phrases().after_feed(language)
            });
            control.lock().view.meters[self.part.index].language = indicated;
        }
        Ok(())
    }

    pub(super) fn push(&mut self, control: &Control, pcm: &[f32]) -> Result<()> {
        if let Some(detector) = &mut self.detector {
            self.level.push_with_replies(pcm, |block, reply| {
                self.part.route(control, detector, block, reply)
            })?;
            self.show(control)?;
        } else {
            self.level
                .push(pcm, |block| self.part.send(control, block))?;
        }
        // The detector buffers audio even in steady speech. Count input
        // once per source, including silence and across decoder changes.
        self.received += pcm.len() as u64;
        if let Some((_, decoder)) = &mut self.part.current {
            decoder.preview(control, self.received)?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self, control: &Control) -> Result<()> {
        let (tail, reply) = self.level.finish_with_reply();
        if let Some(detector) = &mut self.detector {
            if !tail.is_empty() {
                self.part.route(control, detector, &tail, reply)?;
            }
            detector.finish(|piece| self.part.feed(control, piece))?;
            self.show(control)?;
        } else if !tail.is_empty() {
            self.part.send(control, &tail)?;
        }
        let final_voice = self
            .detector
            .as_ref()
            .and_then(StreamingDetector::final_reply_span);
        self.part.end(control, final_voice)
    }
}
