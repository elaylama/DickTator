//! Normalize speech to 16 kHz without resampling the user's recording.
mod mp4;
mod seek;
pub(super) mod stereo;
mod webm;
pub(super) use seek::SeekIndex;

use super::Result;
use crate::SAMPLE_RATE;
use std::f64::consts::PI;
use std::fs::File;
use std::path::Path;
use symphonia::core::{
    codecs::{audio::AudioDecoder, registry::CodecRegistry},
    common::Tier,
    formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    units::Time,
};
use symphonia_opus::OpusDecoder;

const TAPS: usize = 48;
const PHASES: usize = 128;
const HALF: usize = TAPS / 2;
pub const FORMAT: &str = "Неподдерживаемый формат звука";

pub fn sample(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1., 1.) } else { 0. }
}

/// A windowed-sinc polyphase filter with a rational sample clock. Keep just the
/// overlap between packets. Fractional time never drifts at 44.1 kHz.
pub struct Resampler {
    pub rate: u32,
    pub channels: usize,
    output: u32,
    select: Option<usize>,
    stereo_speech: Option<stereo::StereoSpeech>,
    kernel: Vec<[f32; TAPS]>,
    history: Vec<f32>,
    next: usize,
}

impl Resampler {
    pub fn new(rate: u32, channels: usize) -> Result<Self> {
        let mut filter = Self::for_channel(rate, channels, SAMPLE_RATE, None)?;
        if channels == 2 {
            filter.stereo_speech = Some(stereo::StereoSpeech::new(rate));
        }
        Ok(filter)
    }

    pub(super) fn for_channel(
        rate: u32,
        channels: usize,
        output: u32,
        select: Option<usize>,
    ) -> Result<Self> {
        if !(8_000..=192_000).contains(&rate)
            || !(1..=32).contains(&channels)
            || !(8_000..=192_000).contains(&output)
            || select.is_some_and(|i| i >= channels)
        {
            return Err(FORMAT);
        }
        let mut kernel = Vec::new();
        if rate != output {
            let cutoff = 0.88 * (output as f64 / rate as f64).min(1.);
            for phase in 0..PHASES {
                let mut row = [0.0; TAPS];
                for (i, w) in row.iter_mut().enumerate() {
                    let x = i as f64 - (HALF - 1) as f64 - phase as f64 / PHASES as f64;
                    let h = if x == 0. {
                        cutoff
                    } else {
                        (PI * x * cutoff).sin() / (PI * x)
                    };
                    let window = 0.5 + 0.5 * (PI * x / HALF as f64).cos();
                    *w = (h * window) as f32;
                }
                let sum: f32 = row.iter().sum();
                for w in &mut row {
                    *w /= sum;
                }
                kernel.push(row);
            }
        }
        Ok(Self {
            rate,
            channels,
            output,
            select,
            stereo_speech: None,
            kernel,
            history: vec![0.; HALF - 1],
            next: 0,
        })
    }

    pub fn convert(&mut self, input: &[f32], end: bool) -> Vec<f32> {
        let mut direct = Vec::new();
        let out = if self.rate == self.output {
            &mut direct
        } else {
            &mut self.history
        };
        if let Some(stereo) = &mut self.stereo_speech {
            stereo.push(input, end, out);
        } else {
            out.extend(
                input
                    .chunks_exact(self.channels)
                    .map(|frame| match self.select {
                        Some(index) => sample(frame[index]),
                        None => {
                            frame.iter().copied().map(sample).sum::<f32>() / self.channels as f32
                        }
                    }),
            );
        }
        if self.rate == self.output {
            return direct;
        }
        if end {
            self.history.extend([0.; HALF]);
        }
        let hz = self.output as usize;
        let mut out = Vec::with_capacity(self.history.len() * hz / self.rate as usize + 1);
        while self.next / hz + TAPS <= self.history.len() {
            let start = self.next / hz;
            let filters = &self.kernel[(self.next % hz) * PHASES / hz];
            out.push(sample(
                self.history[start..start + TAPS]
                    .iter()
                    .zip(filters)
                    .map(|(v, w)| v * w)
                    .sum(),
            ));
            self.next += self.rate as usize;
        }
        let used = (self.next / hz).min(self.history.len());
        self.history.drain(..used);
        self.next -= used * hz;
        out
    }
}

/// A single packet reader serves transcription and local playback. Opening,
/// seeking and decoding always happen outside the audio and UI callbacks.
pub(super) struct AudioFile {
    media: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    pub raw: Vec<f32>,
    id: u32,
    total: Option<u64>,
    frames: u64,
    skip: Option<f64>,
    live_container: Option<std::path::PathBuf>,
}

