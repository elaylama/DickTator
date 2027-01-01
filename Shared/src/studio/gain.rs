//! Apply the mixer before either PCM or speech reaches a worker. Muting a
//! source keeps its clock running and replaces whole frames with silence.
use super::{
    audio,
    capture_time::{MAX_AGE, MAX_INTERVALS},
};
use std::{collections::VecDeque, time::Duration};

struct OpenInterval {
    start: Duration,
    stop: Duration,
    percent: u16,
}

pub(super) struct Gain {
    percent: u16,
    audible_from: Option<Duration>,
    // No allocation until this source is muted. Times on this clock already
    // exclude pauses. A level change alone does not close an interval.
    closed: VecDeque<OpenInterval>,
}

impl Gain {
    pub(super) fn new(percent: u16) -> Self {
        Self {
            percent,
            audible_from: None,
            closed: VecDeque::new(),
        }
    }

    pub(super) fn last_unmute(&self) -> Option<Duration> {
        self.audible_from
    }

    pub(super) fn set(&mut self, percent: u16, now: Duration) {
        if self.percent == 0 && percent != 0 {
            self.audible_from = Some(now);
        } else if self.percent != 0 && percent == 0 {
            let start = self.audible_from.unwrap_or_default();
            while self.closed.len() >= MAX_INTERVALS
                || self
                    .closed
                    .front()
                    .is_some_and(|w| now.saturating_sub(w.stop) > MAX_AGE)
            {
                self.closed.pop_front();
            }
            if start < now {
                self.closed.push_back(OpenInterval {
                    start,
                    stop: now,
                    percent: self.percent,
                });
            }
        }
        self.percent = percent;
    }

    /// Only a timestamp from the device can recover audio queued before
    /// Mute. Without it, never reopen a previous interval. If a timestamp
    /// is slightly ahead of arrival, require both clocks to allow the frame.
    pub(super) fn render(
        &self,
        samples: &[f32],
        channels: usize,
        rate: u32,
        arrived: Duration,
        timestamp: Option<Duration>,
    ) -> Vec<f32> {
        let frames = (samples.len() / channels) as u128;
        let latest = timestamp.unwrap_or(arrived);
        let earliest = latest.min(arrived);
        let at = |end: Duration, boundary: Duration| {
            end.saturating_sub(boundary).as_nanos() * u128::from(rate)
        };
        // Count back from the end. Round both edges toward the audible
        // interval so even a partial frame touching a mute remains silent.
        let from = |boundary| {
            frames.saturating_sub(at(earliest, boundary) / 1_000_000_000) as usize * channels
        };
        let mut pcm = mixed(samples, self.percent);
        let prefix = if self.percent == 0 {
            samples.len()
        } else if let Some(boundary) = self.audible_from {
            let n = from(boundary);
            pcm[..n].fill(0.);
            n
        } else {
            0
        };
        if prefix == 0 || timestamp.is_none() {
            return pcm;
        }
        for interval in self.closed.iter().rev() {
            let skip = at(latest, interval.stop).div_ceil(1_000_000_000);
            if skip >= frames {
                break;
            }
            let end = ((frames - skip) as usize * channels).min(prefix);
            let start = from(interval.start);
            if start < end {
                let input = &samples[start..end];
                let out = &mut pcm[start..end];
                if interval.percent == 100 {
                    out.copy_from_slice(input);
                } else {
                    let scale = f32::from(interval.percent) / 100.;
                    for (dst, src) in out.iter_mut().zip(input) {
                        *dst = audio::sample(*src * scale);
                    }
                }
            }
        }
        pcm
    }
}

