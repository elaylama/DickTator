//! Import timing and speech from SubRip and WebVTT as a plain transcript.
//! The original file is never rewritten. Presentation settings belong to
//! the source file and are not executed, fetched, or forwarded to the model.
use super::{Control, Cue, Result, STOPPED, document, revision};
use crate::translation::Translator;
use std::{borrow::Cow, fs::File, io::Read, path::Path};

const FORMAT: &str = "Проверь таймкоды и разделение реплик в SRT или WebVTT.";
const ENCODING: &str = "Сохрани субтитры в UTF-8 и повтори попытку.";
const LARGE: &str = "Раздели субтитры на части до 8 МБ и 50 000 реплик.";
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CUES: usize = 50_000;

pub fn is_subtitle(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("srt") || s.eq_ignore_ascii_case("vtt"))
}

fn timestamp(value: &str) -> Result<u64> {
    fn number(value: &str, width: usize) -> Result<u64> {
        if value.len() != width || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(FORMAT);
        }
        value.parse().map_err(|_| FORMAT)
    }
    let (main, fraction) = value.rsplit_once([',', '.']).ok_or(FORMAT)?;
    let mut digits = main.rsplit(':');
    let sec = number(digits.next().ok_or(FORMAT)?, 2)?;
    let min = number(digits.next().ok_or(FORMAT)?, 2)?;
    let hours = match digits.next() {
        Some(s) if (1..=6).contains(&s.len()) => number(s, s.len())?,
        Some(_) => return Err(FORMAT),
        None => 0,
    };
    if digits.next().is_some() || sec >= 60 || min >= 60 {
        return Err(FORMAT);
    }
    Ok(((hours * 60 + min) * 60 + sec) * 1000 + number(fraction, 3)?)
}

fn timing(line: &str) -> Result<(u64, u64)> {
    let (start, tail) = line.split_once("-->").ok_or(FORMAT)?;
    if tail.contains("-->") {
        return Err(FORMAT);
    }
    let start = timestamp(start.trim())?;
    let end = timestamp(tail.split_ascii_whitespace().next().ok_or(FORMAT)?)?;
    if end <= start {
        return Err(FORMAT);
    }
    Ok((start, end))
}

// Drop known formatting only. Preserve literal comparisons like "3 < 4",
// decode entities once and retain the speaker's name in a voice span.
fn plain(mut input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    while let Some((before, rest)) = input.split_once('<') {
        out.push_str(before);
        let Some((tag, tail)) = rest.split_once('>') else {
            out.push('<');
            out.push_str(rest);
            input = "";
            break;
        };
        let mark = tag.trim_end_matches('/');
        let name = mark
            .trim_start_matches('/')
            .split(['.', ' ', '\t'])
            .next()
            .unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "b" | "i" | "u" | "c" | "ruby" | "rt" | "lang" | "font" | "s" => {}
            "br" => out.push(' '),
            "v" => {
                if let Some((_, speaker)) = mark.split_once(char::is_whitespace)
                    && !speaker.trim().is_empty()
                {
                    out.push_str(speaker.trim());
                    out.push_str(" · ");
                }
            }
            _ if timestamp(tag).is_ok() => {}
            _ => {
                out.push('<');
                out.push_str(tag);
                out.push('>');
            }
        }
        input = tail;
    }
    out.push_str(input);
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

