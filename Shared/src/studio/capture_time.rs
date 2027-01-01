//! Pressure on a capture queue can delay a callback until Pause or Resume.
//! Keep the recent open intervals, never the audio from a paused interval.
//! The normal, continuously running path does not allocate history.
use super::Clock;
use std::{
    collections::VecDeque,
    ops::Range,
    time::{Duration, Instant},
};

pub(super) const MAX_AGE: Duration = Duration::from_secs(30);
// Limit the work even if a faulty shortcut keeps toggling a session.
pub(super) const MAX_INTERVALS: usize = 32;

struct Interval {
    start: Instant,
    stop: Instant,
    offset: Duration,
}

#[derive(Default)]
pub(super) struct History(VecDeque<Interval>);

impl Clock {
    pub(super) fn set_paused(&mut self, paused: bool) {
        self.transition(paused, self.cutoff().unwrap_or_else(Instant::now));
    }

    fn transition(&mut self, paused: bool, now: Instant) {
        match (paused, self.start) {
            (true, Some(start)) => {
                let intervals = &mut self.history.0;
                while intervals.len() >= MAX_INTERVALS
                    || intervals
                        .front()
                        .is_some_and(|i| now.saturating_duration_since(i.stop) > MAX_AGE)
                {
                    intervals.pop_front();
                }
                intervals.push_back(Interval {
                    start,
                    stop: now,
                    offset: self.before,
                });
                self.before += now.saturating_duration_since(start);
                self.start = None;
            }
            (false, None) => self.start = Some(now),
            _ => {}
        }
    }

    // A driver reports the timestamp of the first frame. Match the tolerance
    // of the real-time adapters. Untimed packets cannot reopen an interval.
    pub(super) fn valid_age(age: Option<Duration>, span: Duration) -> Option<Duration> {
        age.filter(|a| *a <= MAX_AGE && *a + Duration::from_millis(20) >= span)
    }

    // A packet lacking timestamps must be entirely newer than both the
    // last resume and this specific track's last unmute. Initial startup
    // may still use drivers that have never supplied a timestamp.
    pub(super) fn allows_untimed(&self, track: usize, now: Duration, delay: Duration) -> bool {
        let resume = self.history.0.back().map(|_| self.before);
        let boundary = resume.max(self.gains[track].last_unmute());
        boundary.is_none_or(|at| now.saturating_sub(at) >= delay)
    }

