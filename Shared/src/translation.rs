//! Offline RU ↔ EN using the original compressed Firefox model attachments.
//! No discovery or network features are linked into the translation engine.
mod context;
mod literal;
pub(crate) use literal::ranges as literal_ranges;

use crate::weights::{Bytes, Weights, verified_file};
use fxtranslate::engine::Engine;
use ruzstd::decoding::StreamingDecoder;
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, sync::Arc};

const MANIFEST: &str = include_str!("../../Resources/Translations.lock");
const CORRUPT: &str = "Проверь целостность файлов перевода";
const MISSING: &str = "Не найдены модели перевода. Распакуй приложение целиком.";

pub struct Translator(Arc<Engine>);
static RU_EN: Weights<Engine> = Weights::new();
static EN_RU: Weights<Engine> = Weights::new();

struct Archive {
    bytes: Bytes,
    plain: &'static str,
    size: u64,
}

/// Hint for the text box only. Never override the selected speech language.
/// Count a bounded sample, capping long names and ignoring link addresses.
/// A close split is left to the visible, manually selectable direction.
pub fn text_language(value: &str) -> Option<&'static str> {
    let value = &value[..value.floor_char_boundary(value.len().min(4096))];
    let (mut ru, mut en) = (0, 0);
    let mut cursor = 0;
    let prose = literal_ranges(value)
        .chain(std::iter::once(value.len()..value.len()))
        .map(|span| {
            let part = &value[cursor..span.start];
            cursor = span.end;
            part
        });
    for token in prose.flat_map(str::split_whitespace) {
        let (mut cyrillic, mut latin) = (0, 0);
        for c in token.chars() {
            match c {
                'А'..='я' | 'ё' | 'Ё' => cyrillic += 1,
                'a'..='z' | 'A'..='Z' => latin += 1,
                _ => {}
            }
        }
        ru += cyrillic.min(6);
        en += latin.min(6);
    }
    if ru > 0 && ru >= 2 * en {
        Some("ru")
    } else if en > 0 && en >= 2 * ru {
        Some("en")
    } else {
        None
    }
}

fn weighted_file(root: &Path, name: &str, retain: bool) -> Result<Archive, &'static str> {
    let mut row = MANIFEST
        .lines()
        .map(|s| s.split_ascii_whitespace())
        .find(|r| r.clone().next() == Some(name))
        .ok_or(MISSING)?;
    let compressed = row.nth(1).ok_or(CORRUPT)?;
    let plain = row.next().ok_or(CORRUPT)?;
    let size = row
        .next()
        .ok_or(CORRUPT)?
        .parse::<u64>()
        .map_err(|_| CORRUPT)?;
    let bytes = verified_file(
        &root.join(format!("{name}.zst")),
        compressed,
        retain,
        MISSING,
        CORRUPT,
    )?;
    Ok(Archive { bytes, plain, size })
}

impl Archive {
    fn unpack(self) -> Result<Vec<u8>, &'static str> {
        let Archive { bytes, plain, size } = self;
        let mut out = Vec::with_capacity(size as usize);
        StreamingDecoder::new(bytes.as_slice())
            .map_err(|_| CORRUPT)?
            .take(size + 1)
            .read_to_end(&mut out)
            .map_err(|_| CORRUPT)?;
        if out.len() as u64 != size || format!("{:x}", Sha256::digest(&out)) != plain {
            return Err(CORRUPT);
        }
        Ok(out)
    }
}

