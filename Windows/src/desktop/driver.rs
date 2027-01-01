//! A synchronous COM call may outlive the user's request. The MTA worker
//! keeps its reservation until every client has actually been dropped.
//! UI cancellation revokes permission to start, never the reservation.
use super::audio::Source;
use crate::interface::tr;
use std::{
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

pub(super) enum Access {
    DefaultProbe,
    Discovery,
    Automation,
    Capture { mic: Option<String>, output: bool },
}

impl Access {
    pub fn microphone(id: &str) -> Self {
        Self::Capture {
            mic: Some(id.into()),
            output: false,
        }
    }

    pub fn group(sources: &[Source]) -> Self {
        let mut mic = None;
        let mut output = false;
        for source in sources {
            match source {
                Source::Mic(id) if mic.is_none() => mic = Some(id.clone()),
                Source::Mic(_) => mic = Some(String::new()),
                _ => output = true,
            }
        }
        Self::Capture { mic, output }
    }

    pub fn reserve(self) -> Result<Arc<Self>, &'static str> {
        static ACTIVE: Mutex<Vec<Weak<Access>>> = Mutex::new(Vec::new());
        // Never wait for a worker on the UI thread. No lock is held during
        // COM calls, capture, or shutdown. Dropping a lease needs no lock.
        ACTIVE
            .try_lock()
            .ok()
            .and_then(|mut active| self.claim(&mut active))
            .ok_or_else(|| {
                tr(
                    "Источник ещё занят. Подожди или выбери другой.",
                    "Source still busy. Wait or select another input.",
                )
            })
    }

    fn claim(self, active: &mut Vec<Weak<Self>>) -> Option<Arc<Self>> {
        active.retain(|entry| entry.strong_count() != 0);
        let mut other_mics = 0;
        for other in active.iter().filter_map(Weak::upgrade) {
            match (&self, other.as_ref()) {
                (Self::DefaultProbe, Self::DefaultProbe)
                | (Self::Discovery, Self::Discovery)
                | (Self::Automation, Self::Automation) => return None,
                (
                    Self::Capture { mic, output },
                    Self::Capture {
                        mic: old,
                        output: old_output,
                    },
                ) => {
                    // System loopback includes every application. An unresolved
                    // default endpoint can alias any selected microphone.
                    if *output && *old_output {
                        return None;
                    }
                    if let (Some(a), Some(b)) = (mic, old) {
                        other_mics += 1;
                        // Allow a different named device, but repeated hotplug
                        // with new identifiers must not create unbounded workers.
                        if a.is_empty()
                            || b.is_empty()
                            || a.eq_ignore_ascii_case(b)
                            || other_mics >= 2
                        {
                            return None;
                        }
                    }
                }
                _ => {}
            }
        }
        let lease = Arc::new(self);
        active.push(Arc::downgrade(&lease));
        Some(lease)
    }
}

pub(super) fn cancelled_error() -> &'static str {
    tr("Запись отменена", "Recording cancelled")
}

const OPEN: Duration = Duration::from_secs(8);
const STALL: Duration = Duration::from_secs(5);

enum State {
    Connecting(Instant),
    Active(Instant),
    Failed(&'static str),
    Closed,
}

impl State {
    fn check(&mut self, now: Instant, cancel_opening: bool) -> Result<(), &'static str> {
        let reason = match *self {
            Self::Connecting(_) if cancel_opening => cancelled_error(),
            Self::Connecting(deadline) if now >= deadline => tr(
                "Источник не подключился вовремя. Проверь устройство.",
                "Audio connection timed out. Check the device.",
            ),
            Self::Active(deadline) if now >= deadline => tr(
                "Источник звука перестал отвечать. Запись прервана.",
                "Audio source stopped responding. Recording interrupted.",
            ),
            Self::Failed(error) => return Err(error),
            _ => return Ok(()),
        };
        *self = Self::Failed(reason);
        Err(reason)
    }
}

// Existing UI ticks and the owner's normal reads are the only observers.
// Deadlines apply to the driver, never to inference, file writes or edits.
pub(super) struct Watch(Mutex<State>);

impl Watch {
    pub fn new() -> Self {
        Self(Mutex::new(State::Connecting(Instant::now() + OPEN)))
    }

    pub fn poll(&self, cancel_opening: bool) -> Option<&'static str> {
        self.0
            .try_lock()
            .ok()?
            .check(Instant::now(), cancel_opening)
            .err()
    }

    pub fn opening(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.check(Instant::now(), false).is_ok() && matches!(*state, State::Connecting(_))
    }

    // Claim the transition to active after all Start calls. If the UI
    // already abandoned setup, a late callback cannot publish a session.
    pub fn progress(&self) -> Result<(), &'static str> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        state.check(now, false)?;
        if matches!(*state, State::Closed) {
            return Err(cancelled_error());
        }
        *state = State::Active(now + STALL);
        Ok(())
    }

    pub fn finish(&self) -> Result<(), &'static str> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.check(Instant::now(), false)?;
        *state = State::Closed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_cannot_multiply_drivers_or_reuse_a_pending_default() {
        let mut active = Vec::new();
        let first = Access::microphone("usb").claim(&mut active).unwrap();
        let probe = Access::DefaultProbe.claim(&mut active).unwrap();
        let scan = Access::Discovery.claim(&mut active).unwrap();
        let check = Access::Automation.claim(&mut active).unwrap();
        for _ in 0..100 {
            assert!(Access::microphone("").claim(&mut active).is_none());
            assert!(Access::microphone("USB").claim(&mut active).is_none());
            assert!(Access::DefaultProbe.claim(&mut active).is_none());
            assert!(Access::Discovery.claim(&mut active).is_none());
            assert!(Access::Automation.claim(&mut active).is_none());
        }
        assert_eq!(active.len(), 4);
        drop(check);
        assert!(Access::Automation.claim(&mut active).is_some());
        let other = Access::microphone("headset").claim(&mut active).unwrap();
        assert!(Access::microphone("third").claim(&mut active).is_none());
        let output = Access::group(&[Source::Speakers])
            .claim(&mut active)
            .unwrap();
        drop((first, other, probe, scan));
        let mixed = [Source::Mic("usb".into()), Source::Speakers];
        assert!(Access::group(&mixed).claim(&mut active).is_none());
        let default = Access::microphone("").claim(&mut active).unwrap();
        assert!(Access::microphone("usb").claim(&mut active).is_none());
        drop((output, default));
        assert!(Access::group(&mixed).claim(&mut active).is_some());
    }

    #[test]
    fn a_late_open_or_read_cannot_revive_a_timeout() {
        for state in [
            State::Connecting(Instant::now()),
            State::Active(Instant::now()),
        ] {
            let watch = Watch(Mutex::new(state));
            let reason = watch.poll(false).unwrap();
            assert!(!watch.opening());
            assert_eq!(watch.progress(), Err(reason));
            assert_eq!(watch.finish(), Err(reason));
        }
    }

    #[test]
    fn ui_poll_never_waits_and_stop_allows_an_active_stream_to_drain() {
        let watch = Watch::new();
        let lock = watch.0.lock().unwrap();
        assert_eq!(watch.poll(true), None);
        drop(lock);
        assert!(watch.opening());
        watch.progress().unwrap();
        assert_eq!(watch.poll(true), None);
        watch.finish().unwrap();
        assert!(!watch.opening());
        assert_eq!(watch.poll(false), None);
    }
}