    /// Deliver only complete, unpaused frames, in capture order. One device
    /// block can straddle both Pause and Resume. Offsets exclude the gap.
    /// A false return means the destination rejected a slice. Stop at once.
    pub(super) fn deliver(
        &self,
        now: Instant,
        age: Option<Duration>,
        rate: u32,
        frames: usize,
        mut emit: impl FnMut(Range<usize>, Duration, Option<Duration>) -> bool,
    ) -> bool {
        if frames > 0
            && let Some(last) = self.history.0.back()
        {
            let span = Duration::from_secs_f64(frames as f64 / f64::from(rate));
            if let Some(first) = Self::valid_age(age, span).and_then(|age| now.checked_sub(age))
                && first < last.stop
            {
                let sample =
                    |at: Instant| at.saturating_duration_since(first).as_nanos() * u128::from(rate);
                for interval in &self.history.0 {
                    if interval.stop <= first {
                        continue;
                    }
                    let from = sample(interval.start).div_ceil(1_000_000_000);
                    if from >= frames as u128 {
                        break;
                    }
                    let to = (sample(interval.stop) / 1_000_000_000).min(frames as u128);
                    if to > from {
                        let stop = first + Duration::from_secs_f64(to as f64 / f64::from(rate));
                        let end = interval.offset + stop.saturating_duration_since(interval.start);
                        if !emit(from as usize..to as usize, end, Some(end)) {
                            return false;
                        }
                    }
                }
            }
        }
        let Some(start) = self.start else {
            return true;
        };
        let elapsed = now.saturating_duration_since(start);
        let (skip, end, device_end) = self.placement(elapsed, age, rate, frames);
        // Preserve zero-frame format announcements. A completely excluded
        // nonempty packet must not look like an input that produced sound.
        if frames > 0 && skip == frames {
            return true;
        }
        let end = match self.cutoff() {
            Some(limit) => end.min(self.before + limit.saturating_duration_since(start)),
            None => end,
        };
        emit(skip..frames, end, device_end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration as D;

    fn clock(start: Instant) -> Clock {
        Clock {
            start: Some(start),
            before: D::ZERO,
            end: None,
            gains: vec![],
            history: History::default(),
        }
    }

    fn segments(
        c: &Clock,
        now: Instant,
        age: Option<D>,
        rate: u32,
        frames: usize,
    ) -> Vec<(Range<usize>, D)> {
        let mut result = vec![];
        assert!(c.deliver(now, age, rate, frames, |range, end, _| {
            result.push((range, end));
            true
        }));
        result
    }

    #[test]
    fn driver_queue_must_be_clear_of_pause_and_per_track_mute() {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        c.gains = vec![super::super::Gain::new(100), super::super::Gain::new(0)];
        assert!(c.allows_untimed(0, ms(10), D::MAX));
        c.gains[1].set(100, ms(70));
        assert!(c.allows_untimed(0, ms(90), ms(400)));
        assert!(!c.allows_untimed(1, ms(90), ms(400)));
        c.transition(true, t + ms(200));
        c.transition(false, t + ms(900));
        assert!(!c.allows_untimed(0, ms(599), ms(400)));
        assert!(!c.allows_untimed(1, ms(599), ms(400)));
        assert!(c.allows_untimed(0, ms(600), ms(400)));
        assert!(c.allows_untimed(1, ms(600), ms(400)));
        c.gains[0].set(0, ms(620));
        c.gains[0].set(100, ms(650));
        assert!(!c.allows_untimed(0, ms(1049), ms(400)));
        assert!(c.allows_untimed(1, ms(1049), ms(400)));
        assert!(c.allows_untimed(0, ms(1050), ms(400)));
        assert!(!c.allows_untimed(0, ms(10000), D::MAX));
    }

    fn check_early_packet(resume: bool, cutoff: bool) {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        let offset = if cutoff { D::from_secs(3600) } else { D::ZERO };
        if resume {
            c.transition(true, t + offset + ms(100));
            c.transition(false, t + offset + ms(200));
        }
        let arrived = offset + ms(150);
        let now = t + arrived + if resume { ms(100) } else { D::ZERO };
        if cutoff {
            c.end = Some(std::sync::Arc::new(std::sync::OnceLock::from(now)));
        }
        let mut gain = super::super::Gain::new(100);
        gain.set(0, offset + ms(145));
        // A 10 ms stereo packet can be delivered slightly early. Its true
        // first frame is at 135, 148 or 142 ms on the active clock.
        let input: Vec<_> = (1..=160).flat_map(|i| [i as f32 / 256., -0.5]).collect();
        for (age, audible) in [(15, 160), (2, 0), (8, 48)] {
            let mut out = vec![];
            assert!(
                c.deliver(now, Some(ms(age)), 16_000, 160, |range, end, device_end| {
                    assert!(end <= arrived);
                    out.extend(gain.render(
                        &input[2 * range.start..2 * range.end],
                        2,
                        16_000,
                        end.min(arrived),
                        device_end,
                    ));
                    true
                })
            );
            assert_eq!(out.len(), input.len());
            assert_eq!(out.iter().filter(|&&v| v != 0.).count() / 2, audible);
            assert_eq!(out[..2 * audible], input[..2 * audible]);
            assert!(out[2 * audible..].iter().all(|&v| v == 0.));
        }
    }

    #[test]
    fn early_device_packet_preserves_mute_after_resume() {
        check_early_packet(true, false);
    }

    #[test]
    fn delayed_untimed_tail_is_placed_at_the_stop_request() {
        let start = Instant::now();
        let mut c = clock(start);
        let end = start + D::from_secs(2);
        c.end = Some(std::sync::Arc::new(std::sync::OnceLock::from(end)));
        // A 10 ms untimed packet trimmed by 1 ms at 48 kHz. A second
        // device holds up the final drain after this device stopped.
        for delay in [1, 601, 4001] {
            let mut frames = Vec::new();
            assert!(c.deliver(
                end + D::from_millis(delay),
                None,
                48_000,
                432,
                |range, at, stamp| {
                    frames.push((range, at, stamp));
                    true
                }
            ));
            assert_eq!(frames, [(0..432, D::from_secs(2), None)]);
        }
    }

    #[test]
    fn early_device_packet_preserves_mute_at_stop_cutoff() {
        check_early_packet(false, true);
        check_early_packet(true, true);
    }

    #[test]
    fn queued_frames_survive_pause_but_paused_frames_never_escape() {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        c.transition(true, t + ms(100));
        c.transition(true, t + ms(110));
        // The callback arrives during Pause. It holds 10 ms before the
        // boundary, then 10 ms of private audio.
        assert_eq!(
            segments(&c, t + ms(130), Some(ms(40)), 48_000, 960),
            [(0..480, ms(100))]
        );
        assert!(segments(&c, t + ms(130), None, 48_000, 960).is_empty());
        assert!(segments(&c, t + ms(130), Some(ms(20)), 48_000, 960).is_empty());
        // The same packet can instead arrive after the resume.
        c.transition(false, t + ms(200));
        c.transition(false, t + ms(215));
        assert_eq!(
            segments(&c, t + ms(240), Some(ms(150)), 48_000, 960),
            [(0..480, ms(100))]
        );
        assert!(segments(&c, t + ms(240), Some(ms(120)), 48_000, 960).is_empty());
        assert_eq!(
            segments(&c, t + ms(240), Some(ms(50)), 48_000, 960),
            [(480..960, ms(110))]
        );
    }

    #[test]
    fn one_device_block_can_cover_several_pause_boundaries() {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        for at in [100, 120] {
            c.transition(true, t + ms(at));
            c.transition(false, t + ms(at + 10));
        }
        let now = t + ms(160);
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let n = rate as usize / 100;
            assert_eq!(
                segments(&c, now, Some(ms(70)), rate, 5 * n),
                [
                    (0..n, ms(100)),
                    (2 * n..3 * n, ms(110)),
                    (4 * n..5 * n, ms(120)),
                ]
            );
        }
        let mut calls = 0;
        assert!(!c.deliver(now, Some(ms(70)), 16_000, 800, |_, _, _| {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
    }

    #[test]
    fn a_delayed_multichannel_packet_honors_pause_and_mixer_on_different_clocks() {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        c.gains = vec![super::super::Gain::new(100), super::super::Gain::new(100)];
        // Wall clock: listen 0..30, pause 30..50, listen 50..80,
        // pause 80..100, listen 100..120. Mixer commands have no pause time.
        c.transition(true, t + ms(30));
        c.transition(false, t + ms(50));
        c.transition(true, t + ms(80));
        c.transition(false, t + ms(100));
        c.gains[0].set(0, ms(20));
        c.gains[0].set(50, ms(40));
        c.gains[0].set(0, ms(60));
        c.gains[0].set(100, ms(70));
        for rate in [8000, 16000, 44100, 48000, 96000, 192000] {
            let n = rate as usize / 100;
            // Unique frame values let the check catch misplaced audio as
            // well as an incorrect number of zeroes.
            let input: Vec<_> = (0..12 * n)
                .flat_map(|i| {
                    let x = (i + 1) as f32 / (12 * n) as f32;
                    [x, -x]
                })
                .collect();
            for (track, gain) in c.gains.iter().enumerate() {
                let mut out = vec![];
                assert!(c.deliver(
                    t + ms(220),
                    Some(ms(220)),
                    rate,
                    12 * n,
                    |range, end, device_end| {
                        out.extend(gain.render(
                            &input[range.start * 2..range.end * 2],
                            2,
                            rate,
                            end,
                            device_end,
                        ));
                        true
                    }
                ));
                let mut expected = vec![];
                for i in [0, 1, 2, 5, 6, 7, 10, 11] {
                    let scale = match (track, i) {
                        (0, 2 | 5 | 10) => 0.,
                        (0, 6 | 7) => 0.5,
                        _ => 1.,
                    };
                    expected.extend(input[2 * n * i..2 * n * (i + 1)].iter().map(|x| x * scale));
                }
                assert_eq!(out.len(), expected.len());
                assert!(out == expected, "rate {rate}, track {track}");
            }
        }
    }

    #[test]
    fn partial_frames_at_both_edges_are_excluded_and_history_is_bounded() {
        let t = Instant::now();
        let ms = D::from_millis;
        let mut c = clock(t);
        c.transition(true, t + ms(21));
        // A buffer starts 1 ms before the session. At 44.1 kHz the start
        // and stop both bisect a frame.
        let data = segments(&c, t + ms(30), Some(ms(31)), 44_100, 1200);
        assert_eq!(data[0].0, 45..970);
        assert!(data[0].1 <= ms(21));
        for i in 1..=80 {
            c.transition(false, t + ms(i * 100));
            c.transition(true, t + ms(i * 100 + 50));
        }
        assert_eq!(c.history.0.len(), MAX_INTERVALS);
        assert!(segments(&c, t + ms(9000), Some(ms(9000)), 16_000, 160).is_empty());
        c.transition(false, t + ms(40_000));
        c.transition(true, t + ms(40_100));
        assert_eq!(c.history.0.len(), 1);
        assert!(segments(&c, t + ms(40_101), Some(ms(40_000)), 16_000, 160).is_empty());
    }
}