/// Stable container ID, independent of the position in the picker. Only
/// RU/EN language tags influence recognition. Never expose arbitrary metadata
/// as a track label or persist the source path in the project.
#[derive(Clone, Debug, serde::Serialize)]
pub struct MediaTrack {
    pub id: u32,
    pub label: String,
    pub language: Option<&'static str>,
}

fn registry() -> CodecRegistry {
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
    codecs
}

fn probe(path: &Path) -> Result<Box<dyn FormatReader>> {
    let file = File::open(path).map_err(|_| "Не удалось открыть файл")?;
    if !file.metadata().map_err(|_| FORMAT)?.is_file() {
        return Err(FORMAT);
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|x| x.to_str()) {
        hint.with_extension(ext);
    }
    symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())
        .map_err(|_| FORMAT)
}

pub fn audio_tracks(path: &Path) -> Result<Vec<MediaTrack>> {
    let media = probe(path)?;
    let tags = if media.format_info().short_name == "isomp4" {
        mp4::languages(path).unwrap_or_default()
    } else {
        Default::default()
    };
    let codecs = registry();
    let mut available = vec![];
    let mut number = 0;
    for track in media.tracks() {
        let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()) else {
            continue;
        };
        number += 1;
        let Some(codec) = codecs.get_audio_decoder(params.codec) else {
            continue;
        };
        let language = match track
            .language
            .as_deref()
            .and_then(|s| s.split(['-', '_']).next())
        {
            Some(s) if s.eq_ignore_ascii_case("ru") || s.eq_ignore_ascii_case("rus") => Some("ru"),
            Some(s) if s.eq_ignore_ascii_case("en") || s.eq_ignore_ascii_case("eng") => Some("en"),
            None => tags.get(&track.id).copied(),
            _ => None,
        };
        let mut parts = vec![format!("Дорожка {number}")];
        if let Some(lang) = language {
            parts.push(lang.to_ascii_uppercase());
        }
        parts.push(codec.codec.info.short_name.to_ascii_uppercase());
        if let Some(channels) = &params.channels {
            parts.push(match channels.count() {
                1 => "моно".into(),
                2 => "стерео".into(),
                n => format!("{n} кан."),
            });
        }
        if let Some(hz) = params.sample_rate {
            parts.push(format!("{hz} Гц"));
        }
        available.push(MediaTrack {
            id: track.id,
            label: parts.join(" · "),
            language,
        });
    }
    if available.is_empty() {
        return Err("В файле нет поддерживаемых аудиодорожек.");
    }
    Ok(available)
}

impl AudioFile {
    pub fn open(path: &Path, start_ms: u64, selected: Option<u32>) -> Result<Self> {
        let mut media = probe(path)?;
        let track = match selected {
            Some(id) => media
                .tracks()
                .iter()
                .find(|t| t.id == id)
                .ok_or("Выбранная дорожка недоступна. Открой файл заново.")?,
            None => media
                .default_track(TrackType::Audio)
                .ok_or("В файле нет аудиодорожки")?,
        };
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(FORMAT)?;
        let codecs = registry();
        let decoder = codecs
            .make_audio_decoder(params, &Default::default())
            .map_err(|_| FORMAT)?;
        let id = track.id;
        let total = track.num_frames;

        let timebase = track.time_base;
        let skip = if start_ms == 0 {
            None
        } else {
            let fail = "В этом файле не удалось перейти к фрагменту. Попробуй с начала.";
            let clock = timebase.ok_or(fail)?;
            let target = SeekTo::Time {
                time: Time::from_millis_u64(start_ms),
                track_id: Some(id),
            };
            let seek = media.seek(SeekMode::Accurate, target).map_err(|_| fail)?;
            let actual = clock.calc_time(seek.actual_ts).ok_or(fail)?.as_secs_f64();
            let requested = clock.calc_time(seek.required_ts).ok_or(fail)?.as_secs_f64();
            let delta = (requested - actual).max(0.);
            if !delta.is_finite() {
                return Err(fail);
            }
            Some(delta)
        };
        let live_container = (media.format_info().short_name == "matroska"
            && media.media_info().duration.is_none())
        .then(|| path.to_owned());
        Ok(Self {
            media,
            live_container,
            decoder,
            id,
            total,
            frames: 0,
            raw: Vec::new(),
            skip,
        })
    }

    pub fn read(&mut self) -> Result<Option<(u32, usize)>> {
        self.read_indexed(None)
    }

