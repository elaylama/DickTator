//! Local Russian/English speech identification. The caller loads TinyLID only
//! for Auto. One immutable model can serve multiple independent audio streams.
mod dictation;
mod stream;

pub use dictation::{AutoDecoder, Dictation};
pub use stream::{SpeechChunk, StreamingDetector};
pub use tinyasr::lid::Model as LanguageModel;

use crate::{
    studio::{MODEL, pinned},
    weights::{Bytes, EmbeddedCheck, Weights, verified_file},
};
use std::{path::PathBuf, sync::Arc};

type Result<T> = std::result::Result<T, &'static str>;
const FILE: &str = "tinylid.bin";
static WEIGHTS: Weights<LanguageModel> = Weights::new();
static LID_BYTES: EmbeddedCheck = EmbeddedCheck::new();

#[derive(Clone)]
pub enum DetectorModel {
    Files(PathBuf),
    Embedded(&'static [u8]),
}

impl DetectorModel {
    pub fn load(self) -> Result<Arc<LanguageModel>> {
        let digest = pinned(FILE)?;
        let verify = |keep| match &self {
            Self::Files(root) => verified_file(&root.join(FILE), digest, keep, MODEL, MODEL),
            Self::Embedded(data) => {
                if !LID_BYTES.accepts(data, digest) {
                    return Err(MODEL);
                }
                Ok(Bytes::Borrowed(data))
            }
        };
        WEIGHTS.get(verify, |bytes| {
            LanguageModel::from_bytes(bytes.as_slice()).map_err(|_| MODEL)
        })
    }
}

/// TinyASR can correctly spell whole English sentences even when the
/// acoustic decision was Russian. Use this extra evidence only for Auto.
/// Require a single script, several words and some ordinary lower-case
/// prose. A product name, a link or a few initials are not enough.
pub(crate) fn phrase_language<'a>(
    pieces: impl IntoIterator<Item = &'a str>,
) -> Option<crate::studio::SpokenLanguage> {
    phrase_with_context(pieces, None)
}

/// TinyASR can commit the last word separately. A short continuation in
/// the same script may keep an existing correction. It cannot start one.
pub(crate) fn phrase_with_context<'a>(
    pieces: impl IntoIterator<Item = &'a str>,
    continuing: Option<crate::studio::SpokenLanguage>,
) -> Option<crate::studio::SpokenLanguage> {
    use crate::studio::SpokenLanguage::{English, Russian};
    let mut language = None;
    let (mut words, mut letters, mut prose) = (0, 0, false);
    for text in pieces {
        if crate::translation::literal_ranges(text).next().is_some() {
            return None;
        }
        for token in text.split_whitespace() {
            let mut count = 0;
            for ch in token.chars() {
                let script = match ch {
                    'a'..='z' | 'A'..='Z' => English,
                    'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' => Russian,
                    c if c.is_alphabetic() => return None,
                    _ => continue,
                };
                if language.is_some_and(|previous| previous != script) {
                    return None;
                }
                language = Some(script);
                prose |= count == 0 && ch.is_lowercase();
                count += 1;
            }
            letters += count;
            words += usize::from(count > 0);
        }
    }
    language.filter(|&lang| prose && ((words >= 3 && letters >= 12) || continuing == Some(lang)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_phrase_evidence_requires_consistent_prose() {
        use crate::studio::SpokenLanguage::{English, Russian};
        assert_eq!(phrase_language(["Hello, how are you?"]), Some(English));
        assert_eq!(
            phrase_language(["Сейчас идёт", "проверка связи."]),
            Some(Russian)
        );
        for text in [
            "Добрый вечер.",
            "A. B. C.",
            "I see it",
            "New York City",
            "123456789012",
            "Windows Studio Pro",
            "Проверяем новый Windows",
            "Как дела? Everything is fine.",
            "See the documentation at https://example.com",
            "This is München",
            "привет, hello",
        ] {
            assert_eq!(phrase_language([text]), None, "{text}");
        }
    }

    #[test]
    fn auto_rejects_missing_or_unverified_assets() {
        assert!(DetectorModel::Files("no-models".into()).load().is_err());
        assert!(DetectorModel::Embedded(b"bad TinyLID").load().is_err());
    }

    #[test]
    #[ignore = "requires the pinned speech and language models"]
    fn independent_streams_share_only_verified_weights() {
        let source = DetectorModel::Files("../.build/Models".into());
        let lid = source.clone().load().unwrap();
        assert!(Arc::ptr_eq(&lid, &source.load().unwrap()));
        auto_rejects_missing_or_unverified_assets();
        let models = crate::studio::SpeechModel::Files("../.build/Models".into())
            .load()
            .unwrap();
        assert!(StreamingDetector::new(&models, Arc::clone(&lid), "auto").is_err());

        // A partial frame, both sides of 512 and a large read all produce
        // exactly the input, including the sign bit of silent samples.
        let pcm: Vec<f32> = (0..96_017)
            .map(|i| if i % 13 == 0 { -0.0 } else { 0.0 })
            .collect();
        let mut streams = crate::LANGUAGES
            .map(|lang| StreamingDetector::new(&models, Arc::clone(&lid), lang).unwrap());
        let mut sent = [0; 2];
        let mut receive = |i: usize, chunk: SpeechChunk<'_>| {
            assert_eq!(chunk.language, crate::LANGUAGES[i]);
            assert_eq!(chunk.start_sample, sent[i] as u64);
            for &s in chunk.pcm {
                assert_eq!(s.to_bits(), pcm[sent[i]].to_bits());
                sent[i] += 1;
            }
            Ok(())
        };
        let mut remaining = pcm.as_slice();
        for size in [0, 1, 511, 513, 1600, 8191, 70_123, usize::MAX] {
            let (part, tail) = remaining.split_at(size.min(remaining.len()));
            for (i, stream) in streams.iter_mut().enumerate() {
                stream.push(part, |chunk| receive(i, chunk)).unwrap();
            }
            remaining = tail;
        }
        for (i, stream) in streams.iter_mut().enumerate() {
            stream.finish(|chunk| receive(i, chunk)).unwrap();
            assert_eq!(stream.active_language(), None);
            stream.finish(|_| panic!("double flush")).unwrap();
            assert!(stream.push(&[0.], |_| panic!("closed stream")).is_err());
        }
        assert_eq!(sent, [pcm.len(); 2]);

        let mut cancelled = StreamingDetector::new(&models, lid, "en").unwrap();
        assert_eq!(cancelled.push(&pcm, |_| Err("stop")), Err("stop"));
        cancelled.finish(|_| panic!("cancelled stream")).unwrap();
    }
}
