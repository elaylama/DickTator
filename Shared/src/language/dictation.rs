use super::{LanguageModel, Result, SpeechChunk, StreamingDetector};
use crate::{Decoder, LANGUAGES, Models, studio::MODEL, suffix};
use std::sync::Arc;

/// Both desktop clients use this selection. Explicit language sessions
/// go straight to their existing decoder without loading a detector.
pub enum Dictation<'a> {
    Manual(Decoder<'a>),
    Auto(AutoDecoder<'a>),
}

impl Dictation<'_> {
    pub fn active_language(&self) -> Option<&'static str> {
        match self {
            Self::Manual(decoder) => LANGUAGES.into_iter().find(|&s| s == decoder.session.lang()),
            Self::Auto(decoder) => decoder.active_language(),
        }
    }

    pub fn try_push(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        match self {
            Self::Manual(decoder) => Ok(decoder.push(pcm)),
            Self::Auto(decoder) => decoder.try_push(pcm),
        }
    }

    pub fn try_finish(self) -> Result<(String, Option<&'static str>)> {
        match self {
            Self::Auto(decoder) => decoder.try_finish(),
            Self::Manual(decoder) => {
                let language = LANGUAGES.into_iter().find(|&s| s == decoder.session.lang());
                Ok((decoder.finish(), language))
            }
        }
    }
}

/// Automatic dictation uses the same decoder as an explicit language. Only
/// completed segments are joined here. Partial words stay replaceable.
pub struct AutoDecoder<'a> {
    // Keep manual sessions small when both modes share one opaque handle.
    detector: Box<StreamingDetector<'a>>,
    level: crate::level::Level<'a>,
    text: Segments<'a>,
}

impl<'a> AutoDecoder<'a> {
    pub fn new(models: &'a Models, lid: Arc<LanguageModel>, fallback: &str) -> Result<Self> {
        Self::with_priming(models, lid, fallback, true)
    }

    pub(crate) fn with_priming(
        models: &'a Models,
        lid: Arc<LanguageModel>,
        fallback: &str,
        prime: bool,
    ) -> Result<Self> {
        Ok(Self {
            detector: Box::new(StreamingDetector::new(models, lid, fallback)?),
            level: crate::level::Level::new(models),
            text: Segments {
                models,
                prime,
                decoder: None,
                committed: String::new(),
                hint: None,
            },
        })
    }

    pub fn active_language(&self) -> Option<&'static str> {
        self.text.hint.or(self.detector.active_language())
    }

    pub fn push(&mut self, pcm: &[f32]) -> Option<String> {
        // new() has checked both possible recognition languages. push takes
        // &mut self, and finish consumes self, so this stream is always open.
        self.try_push(pcm).expect("validated dictation languages")
    }

    pub fn try_push(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        let mut preview = None;
        self.level.push_with_replies(pcm, |block, reply| {
            self.detector.push_with_reply(block, reply, |chunk| {
                if let Some(draft) = self.text.push(chunk)? {
                    preview = Some(draft);
                }
                Ok(())
            })
        })?;
        Ok(preview)
    }

    pub fn finish(self) -> String {
        self.try_finish().expect("validated dictation languages").0
    }

    /// The final, short utterance may decide the language only at stop.
    pub fn try_finish(mut self) -> Result<(String, Option<&'static str>)> {
        let (tail, reply) = self.level.finish_with_reply();
        if !tail.is_empty() {
            self.detector
                .push_with_reply(&tail, reply, |chunk| self.text.push(chunk).map(drop))?;
        }
        self.detector
            .finish(|chunk| self.text.push(chunk).map(drop))?;
        self.text.commit();
        let language = self.active_language();
        Ok((self.text.committed, language))
    }
}

struct Segments<'a> {
    models: &'a Models,
    prime: bool,
    decoder: Option<Decoder<'a>>,
    committed: String,
    hint: Option<&'static str>,
}

// Only the most recent phrase is relevant to the dictation badge.
// This never changes the decoder input or modifies the user's words.
fn latest_language(text: &str) -> Option<&'static str> {
    let last = text
        .rsplit(['.', '!', '?', '…'])
        .find(|s| !s.trim().is_empty())?;
    super::phrase_language([last]).map(|lang| lang.code())
}

impl Segments<'_> {
    fn commit(&mut self) {
        if let Some(decoder) = self.decoder.take() {
            let result = decoder.finish();
            self.hint = latest_language(&result);
            join(&mut self.committed, &result);
        }
    }

    fn push(&mut self, chunk: SpeechChunk<'_>) -> Result<Option<String>> {
        let changed = self
            .decoder
            .as_ref()
            .is_some_and(|d| chunk.restart || d.session.lang() != chunk.language);
        if changed {
            self.commit();
            self.hint = None;
        }
        let decoder = match self.decoder.as_mut() {
            Some(decoder) => decoder,
            None => self.decoder.insert(
                Decoder::with_priming(self.models, chunk.language, self.prime)
                    .map_err(|_| MODEL)?,
            ),
        };
        let draft = decoder.push_ready(chunk.pcm);
        if let Some(text) = &draft {
            if text.is_empty() {
                self.hint = None;
            } else if let Some(language) = latest_language(text) {
                self.hint = Some(language);
            }
        }
        Ok(preview(&self.committed, draft, changed))
    }
}

// On a switch the old decoder may have withdrawn its only draft at finish.
// Publish the committed text even if the new decoder has nothing to show yet.
// With no switch, None means the visible draft should stay as it is.
fn preview(committed: &str, draft: Option<String>, changed: bool) -> Option<String> {
    if committed.is_empty() {
        return draft.or_else(|| changed.then(String::new));
    }
    if draft.is_none() && !changed {
        return None;
    }
    let mut text = suffix(committed, 300).to_owned();
    if let Some(draft) = draft {
        join(&mut text, &draft);
    }
    Some(suffix(&text, 300).to_owned())
}

fn join(prefix: &mut String, text: &str) {
    if !prefix.is_empty() && !text.is_empty() {
        prefix.push(' ');
    }
    prefix.push_str(text);
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_switch_retires_the_previous_draft_even_when_both_results_are_empty() {
        assert_eq!(preview("", None, false), None);
        assert_eq!(preview("", None, true).as_deref(), Some(""));
        assert_eq!(preview("Да.", None, false), None);
        assert_eq!(preview("Да.", None, true).as_deref(), Some("Да."));
        assert_eq!(
            preview("Да.", Some(String::new()), false).as_deref(),
            Some("Да.")
        );
        assert_eq!(
            preview("Да.", Some("Yes.".into()), true).as_deref(),
            Some("Да. Yes.")
        );
    }

    #[test]
    fn badge_uses_only_the_latest_phrase() {
        let both = "Какой сегодня день? Hello, how are you?";
        assert_eq!(latest_language(both), Some("en"));
        assert_eq!(
            latest_language("Hello, how are you? Какой сегодня день?"),
            Some("ru")
        );
        assert_eq!(latest_language("Hello, how are you? Да."), None);
        assert_eq!(latest_language(""), None);
    }
}
