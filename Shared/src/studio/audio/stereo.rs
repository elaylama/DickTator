//! Speech needs mono. An inverted copy in the other channel can turn an
//! otherwise clear voice into silence when averaged. Keep the original
//! channels for recording, playback, meters, waveforms and WAV export.
use super::sample;

/// Stateful stereo input for speech recognition. The default input rate
/// matches the 16 kHz stream supplied to the dictation engine.
pub struct StereoSpeech {
    window: usize,
    pending: Vec<[f32; 2]>,
}

impl Default for StereoSpeech {
    fn default() -> Self {
        Self::new(crate::SAMPLE_RATE)
    }
}

impl StereoSpeech {
    pub(super) fn new(rate: u32) -> Self {
        let window = (rate / 100) as usize;
        Self {
            window,
            pending: Vec::with_capacity(window),
        }
    }

    // Work in 10 ms windows on the input clock, independent of packet size.
    // A hard-panned voice or a mono mic exposed as stereo can have an
    // entirely empty channel. Do not halve that voice. For genuine stereo
    // prefer the sum unless opposite polarities attenuate it by over 20 dB.
    fn flush(&mut self, out: &mut Vec<f32>) {
        if let Some(silent) = (0..2).find(|&i| self.pending.iter().all(|frame| frame[i] == 0.)) {
            out.extend(self.pending.iter().map(|frame| frame[1 - silent]));
        } else {
            let (mut mid, mut side) = (0., 0.);
            for frame in &mut self.pending {
                let [l, r] = *frame;
                let (m, s) = ((l + r) * 0.5, (l - r) * 0.5);
                mid += m * m;
                side += s * s;
                *frame = [m, s];
            }
            let channel = usize::from(100. * mid < side);
            out.extend(self.pending.iter().map(|frame| frame[channel]));
        }
        self.pending.clear();
    }

    /// Append complete interleaved frames. Set end once to flush the final
    /// partial window on release or at end of file.
    pub fn push(&mut self, input: &[f32], end: bool, out: &mut Vec<f32>) {
        self.push_pairs(input.as_chunks::<2>().0.iter().copied(), end, out);
    }

    pub(crate) fn push_pairs(
        &mut self,
        pairs: impl ExactSizeIterator<Item = [f32; 2]>,
        end: bool,
        out: &mut Vec<f32>,
    ) {
        out.reserve(self.pending.len() + pairs.len());
        for [l, r] in pairs {
            self.pending.push([sample(l), sample(r)]);
            if self.pending.len() == self.window {
                self.flush(out);
            }
        }
        if end && !self.pending.is_empty() {
            self.flush(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Resampler;

    #[test]
    fn inverted_and_one_sided_stereo_match_mono_across_packets_and_flush_the_tail() {
        for rate in [8000, 16000, 44100, 48000, 192000] {
            let mono = (0..rate + 39)
                .map(|i| (i as f32 * 4000. / rate as f32).sin() * 0.5)
                .collect::<Vec<_>>();
            let expected = Resampler::new(rate, 1).unwrap().convert(&mono, true);
            for (left, right) in [(1., 1.), (1., -1.), (0., 1.), (1., 0.)] {
                let stereo = mono
                    .iter()
                    .flat_map(|&v| [left * v, right * v])
                    .collect::<Vec<_>>();
                let mut speech = Resampler::new(rate, 2).unwrap();
                let mut got = Vec::new();
                for chunk in stereo.chunks(334) {
                    got.extend(speech.convert(chunk, false));
                }
                got.extend(speech.convert(&[], true));
                assert_eq!(got.len(), expected.len());
                assert!(got == expected, "rate {rate}, channels {left} {right}");
            }
        }
    }

    #[test]
    fn only_an_entirely_silent_channel_is_excluded_from_the_mix() {
        let mut r = Resampler::new(16000, 2).unwrap();
        for (l, rgt, expected) in [
            (0.4, 0.2, 0.3),
            (0., 0.5, 0.5),
            (-0.25, 0., -0.25),
            (0.0001, 0.5, 0.25005),
            (0.4, -0.2, 0.1),
            (0., 0., 0.),
            (0.5, -0.475, 0.4875),
            (0.5, 0.5, 0.5),
        ] {
            let out = r.convert(&[l, rgt].repeat(160), false);
            assert_eq!(out.len(), 160);
            assert!(out.iter().all(|v| (v - expected).abs() < 1e-6));
        }
        // A packet boundary is not a mixing boundary. Both channels
        // contributed, even if the active side changed halfway through.
        assert!(r.convert(&[0., 0.25].repeat(80), false).is_empty());
        assert_eq!(r.convert(&[0.25, 0.].repeat(80), false), [0.125; 160]);
        assert!(r.convert(&[], true).is_empty());
    }

    #[test]
    fn playback_preserves_polarity_and_independent_channels() {
        let data = [0.8, -0.8].repeat(720);
        for (i, expected) in [0.8, -0.8].into_iter().enumerate() {
            let mut playback = Resampler::for_channel(48000, 2, 48000, Some(i)).unwrap();
            assert_eq!(playback.convert(&data, true), vec![expected; 720]);
        }
    }
}
