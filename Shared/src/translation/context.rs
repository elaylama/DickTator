//! Match a sentence translation to short subtitle cues. Translating an
//! arbitrary line break independently loses information on the other side
//! of the break (negation, number, case, verb tense).
use super::Translator;
use fxtranslate::{engine::Aligned, segment::MAX_SOURCE_TOKENS};

impl Translator {
    /// Only join fragments from the same sentence and speaker. Fall back to
    /// separate translation if the model cannot align all of them safely.
    pub(crate) fn sentence(&self, parts: &[&str]) -> Option<Vec<String>> {
        if !(2..=6).contains(&parts.len()) {
            return None;
        }
        let source = parts.join(" ");
        let mut tokens = self.0.src_ids(&source);
        tokens.pop()?; // EOS
        if tokens.len() > MAX_SOURCE_TOKENS {
            return None;
        }
        // Tokenize with the model's own normalization. Only accept an exact
        // match, never slice an input string by a normalized UTF-16 offset.
        let mut ranges = Vec::with_capacity(parts.len());
        let mut start = 0;
        for part in parts {
            let mut ids = self.0.src_ids(part);
            ids.pop()?;
            let end = start + ids.len();
            if ids.is_empty() || tokens.get(start..end)? != ids {
                return None;
            }
            ranges.push(start..end);
            start = end;
        }
        if start != tokens.len() {
            return None;
        }
        // Keep offsets in the model's original representation until the
        // alignment has been applied. Decoding may shorten a byte sequence.
        let lines = divide(self.0.translate_aligned(&source), &ranges)?;
        Some(
            lines
                .into_iter()
                .map(|s| super::literal::detokenize(s, &source))
                .collect(),
        )
    }
}

fn divide(sentence: Aligned, ranges: &[std::ops::Range<usize>]) -> Option<Vec<String>> {
    // A model token may start on the space before a word, or share its span
    // with a byte-fallback token. Never break a word or a Unicode scalar.
    let text = &sentence.target_text;
    let mut starts = Vec::new();
    let mut boundary = true;
    let mut utf16 = 0;
    for (byte, c) in text.char_indices() {
        if boundary && !c.is_whitespace() {
            starts.push((byte, utf16));
        }
        boundary = c.is_whitespace();
        utf16 += c.len_utf16();
    }
    if starts.len() < ranges.len() || starts.len() > 256 {
        return None;
    }

    let mut scores = vec![vec![0.0; starts.len()]; ranges.len()];
    for (token, row) in sentence.target_tokens.iter().zip(sentence.alignments) {
        if token.end <= token.begin {
            continue;
        }
        let word = starts
            .partition_point(|&(_, offset)| offset < token.end)
            .saturating_sub(1);
        for (group, source) in ranges.iter().enumerate() {
            scores[group][word] += row.get(source.clone())?.iter().sum::<f32>();
        }
    }
    // Give each whole word equal weight regardless of how many subword
    // tokens it required, excluding the attention paid to EOS.
    for word in 0..starts.len() {
        let total: f32 = scores.iter().map(|row| row[word]).sum();
        if total > 0. {
            for row in &mut scores {
                row[word] /= total;
            }
        }
    }
    let cuts = partition(&scores)?;
    starts.push((text.len(), utf16));
    cuts.windows(2)
        .map(|span| {
            let part = text.get(starts[span[0]].0..starts[span[1]].0)?.trim();
            part.chars()
                .any(char::is_alphanumeric)
                .then(|| part.to_owned())
        })
        .collect()
}

// Find the most likely monotone partition into nonempty spans. Word order
// within one span is unrestricted. Every word is emitted exactly once.
fn partition(scores: &[Vec<f32>]) -> Option<Vec<usize>> {
    let words = scores.first()?.len();
    if scores.len() > words {
        return None;
    }
    let mut previous = vec![f32::NEG_INFINITY; words + 1];
    previous[0] = 0.;
    let mut origin = Vec::with_capacity(scores.len());
    for row in scores {
        let mut chosen = vec![0; words + 1];
        let mut current = vec![f32::NEG_INFINITY; words + 1];
        let mut best = (f32::NEG_INFINITY, 0);
        for (word, &weight) in row.iter().enumerate() {
            if previous[word] > best.0 {
                best = (previous[word], word);
            }
            best.0 += weight;
            current[word + 1] = best.0;
            chosen[word + 1] = best.1;
        }
        previous = current;
        origin.push(chosen);
    }
    let mut cuts = vec![words];
    let mut end = words;
    for (row, back) in scores.iter().zip(origin).rev() {
        let start = back[end];
        // A cut without any support from its source would be a guess.
        if start >= end || !row[start..end].iter().any(|&score| score >= 0.5) {
            return None;
        }
        cuts.push(start);
        end = start;
    }
    cuts.reverse();
    Some(cuts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotone_cut_handles_reordered_tokens_and_rejects_empty_groups() {
        let rows = [
            vec![0.9, 0.6, 0.3, 0.1, 0.0, 0.0],
            vec![0.1, 0.4, 0.7, 0.3, 0.8, 0.0],
            vec![0.0, 0.0, 0.0, 0.6, 0.2, 1.0],
        ];
        assert_eq!(partition(&rows), Some(vec![0, 2, 5, 6]));
        assert!(partition(&[vec![1.], vec![0.]]).is_none());
        assert!(partition(&[vec![1., 1.], vec![0., 0.]]).is_none());
    }

    #[test]
    #[ignore = "requires the pinned translation files"]
    fn consecutive_cues_reassemble_the_same_complete_sentence_in_both_languages() {
        let root = std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
            .unwrap_or_else(|| "../Vendor/Models".into());
        for (language, parts) in [
            (
                "en",
                [
                    "I will send you a message",
                    "when the train arrives at the station.",
                ],
            ),
            (
                "ru",
                [
                    "Если завтра будет хорошая погода,",
                    "мы пойдём гулять в парк.",
                ],
            ),
        ] {
            let translator = Translator::load(std::path::Path::new(&root), language).unwrap();
            let cues = translator.sentence(&parts).expect(language);
            assert_eq!(cues.len(), 2);
            assert_eq!(cues.join(" "), translator.translate(&parts.join(" ")));
            assert!(
                translator
                    .sentence(&[&"example ".repeat(256), "word"])
                    .is_none()
            );
        }
    }
}
