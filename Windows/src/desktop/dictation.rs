//! Hold-to-talk and destination tracking for the main Windows message loop.
//! Audio and inference stay on the engine workers.
use super::{
    App, CANCEL, DICTATION_STOP, INTERRUPTED, Phase,
    audio::DictationMic,
    concealed, down,
    engine::{Event, MIN_HOLD, Recording, StartError},
    paint,
    settings::{KEYS, Settings},
    target::{Outcome, Target},
};
use crate::{
    interface::tr,
    recognition::{SPEECH_LANGUAGES, speech_index},
};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount64,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetForegroundWindow},
};

// WM_HOTKEY records a wrapping millisecond count when posted. Include
// queueing in the deadline. A press that sat in the queue during a
// synchronous paste no longer has a trustworthy destination.
fn press_budget(now: u64, posted: u32, completed: Option<u64>) -> Option<Duration> {
    const LIMIT_MS: u64 = 750;
    let age = (now as u32).wrapping_sub(posted) as u64;
    if age >= LIMIT_MS || completed.is_some_and(|finish| now.saturating_sub(finish) <= age) {
        return None;
    }
    Some(Duration::from_millis(LIMIT_MS - age))
}

#[test]
fn stale_hotkeys_cannot_cross_a_paste_or_restart_the_timeout_on_dispatch() {
    let now = (1_u64 << 32) + 10;
    assert_eq!(
        press_budget(now, u32::MAX, None),
        Some(Duration::from_millis(739))
    );
    assert_eq!(press_budget(now, 3, Some(now - 5)), None);
    assert_eq!(press_budget(now, 5, Some(now - 5)), None);
    assert!(press_budget(now, 6, Some(now - 5)).is_some());
    assert_eq!(press_budget(now, (now - 750) as u32, None), None);
    assert_eq!(
        press_budget(now, (now - 749) as u32, None),
        Some(Duration::from_millis(1))
    );
}

// A key-down may arrive just before the model or the preceding result.
// A continuously held key is not a new request. Only a second WM_HOTKEY
// can create a pending press, and an old press must never arm a new field.
pub(super) struct PendingPress {
    until: Instant,
    settings: Settings,
    window: HWND,
    field: Option<(Target, DictationMic)>,
}

impl PendingPress {
    fn capture(settings: &Settings, until: Instant) -> Option<Self> {
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return None;
        }
        let field = if settings.automatic {
            Target::for_pending_press()
                .map(|field| (field, DictationMic::deferred(&settings.device)))
        } else {
            // Manual mode never inspects the field.
            None
        };
        Some(Self {
            until,
            settings: settings.clone(),
            window,
            field,
        })
    }

    fn valid(&self, settings: &Settings, now: Instant, window: HWND, held: bool) -> bool {
        held && now < self.until && settings == &self.settings && self.window == window
    }

    fn current(&self, app: &App) -> bool {
        self.valid(
            &app.prefs,
            Instant::now(),
            unsafe { GetForegroundWindow() },
            app.accept_press(),
        ) && self.field.as_ref().is_none_or(|(field, _)| field.current())
    }
}

