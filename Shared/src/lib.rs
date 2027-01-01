//! Streaming speech and transcript rules shared by the two desktop clients.
#[cfg(feature = "c-api")]
mod ffi;
pub mod language;
mod level;
pub mod messages;
pub mod studio;
pub mod translation;
mod weights;

use std::time::Instant;
use tinyasr::{Event, Options, Session, Word};
pub use tinyasr::{Files, Models, SAMPLE_RATE};

pub const LANGUAGES: [&str; 2] = ["ru", "en"];
const PRIME_MS: u64 = 200;
const PRIMING: &[f32] = &[0.; SAMPLE_RATE as usize * PRIME_MS as usize / 1000];

pub struct Decoder<'a> {
    session: Session<'a>,
    level: level::Level<'a>,
    transcript: Transcript,
}

impl<'a> Decoder<'a> {
    pub fn new(models: &'a Models, language: &str) -> Result<Self, String> {
        Self::with_priming(models, language, true)
    }

    fn with_priming(models: &'a Models, language: &str, prime: bool) -> Result<Self, String> {
        if !LANGUAGES.contains(&language) {
            return Err("Unsupported dictation language".into());
        }
        let start = Instant::now();
        let options = Options {
            clock: Some(Box::new(move || start.elapsed().as_secs_f64())),
            ..Default::default()
        };
        let mut session = Session::new(models, language, options)?;
        // Use 200 ms of leading silence on both platforms. Never pre-record.
        if prime {
            session.push(PRIMING);
        }
        Ok(Self {
            session,
            level: level::Level::new(models),
            transcript: Transcript::default(),
        })
    }

    pub fn push(&mut self, pcm: &[f32]) -> Option<String> {
        let mut preview = None;
        let Ok(()) = self.level.push(pcm, |block| {
            if let Some(draft) = self.transcript.apply(self.session.push(block)) {
                preview = Some(draft);
            }
            Ok::<_, std::convert::Infallible>(())
        });
        preview
    }

    // Auto has already conditioned the samples before language selection.
    fn push_ready(&mut self, pcm: &[f32]) -> Option<String> {
        self.transcript.apply(self.session.push(pcm))
    }

    pub fn finish(mut self) -> String {
        let tail = self.level.finish();
        if !tail.is_empty() {
            self.push_ready(&tail);
        }
        self.transcript.apply(self.session.finish());
        self.transcript.committed
    }
}

#[derive(Default)]
struct Transcript {
    committed: String,
    last: Option<Word>,
}

// Never send terminal control characters, line breaks or tabs to an editor.
fn append(text: &mut String, words: &[Word]) {
    for word in words {
        let mut join = word.join;
        for part in word
            .text
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|s| !s.is_empty())
        {
            if !text.is_empty()
                && !join
                && !part.starts_with(['.', ',', '?', '!', ':', ';', '…', '%', ')', ']', '}', '»'])
                && !text.ends_with(['«', '(', '[', '{'])
            {
                text.push(' ');
            }
            text.push_str(part);
            join = false;
        }
    }
}

impl Transcript {
    fn apply(&mut self, events: Vec<Event>) -> Option<String> {
        let mut draft = None;
        for event in events {
            match event {
                Event::Replace(words) => {
                    *self = Self::default();
                    append(&mut self.committed, &words);
                    self.last = words.last().cloned();
                }
                Event::Commit(words) => {
                    // Only suppress an identical *timed* word on a segment boundary.
                    let skip =
                        usize::from(self.last.is_some() && self.last.as_ref() == words.first());
                    append(&mut self.committed, &words[skip..]);
                    if let Some(word) = words.last() {
                        self.last = Some(word.clone());
                    }
                }
                Event::Partial {
                    open,
                    tail: streaming,
                } => {
                    let mut tail = suffix(&self.committed, 300).to_owned();
                    append(&mut tail, &open);
                    append(&mut tail, &streaming);
                    draft = Some(suffix(&tail, 300).to_owned());
                    continue;
                }
                Event::Eou { .. } => continue,
            }
            draft = Some(suffix(&self.committed, 300).to_owned());
        }
        draft
    }
}

