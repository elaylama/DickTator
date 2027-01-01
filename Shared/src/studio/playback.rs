//! Bounded, seekable stereo review of completed recordings and imports.
//! The native clients own the output devices and pull audio on worker queues.
//! Speech models and capture devices are never opened by the player.
use super::{
    Mode, Result, Studio,
    audio::{AudioFile, FORMAT, Resampler, SeekIndex, sample},
    export::wave_name,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

const HOUR: u64 = 3_600_000;
const ERROR: &str = "Не удалось открыть запись. Проверь, что файлы на месте.";

struct NextPart {
    folder: PathBuf,
    track: usize,
    number: usize,
    last: usize,
}

struct Source {
    file: AudioFile,
    next: Option<NextPart>,
    filters: Vec<Resampler>,
    pending: VecDeque<f32>,
    trim: usize,
    ended: bool,
}

impl Source {
    fn at(
        start: u64,
        open: impl FnOnce(u64) -> Result<(AudioFile, Option<NextPart>)>,
    ) -> Result<Self> {
        // Rebuild the sinc filter's history from an integral second where
        // the source and output clocks line up, even for 44.1 kHz material.
        // Trim *output* frames to retain the same phase as continuous play.
        let base = start.saturating_sub(5) / 1000 * 1000;
        let (file, next) = open(base)?;
        Ok(Self {
            file,
            next,
            filters: Vec::new(),
            pending: VecDeque::new(),
            trim: (start - base) as usize * (Playback::RATE as usize / 1000),
            ended: false,
        })
    }

    fn imported(path: &Path, start: u64, index: &SeekIndex) -> Result<Self> {
        Self::at(start, |base| Ok((index.open(path, base)?, None)))
    }

    fn recorded(folder: &Path, track: usize, start: u64, last: usize) -> Result<Self> {
        // Select the part by the filter's starting position. Seeking to
        // the very start of a new WAV may need the end of the previous one.
        Self::at(start, |base| {
            let part = (base / HOUR) as usize + 1;
            let path = folder.join(wave_name(track, part));
            if part > last || !super::archive::regular_file(&path) {
                return Err(ERROR);
            }
            let file = AudioFile::open(&path, base % HOUR, None)?;
            let next = NextPart {
                folder: folder.into(),
                track,
                number: part + 1,
                last,
            };
            Ok((file, Some(next)))
        })
    }

    fn decode(&mut self) -> Result<()> {
        let format = self.file.read()?;
        // WAV parts share a sample clock and format. Keep the overlapping
        // filter samples until the real end, including when exporting a mix.
        if format.is_none()
            && let Some(next) = &mut self.next
            && next.number <= next.last
        {
            let path = next.folder.join(wave_name(next.track, next.number));
            if !super::archive::regular_file(&path) {
                return Err(ERROR);
            }
            self.file = AudioFile::open(&path, 0, None)?;
            next.number += 1;
            return Ok(());
        }
        if let Some((rate, channels)) = format {
            if let Some(f) = self.filters.first() {
                if f.channels != channels || f.rate != rate {
                    return Err(FORMAT);
                }
            } else {
                // Duplicate mono, preserve stereo. Downmix multichannel
                // imports so center-channel dialogue remains audible.
                for c in 0..if channels == 2 { 2 } else { 1 } {
                    let pick = (channels == 2).then_some(c);
                    self.filters.push(Resampler::for_channel(
                        rate,
                        channels,
                        Playback::RATE,
                        pick,
                    )?);
                }
            }
        }
        let end = format.is_none();
        if !self.filters.is_empty() {
            let left = self.filters[0].convert(&self.file.raw, end);
            let right = self
                .filters
                .get_mut(1)
                .map(|f| f.convert(&self.file.raw, end));
            let trim = self.trim.min(left.len());
            self.trim -= trim;
            self.pending.reserve((left.len() - trim) * 2);
            self.pending.extend(
                left.iter()
                    .zip(right.as_ref().unwrap_or(&left))
                    .skip(trim)
                    .flat_map(|(&a, &b)| [a, b]),
            );
        }
        self.ended = end;
        Ok(())
    }

    fn mix(&mut self, output: &mut [f32]) -> Result<usize> {
        while self.pending.len() < output.len() && !self.ended {
            self.decode()?;
        }
        let n = self.pending.len().min(output.len());
        for (v, x) in output.iter_mut().zip(self.pending.drain(..n)) {
            *v += x;
        }
        Ok(n)
    }
}

pub struct Playback {
    // A seek into a recovered tail can be past the end of just one lane.
    // Keep its slot for mix gain and render silence without touching the WAV.
    sources: Vec<Option<Source>>,
    recovered_frames: Option<u64>,
}

impl Studio {
    /// None plays the whole mix. A source index isolates that WAV track.
    /// Opening/decoding can block on file I/O. Call from a worker only.
    pub fn playback(&self, start_ms: u64, track: Option<usize>) -> Result<Playback> {
        let view = self.snapshot();
        if !view.done
            || track.is_some_and(|i| i >= self.tracks.len())
            || start_ms >= view.duration_ms
        {
            return Err(ERROR);
        }
        let mut recovered_frames = None;
        let sources = match self.mode {
            Mode::Record => {
                let folder = view.folder.as_deref().ok_or(ERROR)?;
                let frames_per_ms = u64::from(Playback::RATE) / 1000;
                let start = start_ms.saturating_mul(frames_per_ms);
                let ends = if view.restored.as_ref().is_some_and(|r| r.recovery) {
                    let ends = super::recovery::ends(folder, self.tracks.len(), view.duration_ms)
                        .ok_or(ERROR)?;
                    let end = ends.iter().copied().max().ok_or(ERROR)?;
                    recovered_frames = Some(end.checked_sub(start).ok_or(ERROR)?);
                    Some(ends)
                } else {
                    None
                };
                (0..self.tracks.len())
                    .filter(|&i| track.is_none_or(|t| t == i))
                    .map(|i| {
                        let last = if let Some(ends) = &ends {
                            if start >= ends[i] {
                                return Ok(None);
                            }
                            ends[i].div_ceil(HOUR * frames_per_ms)
                        } else {
                            view.duration_ms.div_ceil(HOUR)
                        };
                        Source::recorded(folder, i, start_ms, last as usize).map(Some)
                    })
                    .collect::<Result<Vec<_>>>()?
            }
            Mode::File => {
                let path = self.input.as_deref().ok_or(ERROR)?;
                let index = self.control.media.get().ok_or(ERROR)?;
                vec![Some(Source::imported(path, start_ms, index)?)]
            }
            Mode::Live | Mode::Text => return Err(ERROR),
        };
        Ok(Playback {
            sources,
            recovered_frames,
        })
    }
}

impl Playback {
    pub const RATE: u32 = 48_000;
    pub const CHANNELS: usize = 2;

    /// Writes interleaved float stereo. Returns a frame count, zero at EOF.
    pub fn read(&mut self, buffer: &mut [f32]) -> Result<usize> {
        if buffer.is_empty() || buffer.len() > 65536 || !buffer.len().is_multiple_of(Self::CHANNELS)
        {
            return Err(FORMAT);
        }
        buffer.fill(0.);
        let mut size = 0;
        let buffer = if let Some(left) = &mut self.recovered_frames {
            let count = (*left).min((buffer.len() / 2) as u64);
            if count == 0 {
                return Ok(0);
            }
            *left -= count;
            size = count as usize * 2;
            &mut buffer[..size]
        } else {
            buffer
        };
        for source in self.sources.iter_mut().flatten() {
            size = size.max(source.mix(buffer)?);
        }
        let gain = 1. / self.sources.len() as f32;
        for value in &mut buffer[..size] {
            *value = sample(*value * gain);
        }
        Ok(size / Self::CHANNELS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::export::{Wave, create_folder};
    use std::fs;

    fn render(mut source: Source) -> Vec<f32> {
        let mut data = [0.; 2048];
        let mut output = Vec::new();
        loop {
            let n = source.mix(&mut data).unwrap();
            if n == 0 {
                return output;
            }
            output.extend_from_slice(&data[..n]);
            data.fill(0.);
        }
    }

    #[test]
    #[ignore = "writes and removes 55 MiB of synthetic audio"]
    fn wav_rollover_and_seeks_sound_like_one_uninterrupted_signal() {
        let folder = create_folder(&std::env::temp_dir()).unwrap();
        let signal: Vec<_> = (0..8000)
            .map(|n| 0.5 * (std::f32::consts::TAU * (n * 337 % 8000) as f32 / 8000.).cos())
            .collect();
        let mut parts = Wave::new(&folder, 0, 8000, 1).unwrap();
        for _ in 0..3601 {
            parts.write(&signal).unwrap();
        }
        parts.finish().unwrap();
        let mut single = Wave::new(&folder, 1, 8000, 1).unwrap();
        single.write(&signal.repeat(2)).unwrap();
        single.finish().unwrap();

        let reference = render(Source::recorded(&folder, 1, 0, 1).unwrap());
        assert_eq!(reference.len(), 2 * 48_000 * 2);
        // Start in the first part, exactly on the split, and within the
        // first few milliseconds while the filter still needs prior PCM.
        for ms in [HOUR - 417, HOUR, HOUR + 1, HOUR + 5] {
            let output = render(Source::recorded(&folder, 0, ms, 2).unwrap());
            let offset = (ms - (HOUR - 1000)) as usize * 96;
            let expected = &reference[offset..];
            assert_eq!(output.len(), expected.len());
            assert!(output == expected, "discontinuity at {ms} ms");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn seeking_a_44100_hz_import_and_a_recording_preserves_the_exact_output_phase() {
        let folder = create_folder(&std::env::temp_dir()).unwrap();
        let path = folder.join(wave_name(0, 1));
        let mut wav = Wave::new(&folder, 0, 44100, 1).unwrap();
        let audio: Vec<_> = (0..44100 * 5)
            .map(|i| ((i * 37) % 997) as f32 / 500. - 1.)
            .collect();
        wav.write(&audio).unwrap();
        wav.finish().unwrap();
        let (index, _) = crate::studio::audio::decode_file(&path, None, |_, _, _| Ok(())).unwrap();
        let reference = render(Source::recorded(&folder, 0, 0, 1).unwrap());
        assert_eq!(reference.len(), 48000 * 5 * 2);
        for ms in [1, 747, 1000, 3277, 4998] {
            let expected = &reference[ms as usize * 96..];
            let saved = render(Source::recorded(&folder, 0, ms, 1).unwrap());
            let imported = render(Source::imported(&path, ms, &index).unwrap());
            assert!(saved == expected, "recording at {ms} ms");
            assert!(imported == expected, "import at {ms} ms");
        }
        fs::write(&path, b"replacement file").unwrap();
        assert!(Source::imported(&path, 2000, &index).is_err());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_declared_parts_play_and_missing_required_parts_fail_export() {
        use crate::studio::{AudioExport, Track, archive};
        let folder = create_folder(&std::env::temp_dir()).unwrap();
        let tracks = [Track {
            name: "Test".into(),
            language: "ru".into(),
        }];
        let mut wav = Wave::new(&folder, 0, 48000, 1).unwrap();
        wav.write(&[0.25; 4800]).unwrap();
        wav.finish().unwrap();
        let extra = folder.join(wave_name(0, 2));
        fs::copy(folder.join(wave_name(0, 1)), &extra).unwrap();
        archive::save(
            &folder,
            archive::NAME,
            Mode::Record,
            100,
            &tracks,
            &[],
            false,
        )
        .unwrap();
        {
            let project = Studio::open_project(&folder.join(archive::NAME)).unwrap();
            let mut player = project.playback(0, None).unwrap();
            let mut pcm = vec![0.; 16384];
            assert_eq!(player.read(&mut pcm).unwrap(), 4800);
            assert_eq!(player.read(&mut pcm).unwrap(), 0);
        }
        fs::remove_file(extra).unwrap();
        archive::save(
            &folder,
            "long.dicktator",
            Mode::Record,
            HOUR + 100,
            &tracks,
            &[],
            false,
        )
        .unwrap();
        let project = Studio::open_project(&folder.join("long.dicktator")).unwrap();
        assert!(AudioExport::default().run(&project, &folder, None).is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn seek_mix_solo_and_rollover_preserve_their_channels() {
        let folder = create_folder(&std::env::temp_dir()).unwrap();
        let mut a = Wave::new(&folder, 0, 48000, 2).unwrap();
        let mut b = Wave::new(&folder, 1, 16000, 1).unwrap();
        let stereo = [0.25, -0.25].repeat(24000);
        a.write(&vec![0.; 48000]).unwrap();
        a.write(&stereo).unwrap();
        b.write(&vec![0.5; 16000]).unwrap();
        a.finish().unwrap();
        b.finish().unwrap();
        {
            let mut player = Playback {
                sources: vec![
                    Some(Source::recorded(&folder, 0, 500, 1).unwrap()),
                    Some(Source::recorded(&folder, 1, 500, 1).unwrap()),
                ],
                recovered_frames: None,
            };
            let mut data = [0.; 1920];
            assert_eq!(player.read(&mut data).unwrap(), 960);
            assert!((data[200] - 0.375).abs() < 0.0001);
            assert!((data[201] - 0.125).abs() < 0.0001);
            assert!(player.read(&mut data[..7]).is_err());
        }
        fs::copy(folder.join(wave_name(0, 1)), folder.join(wave_name(0, 2))).unwrap();
        for (seek, expected) in [(500, 72000), (HOUR + 500, 24000)] {
            let mut player = Playback {
                sources: vec![Some(Source::recorded(&folder, 0, seek, 2).unwrap())],
                recovered_frames: None,
            };
            let mut data = [0.; 2002];
            let mut count = player.read(&mut data).unwrap();
            assert_eq!(data[..2], [0.25, -0.25]);
            loop {
                let frames = player.read(&mut data).unwrap();
                if frames == 0 {
                    break;
                }
                count += frames;
            }
            assert_eq!(count, expected);
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