fn mixed(samples: &[f32], percent: u16) -> Vec<f32> {
    match percent {
        0 => vec![0.; samples.len()],
        100 => samples.to_vec(),
        _ => {
            let scale = f32::from(percent) / 100.;
            samples.iter().map(|&v| audio::sample(v * scale)).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_preserves_frame_count_and_clamps_boosted_audio() {
        let stereo = [0.75, -0.75, 0.125, -0.25];
        assert_eq!(mixed(&stereo, 0), [0.; 4]);
        assert_eq!(mixed(&stereo, 50), [0.375, -0.375, 0.0625, -0.125]);
        assert_eq!(mixed(&stereo, 100), stereo);
        assert_eq!(mixed(&stereo, 200), [1., -1., 0.25, -0.5]);
        assert_eq!(mixed(&[f32::NAN, f32::INFINITY], 200), [0., 0.]);
    }

    #[test]
    fn unmute_keeps_the_tail_of_a_stereo_packet_and_respects_repeated_mutes() {
        let mut gain = Gain::new(0);
        let ms = Duration::from_millis;
        let stereo = [0.5, -0.5].repeat(480);
        gain.set(100, ms(105));
        gain.set(50, ms(106));
        for end in [95, 105] {
            assert_eq!(gain.render(&stereo, 2, 48000, ms(end), None), vec![0.; 960]);
        }
        let out = gain.render(&stereo, 2, 48000, ms(110), None);
        assert_eq!(&out[..480], &[0.; 480]);
        assert_eq!(&out[480..], [0.25, -0.25].repeat(240));
        gain.set(0, ms(115));
        assert_eq!(gain.render(&stereo, 2, 48000, ms(120), None), vec![0.; 960]);
        gain.set(100, ms(130));
        let mono = gain.render(&[0.5; 441], 1, 44100, ms(131), None);
        assert_eq!(&mono[..397], &[0.; 397]);
        assert_eq!(&mono[397..], &[0.5; 44]);
        assert_eq!(gain.render(&stereo, 2, 48000, ms(140), None), stereo);
    }

    #[test]
    fn timestamped_device_queue_keeps_both_sides_of_mute_at_their_own_levels() {
        let ms = Duration::from_millis;
        let mut gain = Gain::new(50);
        gain.set(0, ms(110));
        gain.set(0, ms(115));
        let stereo = [0.5, -0.75].repeat(1440);
        // Even when the UI still shows Mute, a trusted earlier block is safe.
        assert_eq!(
            gain.render(&stereo[..960], 2, 48000, ms(118), Some(ms(110))),
            [0.25, -0.375].repeat(480)
        );
        assert_eq!(
            gain.render(&stereo[..960], 2, 48000, ms(118), None),
            [0.; 960]
        );
        gain.set(200, ms(120));
        let pcm = gain.render(&stereo, 2, 48000, ms(250), Some(ms(130)));
        assert_eq!(pcm[..960], [0.25, -0.375].repeat(480));
        assert_eq!(pcm[960..1920], [0.; 960]);
        assert_eq!(pcm[1920..], [1., -1.].repeat(480));
        // A second mute must not erase the preceding open interval.
        gain.set(0, ms(135));
        gain.set(100, ms(140));
        let pcm = gain.render(&stereo, 2, 48000, ms(160), Some(ms(145)));
        assert_eq!(pcm[..480], [0.; 480]);
        assert_eq!(pcm[480..1920], [1., -1.].repeat(720));
        assert_eq!(pcm[1920..2400], [0.; 480]);
        assert_eq!(pcm[2400..], [0.5, -0.75].repeat(240));
    }

    #[test]
    fn partial_frames_and_untrusted_packets_do_not_cross_a_mute() {
        let ms = Duration::from_millis;
        let mut gain = Gain::new(100);
        gain.set(0, ms(101));
        gain.set(100, ms(109));
        // At 44.1 kHz both boundaries cut through a frame.
        let pcm = gain.render(&[0.5; 441], 1, 44100, ms(140), Some(ms(110)));
        assert_eq!(pcm[..44], [0.5; 44]);
        assert_eq!(pcm[44..397], [0.; 353]);
        assert_eq!(pcm[397..], [0.5; 44]);
        let no_clock = gain.render(&[0.5; 441], 1, 44100, ms(110), None);
        assert_eq!(no_clock[..397], [0.; 397]);
        assert_eq!(no_clock[397..], [0.5; 44]);
        // The hardware is ahead of arrival. Only a complete frame audible
        // under both estimates may be retained.
        let early = gain.render(&[0.5; 441], 1, 44100, ms(108), Some(ms(110)));
        assert_eq!(early[..44], [0.5; 44]);
        assert_eq!(early[44..], [0.; 397]);
    }

    #[test]
    fn muted_history_is_bounded_and_forgotten_audio_stays_silent() {
        let ms = Duration::from_millis;
        let mut gain = Gain::new(100);
        for i in 0..80 {
            gain.set(0, ms(100 * i + 50));
            gain.set(100, ms(100 * i + 75));
        }
        assert_eq!(gain.closed.len(), MAX_INTERVALS);
        let pcm = [0.5; 160];
        assert_eq!(
            gain.render(&pcm, 1, 16000, ms(8100), Some(ms(20))),
            [0.; 160]
        );
        assert_eq!(gain.render(&pcm, 1, 16000, ms(8100), Some(ms(7930))), pcm);
        gain.set(0, ms(41000));
        assert_eq!(gain.closed.len(), 1);
        assert_eq!(
            gain.render(&pcm, 1, 16000, ms(41000), Some(ms(7930))),
            [0.; 160]
        );
    }
}