pub fn suffix(text: &str, limit: usize) -> &str {
    match text.char_indices().rev().nth(limit) {
        Some((i, c)) => &text[i + c.len_utf8()..],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, start: f32) -> Word {
        Word {
            text: text.into(),
            start,
            end: start + 0.2,
            join: false,
        }
    }

    #[test]
    fn preview_is_replaced_and_never_committed_implicitly() {
        let mut t = Transcript::default();
        let partial = |text| Event::Partial {
            open: vec![word("Раз", 0.0)],
            tail: vec![word(text, 0.5)],
        };
        assert_eq!(t.apply(vec![partial("два")]).unwrap(), "Раз два");
        assert_eq!(t.apply(vec![partial("три")]).unwrap(), "Раз три");
        assert!(t.committed.is_empty());
        t.apply(vec![Event::Commit(vec![word("Четыре", 0.5)])]);
        assert_eq!(t.committed, "Четыре");
        t.apply(vec![Event::Replace(vec![word("Пять.", 0.0)])]);
        assert_eq!(t.committed, "Пять.");
    }

    #[test]
    fn an_empty_partial_retracts_only_uncommitted_words() {
        let mut transcript = Transcript::default();
        let empty = || Event::Partial {
            open: vec![],
            tail: vec![],
        };
        assert_eq!(
            transcript
                .apply(vec![Event::Partial {
                    open: vec![],
                    tail: vec![word("Yes", 0.)],
                }])
                .as_deref(),
            Some("Yes")
        );
        assert!(transcript.apply(vec![]).is_none());
        assert_eq!(transcript.apply(vec![empty()]).as_deref(), Some(""));
        transcript.apply(vec![Event::Commit(vec![word("Да.", 1.)])]);
        assert_eq!(transcript.apply(vec![empty()]).as_deref(), Some("Да."));
    }

    #[test]
    fn partial_after_a_pause_keeps_the_committed_prefix() {
        let mut t = Transcript::default();
        let draft = t.apply(vec![
            Event::Commit(vec![word("На", 0.), word("днях", 1.)]),
            Event::Eou { at: 2., p: 0.95 },
            Event::Partial {
                open: vec![],
                tail: vec![word("да", 3.)],
            },
        ]);
        assert_eq!(draft.as_deref(), Some("На днях да"));
        assert_eq!(t.committed, "На днях");
        t.apply(vec![Event::Commit(vec![
            word("днях", 1.),
            word("да", 3.),
            word("да", 4.),
            word("!", 5.),
        ])]);
        assert_eq!(t.committed, "На днях да да!");
        let mut joined = word("Book", 3.);
        joined.join = true;
        t.apply(vec![Event::Replace(vec![
            word(" На  днях ", 0.),
            word(".", 1.),
            word("Mac", 2.),
            joined,
        ])]);
        assert_eq!(t.committed, "На днях. MacBook");
    }

    #[test]
    fn preserves_spoken_repetitions_not_duplicate_boundaries() {
        let mut t = Transcript::default();
        t.apply(vec![
            Event::Commit(vec![word("да", 0.)]),
            Event::Commit(vec![word("да", 0.), word("да", 0.3), word("!", 0.6)]),
            Event::Commit(vec![]),
        ]);
        assert_eq!(t.committed, "да да!");
    }

    #[test]
    fn single_line_input_with_punctuation_and_join() {
        let mut line = String::new();
        let mut joined = word("ся", 0.);
        joined.join = true;
        append(
            &mut line,
            &[
                word("\r\n«", 0.),
                word("Увидим", 0.),
                joined,
                word("»", 0.),
                word("!\u{1b}\n\tЗавтра\u{0}\u{2028}утром", 0.),
            ],
        );
        assert_eq!(line, "«Увидимся»! Завтра утром");
    }

    #[test]
    fn limits_only_the_preview_on_unicode_boundaries() {
        let mut t = Transcript::default();
        let long = "А🦀".repeat(400);
        let preview = t.apply(vec![Event::Commit(vec![word(&long, 0.)])]).unwrap();
        assert_eq!(preview, "А🦀".repeat(150));
        assert_eq!(t.committed, long);
    }
}
