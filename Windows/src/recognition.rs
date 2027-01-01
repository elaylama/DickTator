use crate::interface::tr;
pub use dicktator_core::suffix;
use dicktator_core::{
    Decoder, LANGUAGES, Models,
    language::{AutoDecoder, DetectorModel, Dictation},
    studio::{AUTO, Assets, SpeechModel},
};
use std::{path::PathBuf, sync::Arc};

const LID: &[u8] = include_bytes!("../../.build/Models/tinylid.bin");
const ASR: &[u8] = include_bytes!("../../.build/Models/en-ru-uk.tzf");
const VAD: &[u8] = include_bytes!("../../.build/Models/silero_vad.onnx");

// Preserve existing numeric indices for explicit speech and text controls.
pub const SPEECH_LANGUAGES: [&str; 3] = [LANGUAGES[0], LANGUAGES[1], AUTO];
#[cfg(windows)]
pub const AUTO_INDEX: usize = 2;

#[cfg(windows)]
pub fn speech_index(saved: Option<&str>) -> usize {
    SPEECH_LANGUAGES
        .iter()
        .position(|&language| Some(language) == saved)
        .unwrap_or(AUTO_INDEX)
}

#[cfg(windows)]
pub fn speech_label(index: usize) -> &'static str {
    match index {
        0 => "RU",
        1 => "EN",
        _ => tr("Авто", "Auto"),
    }
}

pub fn dictation<'a>(models: &'a Models, language: &str) -> Result<Dictation<'a>, &'static str> {
    if language == AUTO {
        let detector = DetectorModel::Embedded(LID).load().map_err(|_| {
            tr(
                "Не удалось открыть TinyLID. Выбери RU или EN.",
                "Unable to load TinyLID. Select RU or EN.",
            )
        })?;
        AutoDecoder::new(models, detector, tr("ru", "en")).map(Dictation::Auto)
    } else {
        Decoder::new(models, language)
            .map(Dictation::Manual)
            .map_err(|_| {
                tr(
                    "Не удалось начать распознавание",
                    "Unable to start speech recognition",
                )
            })
    }
}

pub fn assets() -> Result<Assets, &'static str> {
    let executable = std::env::current_exe().map_err(|_| {
        tr(
            "Не удалось определить путь программы",
            "Unable to locate the application",
        )
    })?;
    let root = executable.parent().ok_or(tr(
        "Не удалось найти папку программы",
        "Unable to find the application folder",
    ))?;
    Ok(Assets {
        speech: SpeechModel::Embedded {
            asr: ASR,
            vad: VAD,
            lid: LID,
        },
        translations: PathBuf::from(root).join("Translations"),
    })
}

pub fn load() -> Result<Arc<Models>, &'static str> {
    SpeechModel::Embedded {
        asr: ASR,
        vad: VAD,
        lid: LID,
    }
    .load()
}

pub fn self_test() -> Result<(), String> {
    let models = load()?;
    for language in SPEECH_LANGUAGES {
        let mut decoder = dictation(&models, language)?;
        for _ in 0..20 {
            decoder.try_push(&[0.0; 800])?;
        }
        if !decoder.try_finish()?.0.is_empty() {
            return Err(format!("Unexpected transcript for silence ({language})"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_models_accept_both_languages_and_ignore_silence() {
        self_test().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn keep_manual_speech_choices_and_start_fresh_profiles_in_auto() {
        for (i, language) in SPEECH_LANGUAGES.iter().enumerate() {
            assert_eq!(speech_index(Some(language)), i);
        }
        for saved in [None, Some(""), Some("fr")] {
            assert_eq!(speech_index(saved), AUTO_INDEX);
        }
    }

    #[test]
    #[ignore = "provide synthetic 16 kHz mono signed 16-bit little-endian ru.pcm and en.pcm"]
    fn synthetic_speech() {
        let models = load().unwrap();
        let dir = std::path::PathBuf::from(std::env::var_os("DICKTATOR_TEST_AUDIO").unwrap());
        for (lang, expected) in [("ru", "привет"), ("en", "hello")] {
            let pcm = std::fs::read(dir.join(format!("{lang}.pcm"))).unwrap();
            let mut decoder = Decoder::new(&models, lang).unwrap();
            let mut preview = false;
            for bytes in pcm.chunks(1600) {
                let samples: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|v| i16::from_le_bytes(*v) as f32 / 32768.0)
                    .collect();
                preview |= decoder.push(&samples).is_some_and(|t| !t.is_empty());
            }
            let text = decoder.finish();
            assert!(preview, "{lang} preview");
            assert!(
                text.to_lowercase().contains(expected),
                "unexpected {lang} transcript: {text}"
            );
        }
    }
}
