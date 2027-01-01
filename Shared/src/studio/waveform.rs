//! A bounded overview of the actual audio, in track order. Keep only levels
//! in RAM. Older projects can rebuild it from their sibling WAV parts.
use super::{Control, Studio, audio, export, recovery};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    thread,
};

const POINTS: usize = 2048;
const HOUR: u64 = 3_600_000;
pub type Waveform = Vec<Vec<u8>>;

#[derive(Clone, Copy, Default)]
struct Bin {
    energy: f64,
    peak: f32,
}

impl Bin {
    fn level(self, n: u64) -> u8 {
        // Show both sustained voice and short transients. Keep absolute
        // levels comparable across tracks, including after a gain change.
        let rms = (self.energy / n.max(1) as f64).sqrt() as f32;
        ((rms * 1.6 + self.peak * 0.4).min(1.).sqrt() * 255.).round() as u8
    }
}

pub(super) struct Envelope {
    per_second: u64,
    width: u64,
    bins: Vec<Bin>,
    current: Bin,
    used: u64,
}

impl Envelope {
    pub(super) fn new(rate: u32, channels: usize) -> Self {
        let per_second = u64::from(rate) * channels as u64;
        Self {
            per_second,
            width: (per_second / 200).max(1),
            bins: Vec::new(),
            current: Bin::default(),
            used: 0,
        }
    }

    pub(super) fn push(&mut self, mut samples: &[f32]) {
        while !samples.is_empty() {
            let n = samples.len().min((self.width - self.used) as usize);
            for &sample in &samples[..n] {
                let value = audio::sample(sample).abs();
                self.current.peak = self.current.peak.max(value);
                self.current.energy += f64::from(value * value);
            }
            self.used += n as u64;
            samples = &samples[n..];
            if self.used == self.width {
                self.bins.push(std::mem::take(&mut self.current));
                self.used = 0;
                if self.bins.len() == 2 * POINTS {
                    for i in 0..POINTS {
                        let (a, b) = (self.bins[2 * i], self.bins[2 * i + 1]);
                        self.bins[i] = Bin {
                            energy: a.energy + b.energy,
                            peak: a.peak.max(b.peak),
                        };
                    }
                    self.bins.truncate(POINTS);
                    self.width *= 2;
                }
            }
        }
    }

    pub(super) fn finish(mut self, duration_ms: u64) -> Vec<u8> {
        let mut row = vec![0; POINTS];
        let total = self
            .per_second
            .saturating_mul(duration_ms)
            .div_ceil(1000)
            .max(1);
        let full = self.bins.len();
        if self.used > 0 {
            self.bins.push(self.current);
        }
        for (i, bin) in self.bins.into_iter().enumerate() {
            let samples = if i == full { self.used } else { self.width };
            let start = self.width * i as u64;
            if start >= total {
                break;
            }
            let first = start * POINTS as u64 / total;
            let end = ((start + samples).min(total) * POINTS as u64).div_ceil(total);
            let level = bin.level(samples);
            for point in &mut row[first as usize..end as usize] {
                *point = (*point).max(level);
            }
        }
        row
    }
}

impl Studio {
    /// Nonblocking. None while loading, an empty vector if no audio is
    /// available. Do not serialize these arrays on every status tick.
    pub fn waveform(&self) -> Option<Arc<Waveform>> {
        let c = &self.control;
        if c.waveform.get().is_none() && !c.restore_waveform.is_completed() {
            let view = self.snapshot();
            if !view.done {
                return None;
            }
            c.restore_waveform.call_once(|| {
                if let (Some(folder), Some(project)) = (view.folder, view.restored) {
                    restore(
                        c,
                        folder,
                        self.tracks.len(),
                        view.duration_ms,
                        project.recovery,
                    );
                } else {
                    let _ = c.waveform.set(Arc::default());
                }
            });
        }
        c.waveform.get().cloned()
    }
}

fn restore(
    control: &Arc<Control>,
    folder: PathBuf,
    tracks: usize,
    duration: u64,
    recovering: bool,
) {
    let weak = Arc::downgrade(control);
    let worker = thread::Builder::new()
        .name("studio-waveform".into())
        .spawn(move || {
            let result = scan(&weak, &folder, tracks, duration, recovering);
            if let Some(active) = weak.upgrade() {
                let _ = active.waveform.set(Arc::new(result.unwrap_or_default()));
            }
        });
    if worker.is_err() {
        let _ = control.waveform.set(Arc::default());
    }
}

fn scan(
    control: &Weak<Control>,
    folder: &Path,
    tracks: usize,
    duration: u64,
    recovering: bool,
) -> Option<Waveform> {
    let lengths = if recovering {
        recovery::ends(folder, tracks, duration)?
            .into_iter()
            .map(|frames| frames.div_ceil(48))
            .collect()
    } else {
        vec![duration; tracks]
    };
    let mut rows = Vec::with_capacity(tracks);
    let mut bytes = vec![0; 32_768];
    let mut block = Vec::with_capacity(16_384);
    for (i, length) in lengths.into_iter().enumerate() {
        let mut envelope = None;
        let mut format = None;
        for part in 1..=length.div_ceil(HOUR).max(1) {
            let file = folder.join(export::wave_name(i, part as usize));
            if control.strong_count() == 0 {
                return None;
            }
            let (spec, mut reader) = recovery::open_part(&file)?;
            if format.replace(spec).is_some_and(|old| old != spec) {
                return None;
            }
            let env = envelope
                .get_or_insert_with(|| Envelope::new(spec.sample_rate, spec.channels as usize));
            while reader.limit() != 0 {
                if control.strong_count() == 0 {
                    return None;
                }
                let n = bytes.len().min(reader.limit() as usize);
                reader.read_exact(&mut bytes[..n]).ok()?;
                block.clear();
                block.extend(
                    bytes[..n]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.),
                );
                env.push(&block);
            }
        }
        rows.push(envelope?.finish(duration));
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_positions_survive_compaction_arbitrary_packets_and_a_short_final_block() {
        let mut signal = vec![0.; 44_100 * 2 * 48];
        let half = signal.len() / 2;
        signal[half] = -1.;
        signal[half + 1] = 1.;
        *signal.last_mut().unwrap() = 0.4;
        let mut a = Envelope::new(44_100, 2);
        let mut b = Envelope::new(44_100, 2);
        a.push(&signal);
        for block in signal.chunks(517) {
            b.push(block);
        }
        assert!(a.bins.len() < POINTS * 2);
        let row = a.finish(48_000);
        assert_eq!(row, b.finish(48_000));
        assert!(row[POINTS / 2] > row[POINTS - 1]);
        assert!(row[POINTS - 1] > 0);
        assert!(row[..POINTS / 2 - 3].iter().all(|&v| v == 0));
    }

    #[test]
    fn short_recovered_track_keeps_its_silent_tail() {
        let mut env = Envelope::new(16000, 1);
        env.push(&[f32::NAN; 4000]);
        env.push(&[0.2; 4000]);
        let row = env.finish(1000);
        assert_eq!(row[0], 0);
        assert!(row[POINTS / 3] > 0);
        assert_eq!(row[POINTS / 2], 0);
    }
}
