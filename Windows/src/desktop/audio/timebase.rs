//! Some virtual endpoints use a different epoch for both WASAPI clocks.
//! Check that independently. A single late GetBuffer is never evidence
//! that a packet belongs to the current recording interval.
use super::{Packet, qpc_now};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::S_OK,
        Media::Audio::{IAudioClient, IAudioClock},
    },
    core::Interface,
};

const TICKS_PER_SECOND: u64 = 10_000_000;
pub(super) const MAX_AGE: Duration = Duration::from_secs(30);
const MAX_TICKS: u64 = MAX_AGE.as_secs() * TICKS_PER_SECOND;
const PROBE_TICKS: u64 = TICKS_PER_SECOND / 50; // 20 ms

fn recent(ticks: u64, guard: Duration) -> bool {
    ticks <= MAX_TICKS && Duration::from_nanos(ticks * 100) <= guard
}

#[derive(Default)]
pub(super) enum Timebase {
    #[default]
    First,
    System,
    Separate {
        offset: u64,
        last: u64,
        next_frame: u64,
    },
}

pub(super) struct Stamp {
    pub(super) ticks: u64,
    pub(super) frame: u64,
    pub(super) frames: u32,
    pub(super) observed_at: Option<u64>,
}

impl Timebase {
    pub(super) fn separate(&self) -> bool {
        matches!(self, Self::Separate { .. })
    }

    // A silent endpoint may supply its very first timestamp only during
    // the final drain. Keep the stop reading for that first packet too.
    // System-clock streams need no extra readings after identification.
    pub(super) fn observe(
        &self,
        stopped: Option<super::Stopped>,
        now: impl FnOnce() -> Option<u64>,
    ) -> Option<u64> {
        if matches!(self, Self::System) {
            None
        } else {
            stopped.map_or_else(now, |s| s.observed_at)
        }
    }

    // Called only after releasing the buffer. Healthy devices never
    // request another COM service. The choice is fixed for this client.
    pub(super) fn packet(
        &mut self,
        stamp: Stamp,
        guard: Duration,
        client: &IAudioClient,
    ) -> Packet {
        self.check(stamp, guard, qpc_now, || reference(client))
    }

    fn check(
        &mut self,
        stamp: Stamp,
        mut guard: Duration,
        now: impl Fn() -> Option<u64>,
        reference: impl FnOnce() -> Option<u64>,
    ) -> Packet {
        let (current, offset, last, next_frame) = match *self {
            Self::System => return Packet::Timed(stamp.ticks),
            Self::First => {
                // Do not retry on a later packet, even if this probe fails.
                *self = Self::System;
                let Some(observed) = stamp.observed_at else {
                    return Packet::Invalid;
                };
                if observed.saturating_sub(stamp.ticks) <= MAX_TICKS {
                    return Packet::Timed(stamp.ticks);
                }
                let Some(before) = now().filter(|&t| t >= observed) else {
                    return Packet::Invalid;
                };
                let (Some(device), Some(after)) = (reference(), now()) else {
                    return Packet::Invalid;
                };
                // A fresh reading must agree with the packet but fall
                // outside the entire history accepted by Studio. Bound
                // the time spent on GetService, GetPosition and Release.
                if device < stamp.ticks
                    || before.saturating_sub(device) <= MAX_TICKS
                    || !matches!(after.checked_sub(before), Some(0..=PROBE_TICKS))
                {
                    return Packet::Invalid;
                }
                // Only the probe duration is uncertain. A blocked buffer
                // release or another device stopping before the probe
                // must not increase the age of the first packet.
                guard = guard.saturating_sub(Duration::from_nanos((after - before) * 100));
                (observed, before - device, 0, 0)
            }
            Self::Separate {
                offset,
                last,
                next_frame,
            } => {
                // Never substitute a reading from after ReleaseBuffer or
                // another device's Stop if the original read failed.
                let Some(current) = stamp.observed_at else {
                    return Packet::Invalid;
                };
                (current, offset, last, next_frame)
            }
        };
        // Equal timestamps occur on consecutive packets in one burst.
        // The stream-relative frame numbers must never overlap. Reject a
        // clock reset or a packet outside the conservative queue bound.
        let Some(next) = stamp.frame.checked_add(u64::from(stamp.frames)) else {
            return Packet::Invalid;
        };
        let delay = stamp
            .ticks
            .checked_add(offset)
            .and_then(|t| current.checked_sub(t));
        if stamp.ticks < last
            || stamp.frame < next_frame
            || !delay.is_some_and(|d| recent(d, guard))
        {
            return Packet::Invalid;
        }
        *self = Self::Separate {
            offset,
            last: stamp.ticks,
            next_frame: next,
        };
        // The offset proves freshness only. Do not use it for playback
        // alignment or to place samples across a pause or mute boundary.
        Packet::Untimed(Instant::now())
    }
}

