use crate::interface::tr;
mod activation;
mod audio;
mod dictation;
mod discovery;
mod driver;
mod editor;
mod engine;
mod files;
mod layout;
mod loopback;
#[cfg(test)]
mod packaged;
mod paint;
mod playback;
mod process;
mod project;
mod session;
mod settings;
mod target;
mod transcript;
mod ui;
mod workspace;

use crate::recognition::{AUTO_INDEX, speech_label};
use dictation::{Gesture, PendingPress};
use engine::Engine;
use layout::{CAP_CLOSE, CAP_PAUSE, DICTATION, FILE, PROCESS, RECORD, START, TYPED};
use settings::{KEYS, Settings};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use std::{process::ExitCode, ptr::null_mut, sync::mpsc::TryRecvError, time::Instant};
use ui::*;
use workspace::Workspace;

// A modal system loop may deliver a message straight to the dialog. The
// callbacks only latch cancellation and never borrow App reentrantly.
type StopFlag = Arc<AtomicBool>;
thread_local! {
    static INTERRUPTED: Cell<bool> = const { Cell::new(false) };
    static SUSPENDED: Cell<bool> = const { Cell::new(false) };
    static HOLDS: Cell<u8> = const { Cell::new(0) };
    static DICTATION_STOP: RefCell<Option<Arc<engine::Cancel>>> = const { RefCell::new(None) };
    static CAPTURE_STOP: RefCell<Option<Arc<std::sync::OnceLock<Instant>>>> = const { RefCell::new(None) };
    static PLAYBACK_STOP: RefCell<Option<StopFlag>> = const { RefCell::new(None) };
}

fn interrupt() {
    INTERRUPTED.set(true);
    DICTATION_STOP.with_borrow(|flag| {
        if let Some(stop) = flag {
            stop.cancel();
        }
    });
}
#[derive(Clone, Copy)]
enum Hold {
    Sleep = 1,
    Lock = 2,
    Disconnect = 4,
}

fn concealed() -> bool {
    SUSPENDED.get() || HOLDS.get() != 0
}

fn suspend(reason: Hold) {
    interrupt();
    activation::take();
    SUSPENDED.set(true);
    HOLDS.set(HOLDS.get() | reason as u8);
    PLAYBACK_STOP.with_borrow(|flag| {
        if let Some(stop) = flag {
            stop.store(true, Ordering::Release);
        }
    });
    CAPTURE_STOP.with_borrow(|flag| {
        if let Some(stop) = flag {
            stop.get_or_init(Instant::now);
        }
    });
}

fn resume(reason: Hold) {
    HOLDS.set(HOLDS.get() & !(reason as u8));
}

