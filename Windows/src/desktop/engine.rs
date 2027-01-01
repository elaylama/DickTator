//! The model lives on one worker. Every gesture has its own audio and result
//! channels, so cancelling drops even a late result without reusing it.
use super::{
    audio::{Capture, DictationMic},
    driver::Watch,
};
use crate::interface::tr;
use crate::recognition;
use std::{
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const MIN_HOLD: Duration = Duration::from_millis(180);

pub enum Event {
    Listening,
    Level(u8),
    Preview(Option<&'static str>, Option<String>),
    Released(Duration),
    Finished(String, Option<&'static str>),
    Error(&'static str),
}

// A detector may settle on a language before its first words, or update
// both in one push. Never perturb the decoder's input or final text.
#[derive(Default)]
struct Preview {
    language: Option<&'static str>,
    text: String,
}

impl Preview {
    fn update(&mut self, language: Option<&'static str>, text: Option<String>) -> Option<Event> {
        let language = language.filter(|&code| Some(code) != self.language);
        // None carries no new text. Some("") explicitly retracts the
        // preceding partial, even when the language stays the same.
        let text = text.filter(|text| text != &self.text);
        if let Some(code) = language {
            self.language = Some(code);
        }
        if let Some(text) = &text {
            self.text.clone_from(text);
        }
        (language.is_some() || text.is_some()).then_some(Event::Preview(language, text))
    }
}

#[derive(Debug)]
pub(super) enum StartError {
    Model,
    Audio(&'static str),
}

// Cancellation must wake a decoder blocked on recv() even when the
// capture thread is stuck inside a driver. A strong sender on the UI
// would prevent the normal end-of-audio disconnect.
pub(super) struct Cancel {
    requested: AtomicBool,
    wake: Weak<SyncSender<Vec<f32>>>,
}

impl Cancel {
    fn new(tx: &Arc<SyncSender<Vec<f32>>>) -> Self {
        Self {
            requested: AtomicBool::new(false),
            wake: Arc::downgrade(tx),
        }
    }

    pub fn cancel(&self) {
        if !self.requested.swap(true, Ordering::AcqRel)
            && let Some(tx) = self.wake.upgrade()
        {
            // A full queue already wakes its reader.
            let _ = tx.try_send(Vec::new());
        }
    }
}

// RegisterHotKey does not deliver a key-up. Both existing observers (the
// capture worker and the active HUD tick) can see it, even if one stalls.
// Latch the first release so another press can never reopen this gesture.
struct Hold {
    started: Instant,
    last_down_ns: AtomicU64,
    released: OnceLock<Instant>,
    ticket: usize,
    pending: AtomicBool,
}

impl Hold {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            started: Instant::now(),
            last_down_ns: AtomicU64::new(0),
            released: OnceLock::new(),
            ticket: NEXT.fetch_add(1, Ordering::Relaxed),
            pending: AtomicBool::new(false),
        }
    }

    // There is at most one outstanding wake for a burst of content.
    // A failed post leaves the next event and the existing timer eligible.
    fn notify(&self, post: impl FnOnce(usize) -> bool) {
        if !self.pending.swap(true, Ordering::AcqRel) && !post(self.ticket) {
            self.pending.store(false, Ordering::Release);
        }
    }

    fn drain(&self, ticket: Option<usize>) -> bool {
        if ticket.is_some_and(|id| id != self.ticket) {
            return false;
        }
        // Clear before reading the channel, so a racing send can wake us.
        self.pending.swap(false, Ordering::AcqRel) || ticket.is_none()
    }

    fn observe(&self, down: bool, now: Instant) -> Option<Instant> {
        if let Some(&end) = self.released.get() {
            return Some(end);
        }
        if down {
            let ns = now.saturating_duration_since(self.started).as_nanos() as u64;
            self.last_down_ns.fetch_max(ns, Ordering::Relaxed);
            return self.released.get().copied();
        }
        // If neither observer ran for several polls, the return time of
        // a blocked driver isn't evidence that the key was still held.
        let last = self.started + Duration::from_nanos(self.last_down_ns.load(Ordering::Relaxed));
        let end = if now.saturating_duration_since(last) > Duration::from_millis(50) {
            last
        } else {
            now
        };
        Some(*self.released.get_or_init(|| end))
    }
}

pub struct Recording {
    events: Receiver<Event>,
    pub(super) cancelled: Arc<Cancel>,
    hold: Arc<Hold>,
    watch: Arc<Watch>,
}

impl Recording {
    pub fn drain(&self, ticket: Option<usize>) -> bool {
        self.hold.drain(ticket)
    }

    // Another non-repeating hotkey is also proof of key-up, even if the
    // capture thread was inside a slow device call when the key went up.
    pub fn release(&self) {
        self.observe_key(false);
    }

    pub fn observe_key(&self, down: bool) {
        self.hold.observe(down, Instant::now());
    }

    pub fn poll(&self) -> Option<Event> {
        if let Some(error) = self.watch.poll(false) {
            self.cancelled.cancel();
            return Some(Event::Error(error));
        }
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Event::Error(tr(
                "Распознавание прервано",
                "Transcription interrupted",
            ))),
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.cancelled.cancel();
    }
}

#[derive(Clone)]
struct Reports {
    tx: Sender<Event>,
    window: Option<usize>,
    hold: Arc<Hold>,
}

impl Reports {
    fn send(&self, event: Event) -> Result<(), mpsc::SendError<Event>> {
        // Levels can wait for the existing key/focus check. The message
        // carries no pointers, audio or text, only the gesture's ticket.
        let wake = !matches!(event, Event::Level(_));
        self.tx.send(event)?;
        if wake && let Some(window) = self.window {
            self.hold.notify(|ticket| unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    window as _,
                    HUD,
                    ticket,
                    0,
                ) != 0
            });
        }
        Ok(())
    }
}