fn reference(client: &IAudioClient) -> Option<u64> {
    // GetPosition can return S_FALSE for an imprecise reading. The generated
    // Result<()> treats that as success, so check the original HRESULT.
    unsafe {
        let clock: IAudioClock = client.GetService().ok()?;
        let (mut position, mut ticks) = (0, 0);
        let hr = (clock.vtable().GetPosition)(clock.as_raw(), &mut position, &mut ticks);
        (hr == S_OK).then_some(ticks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const GUARD: Duration = Duration::from_millis(400);
    const NOW: u64 = 64_599_085_533_225;
    const CLOCK: u64 = 35_481_505_798;

    fn sample(ticks: u64, frame: u64) -> Stamp {
        Stamp {
            ticks,
            frame,
            frames: 480,
            observed_at: Some(NOW),
        }
    }
    fn no_probe() -> Option<u64> {
        panic!("tried to recalibrate a running stream")
    }

    #[test]
    fn a_good_first_timestamp_locks_in_the_system_clock_without_com() {
        let mut clock = Timebase::default();
        for (n, t) in [NOW - 100_000, NOW - 100_000, NOW + 1, CLOCK]
            .into_iter()
            .enumerate()
        {
            let p = clock.check(sample(t, n as u64 * 480), GUARD, || Some(NOW), no_probe);
            // QueueClock::age still checks repeated, future and stale QPCs.
            assert!(matches!(p, Packet::Timed(value) if value==t));
        }
        assert!(!clock.separate());
        assert_eq!(clock.observe(None, no_probe), None);
        let mut future = Timebase::default();
        assert!(matches!(
            future.check(sample(NOW + 1, 0), GUARD, || Some(NOW), no_probe),
            Packet::Timed(_)
        ));
    }

    #[test]
    fn an_old_packet_alone_does_not_prove_a_different_timebase() {
        for (reference, after) in [
            (None, Some(NOW)),
            (Some(0), Some(NOW)),
            (Some(NOW), Some(NOW)),
            (Some(CLOCK - 1), Some(NOW)),
            (Some(CLOCK + 4_000_001), Some(NOW)),
            (Some(CLOCK + 4_000_000), Some(NOW + 1)),
            (Some(CLOCK), None),
            (Some(CLOCK), Some(NOW - 1)),
            (Some(CLOCK), Some(NOW + PROBE_TICKS + 1)),
        ] {
            let mut clock = Timebase::default();
            let first = Cell::new(true);
            let time = || {
                if first.replace(false) {
                    Some(NOW)
                } else {
                    after
                }
            };
            assert!(matches!(
                clock.check(sample(CLOCK, 0), GUARD, time, || reference),
                Packet::Invalid
            ));
            assert!(!clock.separate());
            assert!(matches!(
                clock.check(sample(NOW, 480), GUARD, || Some(NOW), no_probe),
                Packet::Timed(NOW)
            ));
        }
    }

    #[test]
    fn a_bad_first_read_never_enables_a_later_clock_switch() {
        let mut clock = Timebase::default();
        assert!(matches!(
            clock.check(sample(CLOCK, 0), GUARD, || None, no_probe),
            Packet::Invalid
        ));
        assert!(matches!(
            clock.check(sample(CLOCK, 480), GUARD, || Some(NOW), no_probe),
            Packet::Timed(CLOCK)
        ));
        let mut overflow = Timebase::default();
        assert!(matches!(
            overflow.check(sample(CLOCK, u64::MAX), GUARD, || Some(NOW), || Some(CLOCK)),
            Packet::Invalid
        ));
        assert!(!overflow.separate());
    }

    #[test]
    fn a_silent_source_can_calibrate_during_the_final_drain() {
        // The first three 10 ms packets became available just before
        // Stop. Drain after a delayed peer, then reject a future packet.
        for delay in [0, 6_000_000, 8_500_000] {
            let mut clock = Timebase::default();
            let stop = Some(super::super::Stopped {
                returned: Instant::now(),
                observed_at: clock.observe(None, || Some(NOW)),
            });
            for (i, delta) in [-300_000, -200_000, -100_000, 1].into_iter().enumerate() {
                let mut pkt = sample(CLOCK.checked_add_signed(delta).unwrap(), i as u64 * 480);
                pkt.observed_at = clock.observe(stop, no_probe);
                let result = clock.check(
                    pkt,
                    GUARD,
                    || Some(NOW + delay),
                    || {
                        assert_eq!(i, 0);
                        Some(CLOCK + delay)
                    },
                );
                assert_eq!(matches!(result, Packet::Untimed(_)), i < 3);
            }
        }
        let mut failed = Timebase::default();
        let mut pkt = sample(CLOCK, 0);
        pkt.observed_at = failed.observe(None, || None);
        assert!(matches!(
            failed.check(pkt, GUARD, no_probe, no_probe),
            Packet::Invalid
        ));
    }

    #[test]
    fn a_blocked_peer_or_release_cannot_expire_a_valid_tail() {
        // The first endpoint stops 1 ms after the request. A second
        // one then takes 600 ms to stop. Compare against the first
        // endpoint's own Stop without admitting future or stale frames.
        let stopped = NOW + 10_000;
        for (delta, accepted) in [
            (-100_000, true),
            (-3_990_000, true),
            (-4_000_000, false),
            (20_000, false),
        ] {
            let mut clock = Timebase::default();
            let mut first = sample(CLOCK - 5_000_000, 0);
            first.observed_at = clock.observe(None, || Some(NOW - 5_000_000));
            assert!(matches!(
                clock.check(
                    first,
                    GUARD,
                    || Some(NOW - 5_000_000),
                    || Some(CLOCK - 5_000_000)
                ),
                Packet::Untimed(_)
            ));
            let stop = Some(super::super::Stopped {
                returned: Instant::now(),
                observed_at: clock.observe(None, || Some(stopped)),
            });
            let mut last = sample(CLOCK.checked_add_signed(delta).unwrap(), 480);
            last.observed_at = clock.observe(stop, no_probe);
            let released = || Some(stopped + 6_000_000);
            assert_eq!(
                matches!(
                    clock.check(last, GUARD, released, no_probe),
                    Packet::Untimed(_)
                ),
                accepted
            );
        }
        let mut clock = Timebase::default();
        assert!(matches!(
            clock.check(sample(CLOCK, 0), GUARD, || Some(NOW), || Some(CLOCK)),
            Packet::Untimed(_)
        ));
        let mut next = sample(CLOCK + 100_000, 480);
        let failed = Some(super::super::Stopped {
            returned: Instant::now(),
            observed_at: None,
        });
        next.observed_at = clock.observe(failed, no_probe);
        assert!(matches!(
            clock.check(next, GUARD, no_probe, no_probe),
            Packet::Invalid
        ));
        let mut next = sample(CLOCK + 100_000, 480);
        next.observed_at = clock.observe(None, || Some(NOW + 200_000));
        assert!(matches!(
            clock.check(next, GUARD, || Some(NOW + 6_200_000), no_probe),
            Packet::Untimed(_)
        ));
    }

    #[test]
    fn a_separate_epoch_uses_queue_bounds_and_rejects_replays() {
        let mut clock = Timebase::default();
        // A burst can have multiple distinct frame positions at one tick.
        for (i, t) in [
            35_481_402_172,
            35_481_403_665,
            35_481_403_667,
            35_481_403_667,
        ]
        .into_iter()
        .enumerate()
        {
            let p = clock.check(
                sample(t, i as u64 * 480),
                GUARD,
                || Some(NOW),
                || {
                    assert_eq!(i, 0);
                    Some(CLOCK)
                },
            );
            assert!(matches!(p, Packet::Untimed(_)));
        }
        assert!(clock.separate());
        for (ticks, frame, now) in [
            (35_481_403_667, 1440, NOW),    // same packet
            (CLOCK, 1919, NOW),             // one overlapping frame
            (35_481_403_666, 1920, NOW),    // reversed time
            (CLOCK + 1, 1920, NOW),         // future
            (CLOCK, 1920, NOW + 4_000_001), // before the empty-queue bound
            (CLOCK, u64::MAX, NOW),
            (u64::MAX, 1920, NOW),
            (NOW, 1920, NOW), // changed clock origin
        ] {
            assert!(matches!(
                clock.check(
                    Stamp {
                        observed_at: Some(now),
                        ..sample(ticks, frame)
                    },
                    GUARD,
                    no_probe,
                    no_probe,
                ),
                Packet::Invalid
            ));
        }
        assert!(matches!(
            clock.check(
                Stamp {
                    observed_at: Some(NOW + 4_000_000),
                    ..sample(CLOCK, 1920)
                },
                GUARD,
                no_probe,
                no_probe
            ),
            Packet::Untimed(_)
        ));
        let mut output = Timebase::default();
        assert!(matches!(
            output.check(
                sample(35_521_177_975, 0),
                GUARD,
                || Some(NOW),
                || Some(35_521_303_200)
            ),
            Packet::Untimed(_)
        ));
    }
}