    fn read_indexed(&mut self, mut index: Option<&mut SeekIndex>) -> Result<Option<(u32, usize)>> {
        let bad = "Не удалось прочитать всю аудиодорожку";
        loop {
            let packet = match self.media.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof
                        && self.frames > 0
                        && self.live_container.as_deref().is_some_and(webm::complete) =>
                {
                    break;
                }
                Err(_) => return Err(bad),
            };
            if packet.track_id != self.id {
                continue;
            }
            let audio = self.decoder.decode(&packet).map_err(|_| bad)?;
            let rate = audio.spec().rate();
            let channels = audio.spec().channels().count();
            let size = audio.samples_interleaved();
            if !(8000..=192000).contains(&rate)
                || !(1..=32).contains(&channels)
                || size > 16_777_216
                || !size.is_multiple_of(channels)
            {
                return Err(FORMAT);
            }
            let frames = size / channels;
            if let Some(index) = index.as_mut() {
                index.note(&packet, self.frames + frames as u64, rate);
            }
            if frames == 0 {
                continue;
            }
            self.frames += frames as u64;
            let mut skip = 0;
            if let Some(left) = self.skip.take() {
                skip = (left * f64::from(rate)).round() as usize;
                if skip >= frames {
                    self.skip = Some((skip - frames) as f64 / f64::from(rate));
                    continue;
                }
            }
            self.raw.resize(size, 0.);
            audio.copy_to_slice_interleaved(&mut self.raw);
            if skip > 0 {
                self.raw.drain(..skip * channels);
            }
            return Ok(Some((rate, channels)));
        }
        self.raw.clear();
        Ok(None)
    }
}

/// Stream packets instead of decoding an entire media file into RAM.
pub(super) fn decode_file(
    path: &Path,
    selected: Option<u32>,
    mut emit: impl FnMut(&[f32], u64, Option<u64>) -> Result<()>,
) -> Result<(SeekIndex, super::waveform::Envelope)> {
    let mut file = AudioFile::open(path, 0, selected)?;
    let mut index = SeekIndex::new(path, file.id)?;
    let mut converter: Option<Resampler> = None;
    let mut envelope = None;
    while let Some((rate, channels)) = file.read_indexed(Some(&mut index))? {
        let filter = match &mut converter {
            Some(c) if c.rate != rate || c.channels != channels => return Err(FORMAT),
            Some(c) => c,
            None => converter.insert(Resampler::new(rate, channels)?),
        };
        // Measure the source channels before preparing speech for TinyASR.
        envelope
            .get_or_insert_with(|| super::waveform::Envelope::new(rate, channels))
            .push(&file.raw);
        let samples = filter.convert(&file.raw, false);
        emit(&samples, file.frames, file.total)?;
    }
    let mut converter = converter.ok_or("Аудиодорожка пуста")?;
    emit(&converter.convert(&[], true), file.frames, file.total)?;
    Ok((index, envelope.ok_or("Аудиодорожка пуста")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_track_never_falls_back_to_another_stream() {
        use crate::studio::export::{Wave, create_folder};
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let path = dir.join("track-01.wav");
        let mut wav = Wave::new(&dir, 0, 48_000, 2).unwrap();
        wav.write(&[0.2; 9600]).unwrap();
        wav.finish().unwrap();
        let tracks = audio_tracks(&path).unwrap();
        assert_eq!(tracks.len(), 1);
        assert!(tracks[0].label.contains("стерео"));
        let id = tracks[0].id;
        assert!(AudioFile::open(&path, 0, Some(id)).is_ok());
        assert!(AudioFile::open(&path, 0, Some(id.wrapping_add(1))).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interleaving_and_invalid_samples() {
        let mut r = Resampler::new(16000, 2).unwrap();
        assert_eq!(
            r.convert(&[1., -1., -2., 0., f32::NAN, 1.], true),
            [0., -0.5, 0.5]
        );
        assert!(Resampler::new(0, 1).is_err());
        assert!(Resampler::new(48000, 0).is_err());
    }

    #[test]
    fn rate_conversion_keeps_time_across_packet_boundaries() {
        for rate in [8000, 16000, 22050, 44100, 48000, 96000, 192000] {
            let input = (0..rate)
                .map(|i| (i as f32 * 0.04).sin())
                .collect::<Vec<_>>();
            let reference = Resampler::new(rate, 1).unwrap().convert(&input, true);
            let mut r = Resampler::new(rate, 1).unwrap();
            let mut result = vec![];
            for chunk in input.chunks(331) {
                result.extend(r.convert(chunk, false));
            }
            result.extend(r.convert(&[], true));
            assert_eq!(result.len(), 16_000, "input {rate}");
            assert_eq!(result, reference);
        }
    }

    #[test]
    fn suppresses_aliases_before_downsampling() {
        let rms = |frequency: f64| {
            let input = (0..48_000)
                .map(|i| (2. * PI * i as f64 * frequency / 48_000.).sin() as f32)
                .collect::<Vec<_>>();
            let out = Resampler::new(48000, 1).unwrap().convert(&input, true);
            (out[30..15970].iter().map(|x| x * x).sum::<f32>() / 15940.).sqrt()
        };
        assert!(rms(1000.) > 0.68);
        assert!(rms(11000.) < 0.01);
    }
}