struct Job {
    language: &'static str,
    samples: Receiver<Vec<f32>>,
    events: Reports,
    cancelled: Arc<Cancel>,
}

pub const LOADED: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 10;
pub const HUD: u32 = LOADED + 1;

pub struct Engine {
    pub ready: Receiver<bool>,
    notify: Arc<OnceLock<usize>>,
    jobs: SyncSender<Job>,
}

impl Engine {
    pub fn load() -> Self {
        // One handoff while the worker finishes the preceding gesture.
        let (jobs, queue) = mpsc::sync_channel::<Job>(1);
        let (report, ready) = mpsc::channel();
        let notify = Arc::new(OnceLock::<usize>::new());
        let target = Arc::clone(&notify);
        thread::spawn(move || {
            let model = recognition::load();
            if report.send(model.is_ok()).is_ok()
                && let Some(&hwnd) = target.get()
            {
                // Only wake the window. The result stays on the typed channel.
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        hwnd as _, LOADED, 0, 0,
                    );
                }
            }
            let Ok(models) = model else {
                return;
            };
            'jobs: for job in queue {
                if job.cancelled.requested.load(Ordering::Acquire) {
                    continue;
                }
                let mut decoder = match recognition::dictation(&models, job.language) {
                    Ok(decoder) => decoder,
                    Err(reason) => {
                        let _ = job
                            .events
                            .send(Event::Error(crate::interface::diagnostic(reason)));
                        continue;
                    }
                };
                let mut preview = Preview {
                    language: dicktator_core::LANGUAGES
                        .contains(&job.language)
                        .then_some(job.language),
                    ..Preview::default()
                };
                while let Ok(pcm) = job.samples.recv() {
                    if job.cancelled.requested.load(Ordering::Acquire) {
                        break;
                    }
                    let draft = match decoder.try_push(&pcm) {
                        Ok(text) => text,
                        Err(reason) => {
                            let _ = job
                                .events
                                .send(Event::Error(crate::interface::diagnostic(reason)));
                            continue 'jobs;
                        }
                    };
                    if let Some(event) = preview.update(decoder.active_language(), draft) {
                        let _ = job.events.send(event);
                    }
                }
                if !job.cancelled.requested.load(Ordering::Acquire) {
                    let result = match decoder.try_finish() {
                        // A short utterance may only settle on RU or EN at key-up.
                        Ok((text, language)) => Event::Finished(text, language),
                        Err(reason) => Event::Error(crate::interface::diagnostic(reason)),
                    };
                    let _ = job.events.send(result);
                }
            }
        });
        Self {
            ready,
            jobs,
            notify,
        }
    }

    pub fn notify(&self, window: windows_sys::Win32::Foundation::HWND) {
        let _ = self.notify.set(window as usize);
    }

    pub fn start(
        &self,
        language: &'static str,
        device: DictationMic,
        held: impl Fn() -> bool + Send + 'static,
    ) -> Result<Recording, StartError> {
        let lease = device.reserve().map_err(StartError::Audio)?;
        let hold = Arc::new(Hold::new());
        let (tx, events) = mpsc::channel();
        let reports = Reports {
            tx,
            window: self.notify.get().copied(),
            hold: hold.clone(),
        };
        // At most 80 batches of ~50 ms. Abort instead of dropping words on overload.
        let (tx, samples) = mpsc::sync_channel(80);
        let tx = Arc::new(tx);
        let cancelled = Arc::new(Cancel::new(&tx));
        self.jobs
            .try_send(Job {
                language,
                samples,
                events: reports.clone(),
                cancelled: cancelled.clone(),
            })
            .map_err(|error| match error {
                mpsc::TrySendError::Disconnected(_) => StartError::Model,
                mpsc::TrySendError::Full(_) => StartError::Audio(tr(
                    "Дождись окончания распознавания и нажми ещё раз.",
                    "Wait for transcription to finish and press again.",
                )),
            })?;
        let watch = Arc::new(Watch::new());
        let recording = Recording {
            events,
            hold: hold.clone(),
            cancelled: cancelled.clone(),
            watch: watch.clone(),
        };
        thread::Builder::new()
            .name("dictation-capture".into())
            .spawn(move || {
                let result = record(
                    &device,
                    &hold,
                    held,
                    &cancelled.requested,
                    &tx,
                    &reports,
                    &watch,
                );
                // A short tap can immediately arm a pending key. Publish it only
                // once Stop, all COM drops and the reservation release are done.
                drop(lease);
                match watch.finish().and(result) {
                    Ok(elapsed) if elapsed < MIN_HOLD => {
                        cancelled.cancel();
                        let _ = reports.send(Event::Released(elapsed));
                    }
                    Err(reason) => {
                        cancelled.cancel();
                        let _ = reports.send(Event::Error(reason));
                    }
                    Ok(_) => {}
                }
                // Only drop the producer after publishing failure/cancellation.
                drop(tx);
            })
            .map_err(|_| {
                StartError::Audio(tr(
                    "Не удалось включить микрофон. Повтори попытку.",
                    "Could not start the microphone. Try again.",
                ))
            })?;
        Ok(recording)
    }
}