// Some Windows editors export SubRip as Unicode (UTF-16 with BOM).
// Never guess a legacy code page or silently insert replacement characters.
fn decode(data: &[u8], vtt: bool) -> Result<Cow<'_, str>> {
    let little = data.starts_with(&[0xff, 0xfe]);
    if vtt || !(little || data.starts_with(&[0xfe, 0xff])) {
        return std::str::from_utf8(data)
            .map(Cow::Borrowed)
            .map_err(|_| ENCODING);
    }
    let (pairs, tail) = data[2..].as_chunks::<2>();
    if !tail.is_empty() {
        return Err(ENCODING);
    }
    let units = pairs.iter().map(|&pair| {
        if little {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    char::decode_utf16(units)
        .collect::<std::result::Result<String, _>>()
        .map(Cow::Owned)
        .map_err(|_| ENCODING)
}

fn parse(text: &str, vtt: bool, check: impl Fn() -> Result<()>) -> Result<Vec<Cue>> {
    if text.contains('\0') {
        return Err(ENCODING);
    }
    let source = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = source.lines().map(str::trim);
    if vtt {
        let header = lines.next().ok_or(FORMAT)?;
        if header.split_ascii_whitespace().next() != Some("WEBVTT") || header.contains("-->") {
            return Err(FORMAT);
        }
        for line in lines.by_ref().take_while(|line| !line.is_empty()) {
            if line.contains("-->") {
                return Err(FORMAT);
            }
        }
    }
    let mut cues = Vec::new();
    while let Some(first) = lines.find(|s| !s.is_empty()) {
        check()?;
        if vtt
            && (matches!(first, "STYLE" | "REGION")
                || first.split_ascii_whitespace().next() == Some("NOTE"))
        {
            for line in lines.by_ref().take_while(|line| !line.is_empty()) {
                if line.contains("-->") {
                    return Err(FORMAT);
                }
            }
            continue;
        }
        if cues.len() >= MAX_CUES {
            return Err(LARGE);
        }
        let clock = if first.contains("-->") {
            first
        } else {
            if !vtt && !first.bytes().all(|c| c.is_ascii_digit()) {
                return Err(FORMAT);
            }
            lines.next().ok_or(FORMAT)?
        };
        let (start, end) = timing(clock)?;
        let mut text = String::new();
        for line in lines.by_ref().take_while(|line| !line.is_empty()) {
            // A missing blank line must not fold a second cue into speech.
            if line.contains("-->") && timing(line).is_ok() {
                return Err(FORMAT);
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(line);
            if text.len() > 64 * 1024 {
                return Err(FORMAT);
            }
        }
        let original = revision::line(&plain(&text))?;
        if original.is_empty() {
            return Err(FORMAT);
        }
        cues.push(Cue {
            original,
            start,
            end,
            ..Default::default()
        });
    }
    if cues.is_empty() {
        return Err("В субтитрах нет реплик.");
    }
    cues.sort_by_key(|cue| cue.start);
    Ok(cues)
}

pub(super) fn run(path: &Path, translator: Option<&Translator>, control: &Control) -> Result<()> {
    let check = || {
        if control.stopped() {
            Err(STOPPED)
        } else {
            Ok(())
        }
    };
    check()?;
    let file = File::open(path).map_err(|_| "Не удалось открыть субтитры.")?;
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| "Не удалось прочитать субтитры.")?;
    if data.len() as u64 > MAX_BYTES {
        return Err(LARGE);
    }
    let vtt = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("vtt"));
    let cues = parse(&decode(&data, vtt)?, vtt, check)?;
    let count = cues.len();
    control.lock().view.loading = false;
    let mut pending = cues.into_iter();
    let mut context = std::vec::IntoIter::default();
    while let Some(mut cue) = pending.next() {
        check()?;
        if let Some(engine) = translator {
            if context.len() == 0 {
                context =
                    document::sentence(std::iter::once(&cue).chain(pending.as_slice()), engine)
                        .unwrap_or_default();
            }
            cue.translated = match context.next() {
                Some(line) => line,
                None => document::translate_phrase(&cue.original, engine, check)?,
            };
        }
        check()?;
        let mut state = control.lock();
        state.view.duration_ms = state.view.duration_ms.max(cue.end);
        state.view.progress = Some(((count - pending.len()) * 100 / count) as u8);
        state.commit(cue);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{Assets, Config, Mode, SpeechModel, Studio, Track, export};
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    const SRT: &str = "\u{feff}1\r\n00:00:03,210 --> 00:00:05,432\r\n<i>The weather</i>\r\nis nice today.\r\n\r\n2\r\n00:00:04,901 --> 00:00:06,010\r\nGood morning!\r\n";

    #[test]
    fn timing_voice_spans_and_html_are_normalized_without_loading_media() {
        let vtt = "WEBVTT - example\nLanguage: en\n\nNOTE: id\n00:01.100 --> 00:03.900 align:start line:20%\n<v Jo><b>One &lt; Two</b>\n&amP; &amp; 3 < 4\n\nNOTE skip me\n\nSTYLE\n::cue {color: red}\n\n02:03:04.005 --> 02:03:04.006\n<c.red>Hello</c><02:03:04.005>!\n";
        let a = parse(vtt, true, || Ok(())).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].start, a[0].end), (1100, 3900));
        assert_eq!(a[0].original, "Jo · One < Two &amP; & 3 < 4");
        assert_eq!((a[1].start, a[1].end), (7_384_005, 7_384_006));
        assert_eq!(a[1].original, "Hello!");
        let b = parse(SRT, false, || Ok(())).unwrap();
        assert_eq!(b[0].original, "The weather is nice today.");
        assert!(b[0].end > b[1].start);
        assert_eq!(
            plain("&amp;lt; <foo> <font color=\"red\">A</font><br/>B"),
            "&lt; <foo> A B"
        );
        assert_eq!(parse(SRT, false, || Err(STOPPED)), Err(STOPPED));
    }

    #[test]
    fn malformed_subtitles_never_produce_a_partial_document() {
        for file in [
            "",
            "00:00:00,000 --> 00:00:01,000\n",
            "1\n00:60:00,000 --> 00:61:01,000\nHi",
            "2\n00:00:02,000 --> 00:00:01,000\nNo",
            "1\n99:01,000 --> 99:01,001\nBad",
            "00:00:00,000 --> 00:00:01,000\nHi\n00:00:01,000 --> 00:00:02,000\nNext",
            "00:00:02,000 --> 00:00:03,000\nHello\0",
            "01:00:00,000 --> 01:00:00,000\nNo",
            "1\n00:00:01,000 --> 00:00:02,000\nOK\n\n2\nOops\ninvalid",
        ] {
            assert!(parse(file, false, || Ok(())).is_err(), "{file:?}");
        }
        assert!(parse(SRT, true, || Ok(())).is_err());
    }

    fn open(input: &Path, translate: bool) -> Studio {
        let models = if translate {
            std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
                .unwrap_or_else(|| "../Vendor/Models".into())
        } else {
            "unused".into()
        };
        let studio = Studio::start(
            Config {
                mode: Mode::File,
                translate,
                input: Some(input.into()),
                output: None,
                audio_track: None,
                fallback_language: None,
                initial_gain: vec![],
                tracks: vec![Track {
                    name: "Subtitles".into(),
                    language: "en".into(),
                }],
                text: String::new(),
            },
            Assets {
                speech: SpeechModel::Files("unused".into()),
                translations: models.into(),
            },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !studio.snapshot().done {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(studio.snapshot().error, "");
        assert_eq!(studio.snapshot().duration_ms, 6010);
        if !super::super::is_project(input) {
            assert_eq!(studio.snapshot().progress, Some(100));
        }
        assert!(studio.playback(0, None).is_err());
        studio
    }

    #[test]
    fn subrip_windows_unicode_preserves_russian_and_surrogate_pairs_in_both_byte_orders() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let file = dir.join("Тест.srt");
        let body = SRT.replace("Good morning!", "Доброе утро! 🎤");
        for encode in [u16::to_le_bytes, u16::to_be_bytes] {
            let data = body.encode_utf16().flat_map(encode).collect::<Vec<_>>();
            fs::write(&file, &data).unwrap();
            let session = open(&file, false);
            assert_eq!(session.cues()[1].original, "Доброе утро! 🎤");
            assert_eq!(session.cues()[1].start, 4901);
            assert_eq!(fs::read(&file).unwrap(), data);
            assert_eq!(decode(&data, true), Err(ENCODING));
            assert_eq!(decode(&data[..data.len() - 1], false), Err(ENCODING));
            assert_eq!(
                decode(&data[2..], false).and_then(|s| parse(&s, false, || Ok(()))),
                Err(ENCODING)
            );
        }
        assert_eq!(decode(&[0xff, 0xfe, 0, 0xd8], false), Err(ENCODING));
        assert_eq!(decode(&[0xfe, 0xff, 0xdc, 0], false), Err(ENCODING));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn round_trip_preserves_both_overlapping_cues_without_any_models() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let file = dir.join("субтитры.SRT");
        fs::write(&file, SRT).unwrap();
        let session = open(&file, false);
        let saved = session.export(&dir).unwrap();
        for name in ["transcript.srt", "transcript.vtt", "session.dicktator"] {
            let other = open(&saved.join(name), false);
            assert_eq!(other.cues(), session.cues());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), SRT);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned translation files"]
    fn subtitle_import_and_gap_translation_share_a_sentence_without_changing_its_timing() {
        let root = std::path::PathBuf::from(
            std::env::var_os("DICKTATOR_TEST_TRANSLATIONS")
                .unwrap_or_else(|| "../Vendor/Models".into()),
        );
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let file = dir.join("sentence.srt");
        let parts = [
            "I will not send the recording",
            "until you give me permission.",
        ];
        let input = format!(
            "1\n00:00:00,012 --> 00:00:02,543\n{}\n\n2\n00:00:02,600 --> 00:00:06,010\n{}\n",
            parts[0], parts[1]
        );
        fs::write(&file, &input).unwrap();
        let expected = Translator::load(&root, "en")
            .unwrap()
            .translate(&parts.join(" "));
        let import = open(&file, true).cues();
        assert_eq!(import.len(), 2);
        assert_eq!((import[0].start, import[0].end), (12, 2543));
        assert_eq!((import[1].start, import[1].end), (2600, 6010));
        assert_eq!(
            format!("{} {}", import[0].translated, import[1].translated),
            expected
        );
        let original = open(&file, false);
        let mut job = original.suggest(root, &[]).unwrap();
        let limit = Instant::now() + Duration::from_secs(30);
        let completed = loop {
            let state = job.poll();
            if state.done {
                break state;
            }
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(completed.error, "");
        assert_eq!(completed.completed, 2);
        assert_eq!(completed.suggestions.len(), 2);
        for (i, suggested) in completed.suggestions.iter().enumerate() {
            assert_eq!(suggested.index, i);
            assert_eq!(suggested.translated, import[i].translated);
            assert_eq!(import[i].original, parts[i]);
        }
        assert!(original.cues().iter().all(|c| c.translated.is_empty()));
        assert_eq!(fs::read_to_string(&file).unwrap(), input);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires the pinned translation files"]
    fn translated_export_preserves_timestamps_and_can_be_reimported() {
        let dir = export::create_folder(&std::env::temp_dir()).unwrap();
        let file = dir.join("test.srt");
        fs::write(&file, SRT).unwrap();
        let session = open(&file, true);
        let saved = session.export(&dir).unwrap();
        assert!(session.text(true).to_lowercase().contains("погод"));
        for name in ["translation.srt", "translation.vtt"] {
            let other = open(&saved.join(name), false);
            assert_eq!(other.cues().len(), 2);
            for (a, b) in session.cues().iter().zip(other.cues()) {
                assert_eq!((a.start, a.end), (b.start, b.end));
                assert_eq!(a.translated, b.original);
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