fn talk_held(settings: &Settings) -> bool {
    down(KEYS[settings.key].1)
        && ![VK_ESCAPE, VK_MENU, VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(down)
}

#[test]
fn a_deferred_press_expires_and_cannot_follow_a_switched_destination_or_mic() {
    let mut settings = Settings {
        language: 0,
        key: 0,
        device: "first".into(),
        automatic: false,
    };
    let until = Instant::now() + Duration::from_millis(750);
    let window = std::ptr::dangling_mut();
    let pending = PendingPress {
        until,
        settings: settings.clone(),
        window,
        field: None,
    };
    let now = until - Duration::from_millis(1);
    assert!(pending.valid(&settings, now, window, true));
    assert!(!pending.valid(&settings, until, window, true));
    assert!(!pending.valid(&settings, now, window, false));
    assert!(!pending.valid(&settings, now, std::ptr::null_mut(), true));
    settings.device = "second".into();
    assert!(!pending.valid(&settings, now, window, true));
}

pub(super) struct Gesture {
    released: bool,
    recording: Recording,
    target: Option<Target>,
}

impl App {
    fn notice(&mut self, title: &str, detail: &str, copy: Option<String>, detected: Option<&str>) {
        self.reset();
        self.ui.present(
            title,
            detail,
            detected.map_or(self.prefs.language, |code| speech_index(Some(code))),
            copy.is_some(),
            if copy.is_some() {
                paint::Indicator::Ready
            } else {
                paint::Indicator::Attention
            },
        );
        let seconds = if copy.is_some() { 30 } else { 4 };
        self.phase = Phase::Notice {
            copy,
            until: Instant::now() + Duration::from_secs(seconds),
        };
        self.timer(0);
    }

    fn accept_press(&self) -> bool {
        self.registered
            && !self.studio.streaming()
            && !self.quitting
            && !concealed()
            && !INTERRUPTED.get()
            && talk_held(&self.prefs)
    }

    fn retry_press(&mut self) {
        self.notice(
            tr("Нажми ещё раз", "Press again"),
            tr(
                "Говори, когда появится «Слушаю»",
                "Speak when you see Listening",
            ),
            None,
            None,
        );
    }

    pub(super) fn begin(&mut self, posted: u32) {
        if !self.accept_press() {
            return;
        }
        let Some(budget) = press_budget(unsafe { GetTickCount64() }, posted, self.completed) else {
            if let Phase::Active(gesture) = &self.phase {
                gesture.recording.release();
                self.pending = None;
            } else if matches!(self.phase, Phase::Ready) {
                self.retry_press();
            }
            return;
        };
        let until = Instant::now() + budget;
        if matches!(self.phase, Phase::Loading) {
            if self.pending.is_some() {
                self.reset();
            }
            self.poll_engine();
        }
        match &self.phase {
            Phase::Loading | Phase::Active(_) => {
                if let Phase::Active(gesture) = &self.phase {
                    gesture.recording.release();
                } else {
                    unsafe {
                        RegisterHotKey(self.ui.main, CANCEL, MOD_NOREPEAT, VK_ESCAPE as u32);
                    }
                }
                self.pending = PendingPress::capture(&self.prefs, until);
                if matches!(self.phase, Phase::Loading) {
                    let Some(press) = &self.pending else {
                        self.reset();
                        return;
                    };
                    self.ui.present(
                        tr("Подготовка модели…", "Loading model…"),
                        if press.field.is_some() {
                            tr("Дождись «Слушаю»", "Wait for Listening")
                        } else {
                            tr("Нажми ещё раз после загрузки", "Press again when ready")
                        },
                        self.prefs.language,
                        false,
                        paint::Indicator::Busy,
                    );
                    self.timer(20);
                }
            }
            Phase::Ready | Phase::Notice { .. } => self.start_recording(None),
            _ => {}
        }
    }

    pub(super) fn ready_after_work(&mut self, inserted: Option<&str>) {
        let repeat = self.pending.is_some() || matches!(self.phase, Phase::Active(_));
        // Keep Escape registered while a slow selection check can block.
        let next = self
            .pending
            .take()
            .filter(|press| press.current(self))
            .and_then(|mut press| {
                let (field, mic) = press.field.take()?;
                let field = field.resume(inserted)?;
                (!INTERRUPTED.get()).then_some((press, field, mic))
            });
        self.reset();
        // A native editor can block briefly. Check the deadline and key again
        // after confirming the destination, immediately before opening audio.
        if let Some((press, field, mic)) = next
            && press.current(self)
            && field.current()
        {
            self.start_recording(Some((field, mic)));
        } else if repeat && self.accept_press() {
            self.retry_press();
        }
    }

    fn start_recording(&mut self, deferred: Option<(Target, DictationMic)>) {
        self.studio.stop_playback(&self.ui);
        let (deferred, mic) = match deferred {
            Some((field, mic)) => (Some(field), mic),
            None => (None, DictationMic::Selected(self.prefs.device.clone())),
        };
        let key = KEYS[self.prefs.key].1;
        let language = self.prefs.language;
        let recording = match self
            .engine
            .start(SPEECH_LANGUAGES[language], mic, move || down(key))
        {
            Ok(recording) => recording,
            Err(StartError::Model) => {
                self.model_failed();
                return;
            }
            Err(StartError::Audio(error)) => {
                self.notice(
                    tr("Не удалось начать запись", "Could not start recording"),
                    error,
                    None,
                    None,
                );
                return;
            }
        };
        INTERRUPTED.set(false);
        DICTATION_STOP.replace(Some(recording.cancelled.clone()));
        unsafe {
            RegisterHotKey(self.ui.main, CANCEL, MOD_NOREPEAT, VK_ESCAPE as u32);
        }
        let target = if self.prefs.automatic {
            deferred.or_else(Target::capture)
        } else {
            None
        };
        self.phase = Phase::Active(Gesture {
            released: false,
            recording,
            target,
        });
        self.ui.busy(true);
        self.update_tray();
        self.ui.present(
            tr("Включаю микрофон…", "Starting microphone…"),
            tr("Esc — отменить", "Esc to cancel"),
            language,
            false,
            paint::Indicator::Busy,
        );
        self.timer(20);
    }

    pub(super) fn expire_pending_press(&mut self) {
        if self
            .pending
            .as_ref()
            .is_none_or(|press| press.current(self))
        {
            return;
        }
        if matches!(self.phase, Phase::Loading) && self.accept_press() {
            // The key is still down but this field is no longer eligible.
            // Retain the retry hint until key-up or model readiness.
            if let Some(press) = &mut self.pending
                && press.field.take().is_some()
            {
                self.ui
                    .draft(tr("Нажми ещё раз после загрузки", "Press again when ready"));
            }
        } else {
            self.pending = None;
            if matches!(self.phase, Phase::Loading) {
                self.reset();
            }
        }
    }

    pub(super) fn recording_events(&mut self, ticket: Option<usize>) {
        let Phase::Active(gesture) = &mut self.phase else {
            return;
        };
        if !gesture.recording.drain(ticket) {
            return;
        }
        if INTERRUPTED.get()
            || down(VK_ESCAPE)
            || down(VK_MENU)
            || down(VK_CONTROL)
            || down(VK_LWIN)
            || down(VK_RWIN)
        {
            self.reset();
            return;
        }
        if !gesture.released {
            gesture.recording.observe_key(down(KEYS[self.prefs.key].1));
        }
        if gesture.target.as_ref().is_some_and(|t| !t.current()) {
            gesture.target = None;
        }
        while let Some(event) = gesture.recording.poll() {
            match event {
                Event::Listening if !gesture.released => self
                    .ui
                    .heading(tr("Слушаю", "Listening"), paint::Indicator::Listening),
                Event::Level(level) if !gesture.released => self.ui.level(level),
                Event::Preview(language, text) => {
                    if let Some(code) = language {
                        self.ui.speech_badge(code);
                    }
                    if let Some(text) = text {
                        self.ui.draft(&text);
                    }
                }
                Event::Error(error) => {
                    self.notice(
                        tr("Не удалось записать речь", "Unable to record speech"),
                        error,
                        None,
                        None,
                    );
                    return;
                }
                Event::Released(duration) => {
                    if duration < MIN_HOLD {
                        self.ready_after_work(None);
                        return;
                    }
                    gesture.released = true;
                    self.ui
                        .heading(tr("Распознаю…", "Transcribing…"), paint::Indicator::Busy);
                    self.ui.level(0);
                }
                Event::Finished(text, language) if gesture.released => {
                    let target = gesture.target.take();
                    self.finish(target, text, language);
                    return;
                }
                _ => {}
            }
        }
    }

    fn finish(&mut self, target: Option<Target>, text: String, language: Option<&str>) {
        if text.is_empty() {
            if self.accept_press() {
                self.ready_after_work(None);
                return;
            }
            self.notice(
                tr("Не слышу речи", "No speech detected"),
                tr(
                    "Проверь выбранный микрофон и попробуй ещё раз.",
                    "Check the selected microphone and try again.",
                ),
                None,
                None,
            );
            return;
        }
        let spaced = target
            .as_ref()
            .filter(|t| t.separate(&text))
            .map(|_| format!(" {text}"));
        let insertion = spaced.as_deref().unwrap_or(&text);
        let outcome = target.map_or(Outcome::Manual, |t| t.insert(insertion));
        if outcome == Outcome::Inserted {
            self.ready_after_work(Some(insertion));
            return;
        }
        let title = if outcome == Outcome::Verify {
            tr("Проверь вставку", "Check pasted text")
        } else if self.accept_press() {
            // A new capture would discard the only copy of the last result.
            tr("Скопируй и повтори", "Copy and press again")
        } else {
            tr("Текст готов", "Text ready")
        };
        let detail = crate::recognition::suffix(&text, 120).to_owned();
        self.notice(title, &detail, Some(text), language);
    }
}