fn record(
    device: &DictationMic,
    hold: &Hold,
    held: impl Fn() -> bool,
    cancelled: &AtomicBool,
    samples: &SyncSender<Vec<f32>>,
    ui: &Reports,
    watch: &Watch,
) -> Result<Duration, &'static str> {
    fn device_error() -> &'static str {
        tr(
            "Проверь микрофон и разрешения в Windows",
            "Check your microphone and permissions in Windows",
        )
    }
    fn busy_error() -> &'static str {
        tr(
            "Не удалось обработать звук вовремя",
            "Audio could not be processed in time",
        )
    }
    let key_down = held;
    let cutoff = || {
        hold.released
            .get()
            .copied()
            .or_else(|| hold.observe(key_down(), Instant::now()))
    };
    let held = || cutoff().is_none() && watch.opening();
    let Some(mut capture) = Capture::open(device, || !cancelled.load(Ordering::Acquire) && held())
        .map_err(|error| {
            if error.code() == windows::Win32::Foundation::E_CHANGED_STATE {
                tr(
                    "Проверь микрофон и нажми ещё раз",
                    "Check your microphone and press again",
                )
            } else {
                device_error()
            }
        })?
    else {
        return Ok(Duration::ZERO);
    };
    watch.progress()?;
    let _ = ui.send(Event::Listening);
    let mut last = Instant::now();
    let mut pcm = Vec::with_capacity(960);
    let mut stereo = (capture.channels == 2).then(|| {
        (
            dicktator_core::studio::StereoSpeech::default(),
            Vec::with_capacity(1920),
        )
    });
    loop {
        // Stop independently of the HUD, e.g. during native move/resize.
        if cancelled.load(Ordering::Acquire) {
            return Ok(Duration::ZERO);
        }
        let released = cutoff().map(|end| end.saturating_duration_since(hold.started));
        let finish = released.is_some();
        if let Some(elapsed) = released {
            if elapsed >= MIN_HOLD {
                let _ = ui.send(Event::Released(elapsed));
            }
            capture.stop().map_err(|_| device_error())?;
            if cancelled.load(Ordering::Acquire) {
                return Ok(Duration::ZERO);
            }
            watch.progress()?;
        }
        if let Some((mixer, input)) = &mut stereo {
            input.clear();
            capture
                .read_with_cutoff(input, &cutoff)
                .map_err(|_| device_error())?;
            mixer.push(input, finish, &mut pcm);
        } else {
            capture
                .read_with_cutoff(&mut pcm, &cutoff)
                .map_err(|_| device_error())?;
        }
        watch.progress()?;
        if pcm.len() >= 800 || (finish && !pcm.is_empty()) {
            let rms = (pcm.iter().map(|v| v * v).sum::<f32>() / pcm.len() as f32).sqrt();
            let _ = ui.send(Event::Level((rms.sqrt() * 180.0).min(100.0) as u8));
            samples
                .try_send(std::mem::take(&mut pcm))
                .map_err(|_| busy_error())?;
            last = Instant::now();
        }
        if let Some(elapsed) = released {
            return Ok(elapsed);
        }
        if hold.released.get().is_some() {
            // A release inside GetBuffer still needs Stop + stereo flush.
            continue;
        }
        if last.elapsed() > Duration::from_secs(2) {
            // A stalled GetNextPacketSize can return zero, bypassing
            // the packet callback. Flush a released phrase in that case.
            if cutoff().is_some() {
                continue;
            }
            return Err(device_error());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_preserves_independent_and_simultaneous_language_and_draft_changes() {
        let mut preview = Preview::default();
        assert!(preview.update(None, Some(String::new())).is_none());
        assert!(matches!(
            preview.update(Some("ru"), None),
            Some(Event::Preview(Some("ru"), None))
        ));
        assert!(matches!(
            preview.update(Some("en"), Some("yes".into())),
            Some(Event::Preview(Some("en"), Some(text))) if text == "yes"
        ));
        assert!(preview.update(Some("en"), Some("yes".into())).is_none());
        assert!(matches!(
            preview.update(None, Some("yes!".into())),
            Some(Event::Preview(None, Some(text))) if text == "yes!"
        ));
        assert!(matches!(
            preview.update(Some("ru"), Some("yes!".into())),
            Some(Event::Preview(Some("ru"), None))
        ));
    }

    #[test]
    fn an_explicit_retraction_clears_the_last_draft_once_and_allows_it_to_return() {
        let mut preview = Preview::default();
        assert!(preview.update(None, Some(String::new())).is_none());
        assert!(preview.update(Some("ru"), Some("Слово".into())).is_some());
        assert!(preview.update(None, None).is_none());
        assert!(matches!(
            preview.update(None, Some(String::new())),
            Some(Event::Preview(None, Some(text))) if text.is_empty()
        ));
        assert!(preview.update(None, Some(String::new())).is_none());
        assert!(matches!(
            preview.update(Some("en"), Some("Слово".into())),
            Some(Event::Preview(Some("en"), Some(text))) if text == "Слово"
        ));
        assert!(matches!(
            preview.update(Some("ru"), Some(String::new())),
            Some(Event::Preview(Some("ru"), Some(text))) if text.is_empty()
        ));
    }

    #[test]
    fn a_wake_is_coalesced_and_cannot_drain_the_next_gesture() {
        let old = Hold::new();
        let new = Hold::new();
        new.notify(|_| false);
        new.notify(|ticket| ticket == new.ticket);
        new.notify(|_| panic!("posted twice for the same burst"));
        assert!(!new.drain(Some(old.ticket)));
        assert!(new.drain(Some(new.ticket)));
        assert!(!new.drain(Some(new.ticket)));
        new.notify(|_| true);
        assert!(new.drain(None));
        assert!(!new.drain(Some(new.ticket)));
        assert!(new.drain(None));
    }

    #[test]
    fn key_up_during_a_driver_stall_is_latched_across_a_fresh_press() {
        let hold = Hold::new();
        let last = hold.started + Duration::from_secs(1);
        let release = last + Duration::from_millis(20);
        assert_eq!(hold.observe(true, last), None);
        assert_eq!(hold.observe(false, release), Some(release));
        assert_eq!(
            hold.observe(true, last + Duration::from_secs(3)),
            Some(release)
        );
        assert_eq!(
            hold.observe(false, last + Duration::from_secs(4)),
            Some(release)
        );
    }

    #[test]
    fn if_both_key_observers_stall_use_the_last_confirmed_hold() {
        let hold = Hold::new();
        let last = hold.started + Duration::from_secs(2);
        assert_eq!(hold.observe(true, last), None);
        assert_eq!(hold.observe(true, last - Duration::from_millis(10)), None);
        assert_eq!(
            hold.observe(false, last + Duration::from_secs(1)),
            Some(last)
        );
    }

    #[test]
    fn key_up_before_capture_does_not_open_the_device() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let (notify, events) = mpsc::channel();
        let reports = Reports {
            tx: notify,
            window: None,
            hold: Arc::new(Hold::new()),
        };
        let cancelled = AtomicBool::new(false);
        let elapsed = record(
            &DictationMic::Selected("nonexistent".into()),
            &reports.hold,
            || false,
            &cancelled,
            &tx,
            &reports,
            &Watch::new(),
        )
        .unwrap();
        assert_eq!(elapsed, Duration::ZERO);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_short_release_allows_an_immediate_repeat_without_reusing_its_events() {
        // No model or device. A closed gate simulates key-up before COM.
        let (jobs, queue) = mpsc::sync_channel(1);
        let engine = Engine {
            ready: mpsc::channel().1,
            notify: Arc::default(),
            jobs,
        };
        let mic = || DictationMic::Selected("test-only".into());
        let timeout = Duration::from_secs(3);
        let old = engine.start("ru", mic(), || false).unwrap();
        let first = queue.recv_timeout(timeout).unwrap();
        assert!(matches!(
            old.events.recv_timeout(timeout),
            Ok(Event::Released(Duration::ZERO))
        ));
        assert!(first.cancelled.requested.load(Ordering::Acquire));

        let (resume, wait) = mpsc::channel();
        let new = engine
            .start("en", mic(), move || {
                let _ = wait.recv_timeout(timeout);
                false
            })
            .unwrap();
        let second = queue.recv_timeout(timeout).unwrap();
        drop(old);
        assert!(first.events.send(Event::Released(Duration::ZERO)).is_err());
        assert!(!second.cancelled.requested.load(Ordering::Acquire));
        second
            .events
            .send(Event::Preview(None, Some("new".into())))
            .unwrap();
        assert!(matches!(new.poll(), Some(Event::Preview(None, Some(text))) if text == "new"));
        resume.send(()).unwrap();
        assert!(matches!(
            new.events.recv_timeout(timeout),
            Ok(Event::Released(Duration::ZERO))
        ));
    }

    #[test]
    fn a_cancel_token_cannot_hold_a_finished_input_open_or_block_on_full_audio() {
        let (tx, rx) = mpsc::sync_channel(1);
        let tx = Arc::new(tx);
        let cancel = Cancel::new(&tx);
        tx.try_send(vec![0.5]).unwrap();
        cancel.cancel();
        assert!(cancel.requested.load(Ordering::Acquire));
        assert_eq!(rx.try_recv().unwrap(), vec![0.5]);
        cancel.cancel();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(tx);
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn dropping_a_recording_cancels_only_its_session() {
        let (samples, rx) = mpsc::sync_channel(1);
        let samples = Arc::new(samples);
        let cancelled = Arc::new(Cancel::new(&samples));
        let (old_tx, events) = mpsc::channel();
        let hold = Arc::new(Hold::new());
        let old = Recording {
            events,
            cancelled: cancelled.clone(),
            hold: hold.clone(),
            watch: Arc::new(Watch::new()),
        };
        old.release();
        assert!(hold.released.get().is_some());
        assert!(!cancelled.requested.load(Ordering::Acquire));
        let (_new_tx, other) = mpsc::channel::<Event>();
        drop(old);
        assert!(cancelled.requested.load(Ordering::Acquire));
        assert!(rx.try_recv().unwrap().is_empty());
        assert_eq!(Arc::strong_count(&samples), 1);
        assert!(
            old_tx
                .send(Event::Finished("late".into(), Some("en")))
                .is_err()
        );
        assert!(matches!(other.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }

    #[test]
    #[ignore = "feed a synthetic phrase to a virtual microphone"]
    fn microphone_to_text() {
        let engine = Engine::load();
        assert!(engine.ready.recv_timeout(Duration::from_secs(15)).unwrap());
        let lang = std::env::var("DICKTATOR_TEST_LANG").unwrap();
        let (lang, expected) = match lang.as_str() {
            "ru" => ("ru", "привет"),
            "en" => ("en", "hello"),
            _ => panic!("set DICKTATOR_TEST_LANG to ru or en"),
        };
        let now = Instant::now();
        let rec = engine
            .start(lang, DictationMic::Selected(String::new()), move || {
                now.elapsed() < Duration::from_secs(6)
            })
            .unwrap();
        assert!(matches!(rec.events.recv().unwrap(), Event::Listening));
        println!("listening");
        let mut draft = false;
        let mut signal = false;
        let mut released = false;
        loop {
            match rec.events.recv_timeout(Duration::from_secs(4)).unwrap() {
                Event::Error(e) => panic!("{e}"),
                Event::Preview(code, text) => {
                    draft |= text.is_some_and(|s| !s.is_empty());
                    assert!(code.is_none_or(|code| code == lang));
                }
                Event::Level(level) => signal |= level > 0,
                Event::Released(_) => released = true,
                Event::Finished(text, language) => {
                    assert_eq!(language, Some(lang));
                    assert!(released && signal && draft);
                    assert!(text.to_lowercase().contains(expected), "{text}");
                    break;
                }
                Event::Listening => unreachable!(),
            }
        }
    }
}