#[test]
fn waking_or_reconnecting_does_not_unlock_the_editor() {
    suspend(Hold::Lock);
    suspend(Hold::Sleep);
    suspend(Hold::Disconnect);
    SUSPENDED.set(false);
    resume(Hold::Sleep);
    resume(Hold::Disconnect);
    assert!(concealed());
    resume(Hold::Lock);
    assert!(!concealed());
    INTERRUPTED.set(false);
}

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{SystemInformation::GetTickCount64, Threading::CreateMutexW},
        UI::{
            Input::KeyboardAndMouse::*,
            Shell::{NIM_ADD, NIM_MODIFY},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

struct Com;
impl Com {
    fn worker() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

const TALK: i32 = 1;
const CANCEL: i32 = 2;
const TIMER: usize = 42;

fn down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}

// A repeated Enter may arrive after Ctrl has been released. Passing that
// repeat to IsDialogMessageW can hide Studio (IDOK), stop a new recording
// or insert a newline. A fresh keydown resets the latch even if focus
// changed and we never received the previous keyup.
#[derive(Default)]
struct ProcessingShortcut {
    held: bool,
}

impl ProcessingShortcut {
    fn swallow_enter(&mut self, repeated: bool, shortcut: bool, field: i32) -> bool {
        if !repeated {
            self.held = shortcut;
        }
        // Search is live. Enter in its single-line edit must not trigger IDOK.
        repeated && (self.held || shortcut) || !shortcut && field == layout::QUERY
    }
}

#[test]
fn releasing_ctrl_first_keeps_the_repeated_enter_out_of_the_dialog() {
    let mut key = ProcessingShortcut::default();
    assert!(!key.swallow_enter(false, true, TYPED));
    assert!(key.swallow_enter(true, true, TYPED));
    assert!(key.swallow_enter(true, false, IDOK));
    // A new, unmodified Enter still works in a multiline field.
    assert!(!key.swallow_enter(false, false, TYPED));
    assert!(!key.swallow_enter(true, false, TYPED));
    // Pressing Ctrl during an ordinary key repeat must not start capture.
    assert!(key.swallow_enter(true, true, TYPED));
    assert!(!key.swallow_enter(false, true, TYPED));
}

#[test]
fn enter_stays_in_search_but_buttons_and_multiline_edits_keep_their_keys() {
    let mut key = ProcessingShortcut::default();
    assert!(key.swallow_enter(false, false, layout::QUERY));
    assert!(key.swallow_enter(true, false, layout::QUERY));
    assert!(!key.swallow_enter(false, true, layout::QUERY));
    for id in [IDOK, HIDE, TEST, TYPED, layout::ORIGINAL, layout::TRANS] {
        assert!(!key.swallow_enter(false, false, id));
    }
}

enum Phase {
    Loading,
    Ready,
    Active(Gesture),
    Notice {
        copy: Option<String>,
        until: Instant,
    },
    Failed,
}

impl Phase {
    // TrackPopupMenu runs a nested message loop. A lock or the expiration
    // deadline can precede delivery of our next ordinary timer tick.
    fn copyable(&self, now: Instant) -> Option<(&str, Instant)> {
        match self {
            Self::Notice {
                copy: Some(text),
                until,
            } if now < *until && !concealed() => Some((text, *until)),
            _ => None,
        }
    }
}

#[test]
fn a_copy_command_cannot_outlive_its_notice_or_cross_a_session_transition() {
    let now = Instant::now();
    let until = now + std::time::Duration::from_secs(30);
    let phase = Phase::Notice {
        copy: Some("Test".into()),
        until,
    };
    assert_eq!(phase.copyable(now), Some(("Test", until)));
    assert_eq!(phase.copyable(until), None);
    assert_eq!(Phase::Notice { copy: None, until }.copyable(now), None);
    for reason in [Hold::Lock, Hold::Sleep, Hold::Disconnect] {
        suspend(reason);
        assert_eq!(phase.copyable(now), None);
        resume(reason);
        // The outer dispatch has not yet cleared the old notice.
        assert_eq!(phase.copyable(now), None);
        SUSPENDED.set(false);
        INTERRUPTED.set(false);
    }
}

struct App {
    ui: Ui,
    studio: Workspace,
    quitting: bool,
    engine: Engine,
    prefs: Settings,
    phase: Phase,
    pending: Option<PendingPress>,
    completed: Option<u64>,
    processing_enter: ProcessingShortcut,
    registered: bool,
    tray: bool,
    tray_display: Option<(String, Option<bool>)>,
    timer_ms: Cell<u32>,
}

impl App {
    fn new(mut ui: Ui, engine: Engine) -> Self {
        let prefs = Settings::load();
        ui.settings(&prefs);
        ui.set_devices(vec![], &prefs.device, true);
        ui.check(STARTUP, settings::startup());
        let studio = Workspace::new(&ui);
        let mut app = Self {
            studio,
            quitting: false,
            ui,
            prefs,
            engine,
            phase: Phase::Loading,
            pending: None,
            completed: None,
            processing_enter: ProcessingShortcut::default(),
            registered: false,
            tray: false,
            tray_display: None,
            timer_ms: Cell::new(0),
        };
        app.update_hotkey();
        app.update_tray();
        app.resting_status();
        app.engine.notify(app.ui.main);
        // The model may have won the race with UI creation. The timer is a
        // fallback for a missed wakeup or failed worker, never a startup delay.
        app.poll_engine();
        if matches!(app.phase, Phase::Loading) {
            app.timer(100);
        }
        app
    }

    fn update_hotkey(&mut self) {
        unsafe {
            UnregisterHotKey(self.ui.main, TALK);
            self.registered = !matches!(self.phase, Phase::Failed)
                && RegisterHotKey(
                    self.ui.main,
                    TALK,
                    MOD_NOREPEAT,
                    KEYS[self.prefs.key].1 as u32,
                ) != 0;
        }
    }

    fn model_failed(&mut self) {
        self.phase = Phase::Failed;
        // A failed worker cannot accept another gesture. Release the
        // global shortcut so it remains available to other applications.
        self.update_hotkey();
        self.reset();
        self.ui.show();
    }

    fn update_tray(&mut self) {
        let title = if matches!(self.phase, Phase::Active(_)) {
            tr("DickTator · Диктовка", "DickTator · Dictation").to_string()
        } else if let Some(status) = self.studio.status() {
            format!("DickTator · {status}")
        } else if matches!(self.phase, Phase::Failed) {
            tr("DickTator · Ошибка модели", "DickTator · Model error").to_string()
        } else if !self.registered {
            tr("DickTator · Клавиша занята", "DickTator · Key in use").to_string()
        } else {
            format!(
                "DickTator · {} · {}",
                speech_label(self.prefs.language),
                KEYS[self.prefs.key].0
            )
        };
        let badge = if matches!(self.phase, Phase::Active(_)) {
            Some(false)
        } else {
            self.studio.streaming().then(|| self.studio.paused())
        };
        if self.tray
            && self
                .tray_display
                .as_ref()
                .is_some_and(|(name, old)| name == &title && *old == badge)
        {
            return;
        }
        self.tray = (self.tray && self.ui.tray(NIM_MODIFY, &title, badge))
            || self.ui.tray(NIM_ADD, &title, badge);
        self.tray_display = Some((title, badge));
        if !matches!(self.phase, Phase::Active(_) | Phase::Loading) {
            self.resting_status();
        }
        if !self.tray {
            self.ui.ensure_taskbar();
        }
    }

    fn timer(&self, ms: u32) {
        let ms = if ms == 0 {
            let studio = self.studio.refresh_interval(self.ui.presented());
            if let Phase::Notice { until, .. } = &self.phase {
                let expiry = until
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 30_000) as u32;
                if studio == 0 {
                    expiry
                } else {
                    studio.min(expiry)
                }
            } else {
                studio
            }
        } else {
            ms
        };
        // Don't delay a pending tick every time a control sends WM_COMMAND.
        if self.timer_ms.get() == ms {
            return;
        }
        unsafe {
            if ms == 0 {
                KillTimer(self.ui.main, TIMER);
                self.timer_ms.set(0);
            } else if SetTimer(self.ui.main, TIMER, ms, None) != 0 {
                self.timer_ms.set(ms);
            }
        }
    }

    fn resting_status(&self) {
        use paint::Indicator::*;
        let (text, indicator) = match self.phase {
            Phase::Failed => return self.ui.model_error(),
            Phase::Loading => (tr("Подготовка модели…", "Loading model…"), Busy),
            _ if !self.registered => (tr("Клавиша занята", "Key in use"), Attention),
            _ if !self.tray => (tr("Трей недоступен", "Tray unavailable"), Attention),
            _ if self.studio.streaming() => (
                self.studio.status().unwrap_or(tr("Запись", "Recording")),
                if self.studio.paused() {
                    Busy
                } else {
                    Listening
                },
            ),
            _ => (tr("Можно диктовать", "Ready to dictate"), Ready),
        };
        self.ui.status(text, indicator);
        self.ui.dictation_hint(
            self.registered.then_some(KEYS[self.prefs.key].0),
            self.studio.streaming(),
        );
    }

    fn reset(&mut self) {
        if matches!(self.phase, Phase::Active(_)) {
            self.completed = Some(unsafe { GetTickCount64() });
        }
        self.pending = None;
        DICTATION_STOP.replace(None);
        INTERRUPTED.set(false);
        unsafe {
            UnregisterHotKey(self.ui.main, CANCEL);
        }
        self.ui.hide_overlay();
        self.ui.busy(false);
        if !matches!(self.phase, Phase::Loading | Phase::Failed) {
            self.phase = Phase::Ready;
        }
        self.timer(if matches!(self.phase, Phase::Loading) {
            100
        } else {
            0
        });
        self.resting_status();
        self.update_tray();
    }

    fn poll_engine(&mut self) {
        if !matches!(self.phase, Phase::Loading) {
            return;
        }
        let ok = match self.engine.ready.try_recv() {
            Ok(status) => status,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => false,
        };
        if ok {
            self.phase = Phase::Ready;
            self.ready_after_work(None);
        } else {
            self.model_failed();
        }
    }

    fn tick(&mut self) {
        self.expire_pending_press();
        self.recording_events(None);
        if self.studio.timer_needed() {
            let status = self.studio.status();
            self.studio.tick(&self.ui);
            if self.studio.status() != status {
                self.update_tray();
            }
            if matches!(
                self.phase,
                Phase::Ready | Phase::Failed | Phase::Notice { .. }
            ) {
                self.timer(0);
            }
        }
        if self.quitting && !self.studio.busy() {
            if self.studio.show_unsaved(&self.ui) {
                self.quitting = false;
                self.update_studio();
                return;
            }
            unsafe {
                PostQuitMessage(0);
            }
            return;
        }
        match &mut self.phase {
            Phase::Loading => self.poll_engine(),
            Phase::Notice { until, .. } => {
                if Instant::now() >= *until {
                    self.reset();
                } else {
                    self.timer(0);
                }
            }
            _ => {}
        }
    }

    fn update_studio(&mut self) {
        self.update_tray();
        if !matches!(self.phase, Phase::Active(_) | Phase::Loading) {
            self.timer(0);
        }
    }

    fn quit(&mut self) {
        if self.quitting || !self.studio.confirm_quit(&self.ui) {
            return;
        }
        self.quitting = true;
        self.reset();
        self.studio.finish_for_quit();
        if self.studio.busy() {
            self.timer(100);
        } else {
            unsafe {
                PostQuitMessage(0);
            }
        }
    }

    fn action(&mut self, id: i32, notification: u32) {
        match id {
            QUIT => self.quit(),
            _ if self.quitting => {}
            SHOW => {
                self.ui.show();
                self.studio.restore(&self.ui);
                self.update_studio();
            }
            DISMISS => self.reset(),
            COPY => {
                if let Some((text, _)) = self.phase.copyable(Instant::now()) {
                    if target::copy(self.ui.overlay, text) {
                        self.reset();
                    } else {
                        self.ui.heading(
                            tr("Буфер обмена занят. Повтори.", "Clipboard busy. Try again."),
                            paint::Indicator::Attention,
                        );
                    }
                }
            }
            // Studio has no visible default Done button. Only an explicit
            // close/minimize or Escape should hide it.
            IDOK if !layout::get().screen.compact => {}
            IDCANCEL if self.studio.cancel_connecting(&self.ui) => self.update_studio(),
            HIDE | IDOK | IDCANCEL => {
                if self.pending.is_some() || matches!(self.phase, Phase::Active(_)) {
                    self.reset();
                }
                self.studio.stop_playback(&self.ui);
                unsafe {
                    // A missing Explorer icon must never make a recording unreachable.
                    ShowWindow(self.ui.main, if self.tray { SW_HIDE } else { SW_MINIMIZE });
                }
                self.update_studio();
            }
            RECORD..=layout::TRAY_PAUSE
            | layout::AUTO_LANGUAGE..=layout::SOURCE_AUTO
            | CAP_PAUSE..=CAP_CLOSE
            | layout::EDIT..=layout::CUE_EN => {
                let dictating = matches!(self.phase, Phase::Active(_));
                self.studio.action(&self.ui, id, notification, dictating);
                self.update_studio();
            }
            _ if matches!(self.phase, Phase::Active(_)) => {}
            layout::OPEN_STUDIO | layout::OPEN_COMPACT => {
                if id == layout::OPEN_STUDIO {
                    self.studio.show_studio(&self.ui);
                } else {
                    self.studio.show_compact(&self.ui);
                }
                self.update_studio();
                self.ui.show();
            }
            PRIVACY => self.ui.privacy(),
            CLEAR => self.ui.clear_test(),
            TEST if notification == EN_CHANGE => self.ui.refresh_editor(),
            TEST if notification == EN_SETFOCUS || notification == EN_KILLFOCUS => {
                self.ui.repaint()
            }
            STARTUP => {
                if !settings::set_startup(self.ui.checked(STARTUP)) {
                    self.ui.check(STARTUP, settings::startup());
                    if !matches!(self.phase, Phase::Failed) {
                        self.ui.warning(
                            tr("Автозапуск", "Launch at sign-in"),
                            tr(
                                "Не удалось изменить автозапуск в Windows.",
                                "Could not change launch at sign-in in Windows.",
                            ),
                        );
                    }
                }
            }
            MIC if notification == CBN_DROPDOWN => self.studio.discover(&self.ui, false),
            KEY | MIC if notification != CBN_SELCHANGE => {}
            KEY | MIC | AUTO | RUSSIAN | ENGLISH | layout::SPEECH_AUTO => {
                match id {
                    layout::SPEECH_AUTO => self.prefs.language = AUTO_INDEX,
                    RUSSIAN => self.prefs.language = 0,
                    ENGLISH => self.prefs.language = 1,
                    KEY => {
                        if let Some(i) = self.ui.selection(KEY).filter(|&i| i < KEYS.len()) {
                            self.prefs.key = i;
                            self.update_hotkey();
                        }
                    }
                    MIC => {
                        if let Some(device) =
                            self.ui.selection(MIC).and_then(|i| self.ui.devices.get(i))
                        {
                            self.prefs.device = device.id.clone();
                        }
                    }
                    _ => self.prefs.automatic = self.ui.checked(AUTO),
                }
                self.ui.settings(&self.prefs);
                self.update_tray();
                self.resting_status();
                if !self.prefs.save() && !matches!(self.phase, Phase::Failed) {
                    self.ui.warning(
                        tr("Не сохранено", "Not saved"),
                        tr(
                            "Настройки действуют до перезапуска.",
                            "These settings apply until you restart DickTator.",
                        ),
                    );
                }
            }
            _ => {}
        }
    }

    fn open_file(&mut self, file: std::path::PathBuf) {
        if self.quitting || matches!(self.phase, Phase::Active(_)) {
            return;
        }
        let project = dicktator_core::studio::is_project(&file);
        if self.studio.file(file, &self.ui) && project {
            self.studio.action(&self.ui, PROCESS, 0, false);
        }
        self.update_studio();
    }

    fn dispatch(&mut self, msg: &MSG) -> bool {
        if SUSPENDED.replace(false) {
            if self.tray {
                unsafe {
                    ShowWindow(self.ui.main, SW_HIDE);
                }
            }
            self.reset();
            self.ui.clear_test();
            self.studio.suspend(&self.ui);
            self.update_studio();
        } else if INTERRUPTED.replace(false)
            && (self.pending.is_some() || matches!(self.phase, Phase::Active(_)))
        {
            self.reset();
        }
        if concealed() {
            // Keep draining already-started work, including explicit saves.
            // Discard queued commands and hotkeys until wake AND unlock.
            if msg.hwnd == self.ui.main && msg.message == WM_DROPFILES {
                let _ = files::dropped(msg.wParam as _);
                return true;
            }
            if matches!(
                msg.message,
                WM_HOTKEY | ACTION | TRAY | activation::OPEN_FILE | WM_KEYDOWN
            ) {
                return true;
            }
        } else if self.studio.resume(&self.ui) {
            self.update_studio();
        }
        if msg.message == WM_KEYDOWN
            && !matches!(self.phase, Phase::Active(_))
            && !self.quitting
            && unsafe { IsChild(self.ui.main, msg.hwnd) } != 0
        {
            if msg.wParam == VK_ESCAPE as usize && layout::get().screen.expanded {
                if self.studio.translating_selection() {
                    self.action(layout::SUGGEST, 0);
                    return true;
                }
                self.action(
                    if layout::get().screen.editing {
                        layout::DISCARD
                    } else {
                        layout::EXPAND
                    },
                    0,
                );
                return true;
            }
            // Use the modifiers of this queued key event, even if the
            // physical key has already been released on a busy machine.
            let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
            if msg.wParam == VK_RETURN as usize
                && self.processing_enter.swallow_enter(
                    msg.lParam & (1 << 30) != 0,
                    ctrl && self.studio.page != DICTATION,
                    unsafe { GetDlgCtrlID(msg.hwnd) },
                )
            {
                return true;
            }
            if !ctrl {
                return false;
            }
            if layout::get().screen.paged && matches!(msg.wParam as u16, VK_PRIOR | VK_NEXT) {
                self.studio
                    .move_page(&self.ui, msg.wParam == VK_NEXT as usize);
                return true;
            }
            if layout::get().screen.editing {
                let command = match msg.wParam {
                    0x53 => Some(layout::SAVE_COPY), // Ctrl+S
                    0xdb => Some(layout::PREVIOUS),  // Ctrl+[
                    0xdd => Some(layout::NEXT),      // Ctrl+]
                    _ => None,
                };
                if let Some(id) = command {
                    self.action(id, 0);
                    return true;
                }
            } else if msg.wParam == 0x4a
                && layout::get().screen.expanded
                && layout::get().screen.review
            {
                self.action(layout::LOCATE, 0);
                return true;
            } else if msg.wParam == 0x45
                && self.studio.page != DICTATION
                && self.studio.page != layout::TEXT
            {
                self.action(layout::EDIT, 0);
                return true;
            }
            if msg.wParam == 0x46 && self.studio.page != DICTATION {
                self.action(layout::FIND, 0);
                return true;
            }
            if (0x31..=0x35).contains(&msg.wParam) {
                self.action(RECORD + (msg.wParam - 0x31) as i32, 0);
                return true;
            }
            if msg.wParam == VK_RETURN as usize && self.studio.page != DICTATION {
                self.action(
                    if self.studio.page >= FILE {
                        PROCESS
                    } else {
                        START
                    },
                    0,
                );
                return true;
            }
            if msg.wParam == 0x41
                && matches!(
                    unsafe { GetDlgCtrlID(msg.hwnd) },
                    TYPED | layout::QUERY | layout::RESULT | layout::ORIGINAL | layout::TRANS
                )
            {
                unsafe {
                    SendMessageW(msg.hwnd, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
                }
                return true;
            }
        }
        if msg.hwnd != self.ui.main && msg.hwnd != self.ui.overlay && msg.hwnd != self.ui.caption {
            return false;
        }
        match msg.message {
            ACTION => self.action((msg.wParam & 0xffff) as i32, (msg.wParam >> 16) as u32),
            discovery::REQUEST => {
                self.studio.restore(&self.ui);
                self.update_studio();
            }
            discovery::READY => self.studio.devices_ready(&mut self.ui, &self.prefs.device),
            engine::LOADED => self.poll_engine(),
            engine::HUD if msg.hwnd == self.ui.main => self.recording_events(Some(msg.wParam)),
            RESET => {}
            WM_DROPFILES | activation::OPEN_FILE => {
                let file = if msg.message == WM_DROPFILES {
                    files::dropped(msg.wParam as _)
                } else {
                    activation::take()
                };
                if let Some(path) = file {
                    self.open_file(path);
                }
            }
            WM_HOTKEY if msg.wParam == TALK as usize => self.begin(msg.time),
            WM_HOTKEY if msg.wParam == CANCEL as usize => self.reset(),
            WM_TIMER if msg.wParam == TIMER => self.tick(),
            TRAY if !matches!(self.phase, Phase::Active(_)) => match msg.lParam as u32 {
                WM_LBUTTONUP => self.action(SHOW, 0),
                WM_RBUTTONUP => {
                    let id = self.ui.menu(
                        self.prefs.language,
                        self.studio.can_stop(),
                        self.studio.paused(),
                        self.studio.can_pause(),
                        self.phase.copyable(Instant::now()).map(|(_, until)| until),
                    );
                    if !concealed() {
                        if matches!(self.phase, Phase::Notice { until, .. } if Instant::now() >= until)
                        {
                            self.reset();
                        }
                        self.action(id, 0);
                    }
                }
                _ => {}
            },
            REFIT_PANEL => self
                .ui
                .refit_panel(msg.hwnd, self.studio.displayed_captions()),
            RESTYLE => {
                self.studio.restyle(&mut self.ui);
            }
            RESTORE_TRAY if msg.hwnd == self.ui.main => {
                self.tray = false;
                self.update_tray();
            }
            _ => return false,
        }
        true
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            KillTimer(self.ui.main, TIMER);
            UnregisterHotKey(self.ui.main, TALK);
            UnregisterHotKey(self.ui.main, CANCEL);
        }
    }
}

