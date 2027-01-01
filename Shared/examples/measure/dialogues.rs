//! End-to-end file import for two consecutive speakers on one input.
//! Pair the same clips in both orders, with matched audio and with a quiet
//! participant. Neither a gap nor a speaker hint is inserted at the splice.
use super::{Clip, Result, distance, tokens, transcribe, wav};
use dicktator_core::studio::{
    AUTO,
    SpokenLanguage::{English, Russian},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, fs, io::BufWriter, path::PathBuf, process};

// Leave the first 18 rows per language to --live. Use a fixed ordering
// independent of runtime, model output and the number of requested pairs.
fn select<'a>(rows: &'a [Clip], lang: &str, count: usize) -> Result<Vec<&'a Clip>> {
    let mut rest: Vec<_> = rows.iter().enumerate().skip(18).collect();
    if rest.len() < count {
        return Err("Need 18 live clips plus the requested pair count in each language".into());
    }
    rest.sort_by_cached_key(|(i, _)| Sha256::digest(format!("DT-preview-2-faint:{lang}:{i}")));
    Ok(rest.into_iter().take(count).map(|(_, clip)| clip).collect())
}

#[derive(Clone, Copy)]
enum Level {
    Original,
    Lower,
    Faint,
}

impl Level {
    fn gain(self, audio: &[f32]) -> Result<f64> {
        match self {
            Self::Original => Ok(1.),
            Self::Lower => Ok(10_f64.powf(-18. / 20.)),
            Self::Faint => {
                let peak = audio.iter().copied().map(f32::abs).fold(0., f32::max);
                if peak == 0. {
                    return Err("Cannot normalize a silent clip".into());
                }
                Ok(10_f64.powf(-63. / 20.) / f64::from(peak))
            }
        }
    }
}

// Only remove a WAV that we created. On Windows both writer and reader
// must release the file before it can be removed.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<(Self, fs::File)> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let path =
            env::temp_dir().join(format!("dicktator-dialogue-{}-{nonce}.wav", process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok((Self(path), file))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn concatenate(turns: [(&Clip, Level); 2]) -> Result<(Scratch, u64)> {
    let (scratch, file) = Scratch::new()?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(file), spec)?;
    for (clip, level) in turns {
        let samples = wav::read(&clip.path)?;
        let gain = level.gain(&samples)?;
        for x in samples {
            writer.write_sample((f64::from(x) * gain) as f32)?;
        }
    }
    let duration = u64::from(writer.duration()) / 16;
    writer.finalize()?;
    Ok((scratch, duration))
}

pub(super) fn check(ru: &[Clip], en: &[Clip], count: usize, translate: bool) -> Result<()> {
    use Level::{Faint, Lower, Original};
    let ru = select(ru, "ru", count)?;
    let en = select(en, "en", count)?;
    for (scenario, r, e) in [
        ("original", Original, Original),
        ("en_minus18db", Original, Lower),
        ("ru_minus18db", Lower, Original),
        ("en_peak_minus63dbfs", Original, Faint),
        ("ru_peak_minus63dbfs", Faint, Original),
    ] {
        let (mut ordered, mut words, mut errors, mut empty) = (0, 0, 0, 0);
        for (&a, &b) in ru.iter().zip(&en) {
            for (turns, order) in [
                ([(a, r), (b, e)], [Russian, English]),
                ([(b, e), (a, r)], [English, Russian]),
            ] {
                let (file, expected_ms) = concatenate(turns)?;
                // The fallback must disagree with the first turn.
                let (ms, cues) = transcribe(&file.0, AUTO, Some(order[1]), translate)?;
                if ms.abs_diff(expected_ms) > 2 {
                    return Err("Incomplete dialogue".into());
                }
                let mut labels = Vec::new();
                let mut actual = Vec::new();
                for cue in cues {
                    if cue.start >= cue.end
                        || cue.end > ms
                        || cue.original.trim().is_empty()
                        || (translate && cue.translated.trim().is_empty())
                    {
                        return Err("Invalid dialogue cue or missing translation".into());
                    }
                    let lang = cue.language.ok_or("Missing automatic language")?;
                    if labels.last() != Some(&lang) {
                        labels.push(lang);
                    }
                    actual.extend(tokens(&cue.original));
                }
                let expected = turns
                    .into_iter()
                    .flat_map(|(clip, _)| tokens(&clip.normalized))
                    .collect::<Vec<_>>();
                if expected.is_empty() {
                    return Err("No words in dialogue reference".into());
                }
                ordered += usize::from(labels == order);
                empty += usize::from(actual.is_empty());
                errors += distance(&expected, &actual);
                words += expected.len();
            }
        }
        println!(
            "{}",
            json!({
                "scenario":scenario,"dialogues":2*count,"translate":translate,"ordered":ordered,
                "empty_transcripts":empty,"words":words,"word_errors":errors,
                "wer_percent":errors as f64*100./words as f64
            })
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extending_the_sample_preserves_the_pairs_and_excludes_live_inputs() {
        let clips = (0..30)
            .map(|id| Clip {
                id,
                path: PathBuf::new(),
                raw: String::new(),
                normalized: String::new(),
            })
            .collect::<Vec<_>>();
        let chosen = |count| {
            select(&clips, "ru", count)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };
        let all = chosen(12);
        assert_eq!(chosen(4), all[..4]);
        assert!(all.iter().all(|&id| id >= 18));
        assert!(select(&clips, "en", 13).is_err());
    }

    #[test]
    fn audio_is_joined_without_padding_or_changes_to_the_first_turn() -> Result<()> {
        let (input, file) = Scratch::new()?;
        let mut out = hound::WavWriter::new(
            file,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for _ in 0..160 {
            out.write_sample(-8192_i16)?;
        }
        out.finalize()?;
        let clip = Clip {
            id: 1,
            path: input.0.clone(),
            raw: String::new(),
            normalized: String::new(),
        };
        let (result, duration) = concatenate([(&clip, Level::Original), (&clip, Level::Faint)])?;
        let samples = wav::read(&result.0)?;
        assert_eq!(duration, 20);
        assert_eq!(samples.len(), 320);
        assert!(samples[..160].iter().all(|s| *s == -0.25));
        assert!(
            samples[160..]
                .iter()
                .all(|s| (*s + 0.000707946).abs() < 1e-9)
        );
        let path = result.0.clone();
        drop(result);
        assert!(!path.exists());
        assert_eq!(wav::read(&input.0)?, [-0.25; 160]);
        Ok(())
    }

    #[test]
    fn relative_gain_and_target_peak_are_distinct() {
        let pcm = [0.02, -0.25, 0.10];
        assert_eq!(Level::Original.gain(&pcm).unwrap(), 1.);
        assert!((Level::Lower.gain(&pcm).unwrap() - 0.125893).abs() < 0.000001);
        assert!((Level::Faint.gain(&pcm).unwrap() * 0.25 - 0.000707946).abs() < 1e-9);
        assert!(Level::Faint.gain(&[0.; 5]).is_err());
    }
}