impl Translator {
    pub fn load(root: &Path, source: &str) -> Result<Self, &'static str> {
        let (pair, weights) = match source {
            "ru" => ("ruen", &RU_EN),
            "en" => ("enru", &EN_RU),
            _ => return Err("Выбери русский или английский язык"),
        };
        // Every archive is digest-checked on every request. Decompression
        // and int8 weight packing are done only once while the pair is warm.
        weights
            .get(
                |retain| {
                    let read = |name: &str| weighted_file(root, name, retain);
                    Ok((
                        read(&format!("model.{pair}.intgemm.alphas.bin"))?,
                        read(&format!("vocab.{pair}.spm"))?,
                        read(&format!("lex.50.50.{pair}.s2t.bin"))?,
                    ))
                },
                |(model, vocab, lex)| {
                    let model = model.unpack()?;
                    let vocab = vocab.unpack()?;
                    let engine = Engine::from_bytes(&model, &vocab, &vocab).map_err(|_| CORRUPT)?;
                    drop(model);
                    Ok(engine.with_shortlist_bytes(&lex.unpack()?))
                },
            )
            .map(Self)
    }

    pub fn translate(&self, source: &str) -> String {
        if source.trim().is_empty() {
            return String::new();
        }
        literal::detokenize(self.0.translate_long(source.trim()), source)
    }

    pub(crate) fn translate_document(&self, source: &str) -> String {
        literal::translate(source, |sentence| self.translate(sentence))
    }
}

pub fn verify(root: &Path) -> Result<(), &'static str> {
    for (lang, text, needle) in [
        ("ru", "Сегодня хорошая погода.", "weather"),
        ("en", "The weather is nice today.", "погод"),
    ] {
        let result = Translator::load(root, lang)?.translate(text);
        if !result.to_lowercase().contains(needle) {
            return Err(CORRUPT);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn plain_text_direction_ignores_addresses_and_leaves_ambiguous_input_alone() {
        for text in [
            "Ёжик",
            "Сегодня хорошая погода.",
            "Привет из Windows, как дела?",
            "Привет https://example.org/path/to/resource",
            "тест test@example.org",
            "Запусти \x60cargo test --release --offline\x60",
            "Открой /Users/test/Documents/file.txt",
        ] {
            assert_eq!(text_language(text), Some("ru"));
        }
        for text in ["The weather is nice today.", "Good morning, Анна!", "OK"] {
            assert_eq!(text_language(text), Some("en"));
        }
        for text in ["", "2026-12-30 🎤", "Hello, привет!", "https://example.org"] {
            assert_eq!(text_language(text), None);
        }
        assert_eq!(text_language(&"  Ёж".repeat(3000)), Some("ru"));
    }

    #[test]
    #[ignore = "requires the pinned translation files"]
    fn typed_technical_values_survive_translation_in_both_directions() {
        let root = std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new("../Vendor/Models").to_owned());
        for (language, phrase) in [("ru", "Открой"), ("en", "Open")] {
            let model = Translator::load(&root, language).unwrap();
            for literal in [
                "https://example.org/test/ru?q=1&b=2",
                "hello+test@example.org",
                "@studio_test",
                "0.5.0-preview.1",
                "\x60cargo test --locked\x60",
                r"C:\Audio\example.wav",
            ] {
                let source = format!("{phrase} {literal}.");
                let result = model.translate_document(&source);
                assert_eq!(result.matches(literal).count(), 1, "{result}");
                assert!(!result.contains("<0x") && !result.contains("941807"));
            }
        }
    }

    #[test]
    fn only_known_models_are_read() {
        let missing = Path::new("not-a-model-directory");
        assert!(Translator::load(missing, "de").is_err());
        assert!(weighted_file(missing, "unknown", true).is_err());
        assert!(Translator::load(missing, "en").is_err());
    }

    #[test]
    fn corrupt_archive_is_never_passed_to_the_decoder() {
        let folder =
            std::env::temp_dir().join(format!("dicktator-translation-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("model.ruen.intgemm.alphas.bin.zst");
        fs::write(&file, b"broken").unwrap();
        assert_eq!(Translator::load(&folder, "ru").err(), Some(CORRUPT));
        fs::remove_file(file).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned translation files from the build scripts"]
    fn both_directions_run_offline() {
        let root = std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
            .unwrap_or_else(|| "../Vendor/Models".into());
        let root = Path::new(&root);
        verify(root).unwrap();
        let first = Translator::load(root, "en").unwrap();
        let next = Translator::load(root, "en").unwrap();
        assert!(Arc::ptr_eq(&first.0, &next.0));
        let other = Translator::load(root, "ru").unwrap();
        assert!(!Arc::ptr_eq(&first.0, &other.0));
        assert!(Translator::load(Path::new("missing"), "en").is_err());
    }
}