// Explorer passes one path for Open With or a drop on the executable.
// Only a project opens immediately. Media and subtitles still require
// choosing a language and explicitly starting the job in Files.
fn launch_file() -> Option<std::path::PathBuf> {
    let mut args = std::env::args_os().skip(1);
    let file = args.next()?;
    if args.next().is_some() || file.to_string_lossy().starts_with('-') {
        return None;
    }
    let path = std::path::absolute(file).ok()?;
    path.extension()?;
    Some(path)
}

fn run_loop() -> Result<(), ()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| ())?;
        let _com = Com;
        // Verify/load TinyASR while the UI thread prepares the native controls.
        let engine = Engine::load();
        let mut app = App::new(Ui::create().ok_or(())?, engine);
        let tray_only = std::env::args_os().nth(1).as_deref() == Some("--tray".as_ref());
        if let Some(file) = launch_file() {
            app.open_file(file);
        }
        if !tray_only || !app.registered {
            app.ui.show();
        }
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                0 => return Ok(()),
                -1 => return Err(()),
                _ => {}
            }
            if !app.dispatch(&msg) && IsDialogMessageW(app.ui.main, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub fn run() -> ExitCode {
    unsafe {
        let instance = CreateMutexW(null_mut(), 0, w!("Local\\DickTator.offline"));
        if !instance.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            // A forwarding copy can keep an error dialog open after the
            // original exits. Only the primary should keep the name alive.
            CloseHandle(instance);
            activation::activate(launch_file());
            return ExitCode::SUCCESS;
        }
        let ok = !instance.is_null() && run_loop().is_ok();
        if !instance.is_null() {
            CloseHandle(instance);
        }
        if ok {
            ExitCode::SUCCESS
        } else {
            MessageBoxW(
                null_mut(),
                ui_wide!(
                    "Не удалось запустить DickTator.",
                    "Unable to start DickTator."
                ),
                w!("DickTator"),
                MB_ICONERROR,
            );
            ExitCode::FAILURE
        }
    }
}
