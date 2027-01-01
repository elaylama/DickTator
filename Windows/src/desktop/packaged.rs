//! Exercise the actual release app in a disposable Windows test profile.
//! Only address controls owned by the process we just launched. Never open
//! a capture device, simulate global hotkeys or touch the clipboard.
use super::{layout::*, ui::QUIT, wide};
use crate::interface::tr;
use std::{
    path::PathBuf,
    process::{Child, Command},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::{
        Controls::{EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LINESCROLL, EM_REPLACESEL, EM_SETSEL},
        Input::KeyboardAndMouse::IsWindowEnabled,
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

struct Instance(Child);

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait(description: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for {description}"
        );
        thread::sleep(Duration::from_millis(40));
    }
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

#[derive(Clone, Copy, Debug)]
enum Dialog {
    Main,
    Notice,
}

struct Window {
    dialog: Dialog,
    pid: u32,
    handle: HWND,
}
impl Window {
    unsafe extern "system" fn find(window: HWND, data: isize) -> i32 {
        // EnumWindows is synchronous and borrows this single local Window.
        let instance = unsafe { &mut *(data as *mut Self) };
        if owner(window) != instance.pid || unsafe { IsWindowVisible(window) == 0 } {
            return 1;
        }
        let main = unsafe { !GetDlgItem(window, TITLE).is_null() };
        let matches = match instance.dialog {
            Dialog::Main => main,
            // A one-button MessageBoxW returns IDOK, but the native
            // button can have IDCANCEL as its control ID. Match the
            // visible system button without guessing its numeric ID.
            Dialog::Notice => {
                let button =
                    unsafe { FindWindowExW(window, ptr::null_mut(), w!("Button"), ptr::null()) };
                !main && !button.is_null() && unsafe { IsWindowVisible(button) != 0 }
            }
        };
        if matches {
            instance.handle = window;
            return 0;
        }
        1
    }

    fn open(app: &mut Child, dialog: Dialog) -> Self {
        let mut window = Self {
            dialog,
            pid: app.id(),
            handle: ptr::null_mut(),
        };
        wait(&format!("the extracted app's {dialog:?} dialog"), || {
            assert!(
                app.try_wait().unwrap().is_none(),
                "Application exited during startup"
            );
            unsafe { EnumWindows(Some(Self::find), (&raw mut window) as isize) };
            !window.handle.is_null()
        });
        let mut caption = [0u16; 32];
        let n =
            unsafe { GetWindowTextW(window.handle, caption.as_mut_ptr(), caption.len() as i32) };
        assert_eq!(
            String::from_utf16_lossy(&caption[..n as usize]),
            "DickTator"
        );
        window
    }

    fn child(&self, id: i32) -> HWND {
        let handle = unsafe { GetDlgItem(self.handle, id) };
        assert_eq!(owner(handle), self.pid, "Missing control {id}");
        handle
    }
    fn send(&self, id: i32, message: u32, w: usize, l: isize) -> usize {
        let mut result = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                self.child(id),
                message,
                w,
                l,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            )
        };
        assert_ne!(ok, 0, "Unresponsive control {id}");
        result
    }
    fn text(&self, id: i32) -> String {
        let mut buffer = [0u16; 1024];
        let n = self.send(id, WM_GETTEXT, buffer.len(), buffer.as_mut_ptr() as isize);
        String::from_utf16_lossy(&buffer[..n])
    }
    fn click(&self, id: i32) {
        // Opening a project can still be reading cues when the file
        // window appears. Wait for the actual button, including creation.
        wait(&format!("enabled button {id}"), || unsafe {
            let h = GetDlgItem(self.handle, id);
            !h.is_null()
                && owner(h) == self.pid
                && IsWindowVisible(h) != 0
                && IsWindowEnabled(h) != 0
        });
        self.send(id, BM_CLICK, 0, 0);
    }
    fn notify(&self, message: u32, code: u32) {
        assert_eq!(owner(self.handle), self.pid);
        let mut result = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                self.handle,
                message,
                code as usize,
                0,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            )
        };
        assert_ne!(ok, 0, "Unresponsive window");
    }
    fn exit(&self, child: &mut Instance) {
        self.notify(WM_COMMAND, QUIT as u32);
        wait("clean exit", || child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
    }
    fn enter_text(&self, input: &str) {
        // WM_SETTEXT on a multiline Edit bypasses the user's EN_CHANGE path.
        let value = wide(input);
        self.send(TYPED, EM_SETSEL, 0, -1);
        self.send(TYPED, EM_REPLACESEL, 1, value.as_ptr() as isize);
        assert_eq!(self.text(TYPED), input);
    }
    fn translate(&self, input: &str, expected: &str) {
        self.enter_text(input);
        self.click(PROCESS);
        wait("offline translation", || {
            self.text(RESULT).to_lowercase().contains(expected)
                && unsafe { IsWindowEnabled(self.child(TYPED)) != 0 }
        });
        assert_eq!(self.text(MESSAGE), "");
    }
}

#[test]
#[ignore = "run from Windows CI with DICKTATOR_TEST_APP pointing at the extracted EXE"]
fn packaged_ui() {
    let app = PathBuf::from(std::env::var_os("DICKTATOR_TEST_APP").expect("Extract the ZIP first"));
    assert!(app.is_absolute() && app.file_name().unwrap() == "DickTator.exe");
    let mut child = Instance(Command::new(&app).spawn().unwrap());
    let ui = Window::open(&mut child.0, Dialog::Main);
    // Exercise the same commands that a close button, the native minimize
    // button and the notification icon send. No interaction with Explorer.
    let shown = |id| unsafe { IsWindowVisible(GetDlgItem(ui.handle, id)) != 0 };
    wait("compact dictation", || shown(OPEN_STUDIO) && shown(115));
    assert!(!shown(RECORD) && !shown(INPUT) && !shown(OPEN_COMPACT));
    assert_eq!(ui.text(OPEN_STUDIO), tr("Открыть студию", "Open Studio"));
    assert!(shown(SPEECH_AUTO) && shown(SPEECH_LABEL));
    assert_eq!(ui.text(SPEECH_AUTO), tr("Авто", "Auto"));
    assert_eq!(ui.text(SPEECH_LABEL), tr("Речь", "Speech"));
    for id in [RESULT, INPUT, TYPED, QUERY, SEEK] {
        assert!(
            unsafe { GetDlgItem(ui.handle, id).is_null() },
            "early Studio control {id}"
        );
    }
    for (message, command) in [(WM_CLOSE, 0), (WM_SYSCOMMAND, SC_MINIMIZE)] {
        ui.notify(message, command);
        wait("hidden in notification area", || unsafe {
            IsWindowVisible(ui.handle) == 0 || IsIconic(ui.handle) != 0
        });
        assert!(child.0.try_wait().unwrap().is_none());
        ui.notify(WM_COMMAND, super::ui::SHOW as u32);
        wait("same compact window back", || {
            shown(OPEN_STUDIO) && unsafe { IsIconic(ui.handle) == 0 }
        });
    }
    ui.click(OPEN_STUDIO);
    wait("Studio", || shown(OPEN_COMPACT) && shown(INPUT));
    for id in [TYPED, QUERY, SEEK] {
        assert!(
            unsafe { GetDlgItem(ui.handle, id).is_null() },
            "unused tool {id}"
        );
    }
    ui.click(TEXT);
    wait("translation input", || shown(TYPED));
    ui.enter_text("Keep this temporary text");
    ui.click(OPEN_COMPACT);
    wait("back to dictation", || shown(OPEN_STUDIO) && !shown(TYPED));
    ui.notify(WM_COMMAND, OPEN_STUDIO as u32);
    wait("previous workspace restored", || shown(TYPED));
    assert_eq!(ui.text(TYPED), "Keep this temporary text");
    println!("Compact launch, close and minimize, notification commands and previous workspace OK");
    for (page, title) in [
        (RECORD, tr("Запись", "Recording")),
        (LIVE, tr("Субтитры", "Captions")),
        (FILE, tr("Файлы", "Files")),
        (DICTATION, tr("Диктовка", "Dictation")),
        (TEXT, tr("Перевод", "Translation")),
    ] {
        ui.click(page);
        wait(title, || ui.text(TITLE) == title);
        if page == FILE {
            assert!(shown(SOURCE_AUTO));
        }
        if page == DICTATION {
            assert!(ui.text(119).contains(tr("памяти", "memory")) && ui.text(120).contains("WAV"));
        }
    }
    ui.enter_text("A short message.");
    wait("English source", || {
        ui.text(SWAP).starts_with(tr("С английского", "English to"))
    });
    ui.click(SWAP);
    wait("manual override", || {
        ui.text(SWAP).starts_with(tr("С русского", "Russian to"))
    });
    ui.click(AUTO_LANGUAGE);
    wait("automatic direction", || {
        ui.text(SWAP).starts_with(tr("С английского", "English to"))
    });
    ui.translate("Сегодня хорошая погода.", "weather");
    assert!(ui.text(SWAP).starts_with(tr("С русского", "Russian to")));
    ui.click(SWAP);
    wait("reusing the translation", || {
        ui.text(TYPED).to_lowercase().contains("weather")
    });
    ui.translate("The weather is nice today.", "погод");
    ui.click(CLEAR_TYPED);
    wait("clearing both fields", || {
        ui.text(RESULT).is_empty() && ui.text(TYPED).is_empty()
    });
    ui.click(SWAP);
    ui.exit(&mut child);
    files(&app);
    println!("Extracted app: all five pages, RU → EN, swap, EN → RU, clear and exit OK");
}

// Simulate a primary that exits before creating its window. While the
// forwarding copy's error is still visible, a new primary must start and
// receive Open With requests even when the notice is first in Z order.
fn open_through_notice(app: &std::path::Path, file: &std::path::Path) -> (Instance, Window) {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };
    let primary = unsafe {
        let handle = CreateMutexW(ptr::null(), 0, w!("Local\\DickTator.offline"));
        let status = GetLastError();
        assert!(!handle.is_null());
        let held = OwnedHandle::from_raw_handle(handle);
        assert_ne!(status, ERROR_ALREADY_EXISTS, "Use a clean test profile");
        held
    };
    let mut stale = Instance(Command::new(app).arg(file).spawn().unwrap());
    let notice = Window::open(&mut stale.0, Dialog::Notice);
    assert!(unsafe { GetDlgItem(notice.handle, TITLE).is_null() });
    drop(primary);

    let mut child = Instance(Command::new(app).spawn().unwrap());
    let ui = Window::open(&mut child.0, Dialog::Main);
    assert_eq!(owner(notice.handle), notice.pid);
    assert_ne!(
        unsafe {
            SetWindowPos(
                notice.handle,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
            )
        },
        0
    );
    let mut second = Instance(Command::new(app).arg(file).spawn().unwrap());
    wait("file forwarded past the earlier notice", || {
        second.0.try_wait().unwrap().is_some() && ui.text(TITLE) == tr("Файлы", "Files")
    });
    assert!(second.0.wait().unwrap().success());
    // The primary is now active. BM_CLICK can be ignored by an inactive
    // dialog, so close only our stale notice without changing foreground.
    assert_eq!(owner(notice.handle), notice.pid);
    assert_ne!(unsafe { PostMessageW(notice.handle, WM_CLOSE, 0, 0) }, 0);
    wait("earlier notice closed", || {
        stale.0.try_wait().unwrap().is_some()
    });
    assert!(stale.0.wait().unwrap().success());
    println!("Extracted app: opened the subtitle file past an older error notice");
    (child, ui)
}

fn files(app: &std::path::Path) {
    use std::fs;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("DickTator тест {}-{stamp}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let subtitles = root.join("Проверка субтитров.srt");
    let source = "1\r\n00:00:00,100 --> 00:00:00,900\r\nThe weather is nice today.\r\n";
    fs::write(&subtitles, source).unwrap();
    let launch = |file: &std::path::Path| {
        let mut child = Instance(Command::new(app).arg(file).spawn().unwrap());
        let ui = Window::open(&mut child.0, Dialog::Main);
        wait("a file selected at launch", || {
            ui.text(TITLE) == tr("Файлы", "Files")
        });
        (child, ui)
    };
    let (mut child, ui) = open_through_notice(app, &subtitles);
    assert_eq!(ui.text(LANGUAGE), tr("Язык текста", "Text language"));
    assert_eq!(
        unsafe { IsWindowVisible(GetDlgItem(ui.handle, SOURCE_AUTO)) },
        0
    );
    assert!(ui.text(RESULT).is_empty());
    ui.click(SOURCE_EN);
    if ui.text(PROCESS) == tr("Открыть", "Open") {
        ui.click(TRANSLATE);
    }
    wait("subtitle translation enabled", || {
        ui.text(PROCESS) == tr("Перевести", "Translate")
    });
    ui.click(PROCESS);
    wait("English SRT translated to Russian", || {
        ui.text(RESULT).to_lowercase().contains("погод")
            && ui.text(PROCESS) == tr("Перевести", "Translate")
    });
    assert_eq!(ui.text(MESSAGE), "");
    assert_eq!(fs::read_to_string(&subtitles).unwrap(), source);
    ui.exit(&mut child);

    // A one-second silent mono PCM16 fixture lets the editor save a linked
    // revision beside the original, without a modal folder picker or playback.
    let wave = root.join("track-01.wav");
    let mut pcm = b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\x7d\0\0".to_vec();
    assert_eq!(pcm.len(), 44);
    pcm.resize(32044, 0);
    fs::write(&wave, &pcm).unwrap();
    let project = root.join("session.dicktator");
    let data = r#"{"version":1,"audio":true,"duration_ms":1000,
    "tracks":[{"name":"Speaker","language":"ru"}],"cues":[
    {"track":0,"start":100,"end":550,"original":"Сегодня хорошая погода.","translated":""},
    {"track":0,"start":600,"end":950,"original":"Привет","translated":"Hi there!"}]}"#;
    fs::write(&project, data).unwrap();
    let (mut child, ui) = launch(&project);
    let reopen = |file: &std::path::Path| {
        let mut another = Instance(Command::new(app).arg(file).spawn().unwrap());
        wait("forwarding to the original instance", || {
            another.0.try_wait().unwrap().is_some()
        });
        assert!(another.0.wait().unwrap().success());
        assert_eq!(owner(ui.handle), ui.pid);
    };
    ui.click(EDIT);
    wait("first cue opened", || ui.text(ORIGINAL).contains("погода"));
    assert_eq!(unsafe { IsWindowVisible(ui.child(CUE_RU)) }, 0);
    assert_eq!(unsafe { IsWindowVisible(ui.child(CUE_EN)) }, 0);
    assert!(ui.text(TRANS).is_empty());
    ui.click(SUGGEST);
    wait("filling an untranslated cue", || {
        ui.text(TRANS).to_lowercase().contains("weather")
    });
    ui.click(NEXT);
    wait("keeping an existing translation", || {
        ui.text(TRANS) == "Hi there!"
    });
    let manual = wide("Manual correction");
    assert_ne!(ui.send(TRANS, WM_SETTEXT, 0, manual.as_ptr() as isize), 0);
    // Notify only this disposable test window. Do not lock the runner.
    ui.notify(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
    wait("draft removed from native controls", || {
        [TRANS, ORIGINAL, RESULT, SUBTITLE]
            .into_iter()
            .all(|id| ui.text(id).is_empty())
    });
    ui.notify(WM_POWERBROADCAST, PBT_APMSUSPEND);
    ui.notify(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
    ui.notify(WM_COMMAND, super::ui::SHOW as u32);
    assert_eq!(ui.text(TRANS), "");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
    ui.notify(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
    wait("draft restored in memory", || {
        ui.text(TRANS) == "Manual correction"
    });
    ui.notify(WM_COMMAND, super::ui::SHOW as u32);
    wait("editor visible after restoring from tray", || unsafe {
        IsWindowVisible(ui.child(TRANS)) != 0
    });
    assert_eq!(ui.text(PHRASE), "2 / 2");
    assert_eq!(fs::read_to_string(&project).unwrap(), data);
    println!("Extracted app: no write on lock, wake before unlock, restored unsaved correction");
    reopen(&subtitles);
    wait("the current edit is protected", || {
        ui.text(MESSAGE)
            .contains(tr("Заверши работу", "Finish the current"))
            && ui.text(TRANS) == "Manual correction"
    });
    ui.click(SAVE_COPY);
    wait("saving a project revision", || {
        ui.text(MESSAGE)
            .contains(tr("Копия сохранена", "Copy saved"))
    });
    let label = ui.text(MESSAGE);
    let name = label
        .strip_prefix(tr("Копия сохранена · ", "Copy saved · "))
        .unwrap();
    assert!(name.starts_with("DickTator-") && name.ends_with(".dicktator"));
    let revision = root.join(name);
    let result = fs::read_to_string(&revision).unwrap();
    assert!(result.contains("Manual correction") && result.to_lowercase().contains("weather"));
    let saved = fs::read_to_string(revision.with_extension("").join("translation.srt")).unwrap();
    assert!(saved.contains("00:00:00,600 --> 00:00:00,950\nManual correction"));
    assert_eq!(fs::read_to_string(&project).unwrap(), data);
    assert_eq!(fs::read(&wave).unwrap(), pcm);
    wait("recorded waveform loaded", || unsafe {
        IsWindowVisible(ui.child(FORWARD_FIVE)) != 0
    });
    // Drag across both timestamps without sound. Formatting a timestamp
    // must not move a text selection or change the underlying transcript.
    let transcript = ui.text(RESULT);
    ui.send(RESULT, EM_SETSEL, 9, 20);
    let selected = 9 | (20 << 16);
    assert_eq!(ui.send(RESULT, EM_GETSEL, 0, 0), selected);
    let mut bounds = RECT::default();
    assert_ne!(unsafe { GetClientRect(ui.child(SEEK), &mut bounds) }, 0);
    for part in [1, 3] {
        let point = ((bounds.bottom / 2) << 16) | (bounds.right * part / 4);
        ui.send(SEEK, WM_LBUTTONDOWN, 1, point as isize);
        ui.send(SEEK, WM_LBUTTONUP, 0, point as isize);
        wait("playhead follows the drag", || {
            ui.send(SEEK, WM_USER, 0, 0).abs_diff(part as usize * 2500) < 500
        });
    }
    // A theme or DPI refresh reloads the Rich Edit color table. The view
    // must survive with focus on the timeline or on an unrelated button.
    ui.notify(WM_THEMECHANGED, 0);
    ui.click(FORWARD_FIVE);
    wait("seek clamped to end", || {
        ui.text(POSITION) == "00:00:01 / 00:00:01"
    });
    ui.click(BACK_FIVE);
    wait("seek clamped to start", || {
        ui.text(POSITION) == "00:00:00 / 00:00:01"
    });
    assert_eq!(ui.send(RESULT, EM_GETSEL, 0, 0), selected);
    assert_eq!(ui.text(RESULT), transcript);
    assert_ne!(
        unsafe { GetWindowLongW(ui.child(RESULT), GWL_STYLE) } & ES_READONLY,
        0
    );
    eprintln!("Extracted app: theme and playhead changes preserved the selection and transcript");
    ui.click(FORWARD_FIVE);
    wait("seek before locate", || {
        ui.text(POSITION).starts_with("00:00:01")
    });
    ui.click(LOCATE);
    wait("locating the last phrase", || {
        ui.send(RESULT, EM_GETSEL, 0, 0) & 0xffff > 9
    });
    assert!(ui.text(POSITION).starts_with("00:00:01"));
    ui.click(EDIT);
    wait("editing the located phrase", || ui.text(PHRASE) == "2 / 2");
    ui.click(DISCARD);
    // Hide only our own test window. A headless runner may not have a tray.
    ui.click(TEXT);
    unsafe { ShowWindowAsync(ui.handle, SW_HIDE) };
    wait("hidden window", || unsafe {
        IsWindowVisible(ui.handle) == 0
    });
    reopen(&subtitles);
    wait("subtitle selected without processing", || {
        (unsafe { IsWindowVisible(ui.handle) != 0 })
            && ui.text(TITLE) == tr("Файлы", "Files")
            && ui.text(LANGUAGE) == tr("Язык текста", "Text language")
            && ui.text(RESULT).is_empty()
    });
    reopen(&revision);
    wait("project reopened in the same window", || {
        ui.text(RESULT).contains("Manual correction")
    });
    println!("Extracted app: second launch restored the original window and protected edits");
    // Every second cue is identical, including its timestamps. The first
    // result on the second page is the 402nd entry in the full transcript.
    let repeated = root.join("Repeated subtitles.dicktator");
    let cues = (0..430)
        .map(|i| {
            let text = if i % 2 == 0 { "Skip" } else { "Again" };
            format!(r#"{{"track":0,"start":10,"end":500,"original":"{text}","translated":""}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    fs::write(
        &repeated,
        format!(
            r#"{{"version":1,"audio":false,"duration_ms":500,
        "tracks":[{{"name":"Speaker","language":"en"}}],"cues":[{cues}]}}"#
        ),
    )
    .unwrap();
    reopen(&repeated);
    wait("bounded transcript", || ui.text(MATCHES) == "430 / 430");
    ui.send(RESULT, EM_LINESCROLL, 0, 44);
    let line = ui.send(RESULT, EM_GETFIRSTVISIBLELINE, 0, 0);
    assert!(line > 0);
    ui.notify(WM_SETTINGCHANGE, 0);
    // Let the queued restyle complete before checking the viewport.
    ui.notify(WM_COMMAND, super::ui::SHOW as u32);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(ui.send(RESULT, EM_GETFIRSTVISIBLELINE, 0, 0), line);
    let query = wide("again");
    ui.send(QUERY, EM_REPLACESEL, 1, query.as_ptr() as isize);
    wait("search across every page", || {
        ui.text(MATCHES) == "215 / 430"
    });
    assert_eq!(ui.send(PAGE_RANGE, CB_GETCOUNT, 0, 0), 2);
    assert_eq!(ui.send(PAGE_RANGE, CB_SETCURSEL, 1, 0), 1);
    let picker = ui.child(PAGE_RANGE);
    unsafe {
        PostMessageW(
            ui.handle,
            WM_COMMAND,
            PAGE_RANGE as usize | ((CBN_SELCHANGE as usize) << 16),
            picker as isize,
        );
    }
    wait("last 15 hits only", || {
        ui.text(RESULT).matches("Again").count() == 15
    });
    ui.click(EDIT);
    wait("specific duplicate selected", || {
        ui.text(PHRASE) == "402 / 430"
    });
    ui.click(DISCARD);
    println!("Extracted app: filtered pages and editing identical cues OK");

    // The very last search hit is on the third visible page. Reuse the
    // silent WAV to navigate without opening an audio endpoint.
    let timeline = root.join("Timeline.dicktator");
    let rows = (0..900)
        .map(|i| {
            let text = if i % 2 == 0 { "Skip" } else { "Line" };
            format!(
                r#"{{"track":0,"start":{i},"end":{},"original":"{text} {i}","translated":""}}"#,
                i + 1
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    fs::write(
        &timeline,
        format!(
            r#"{{"version":1,"audio":true,"duration_ms":1000,
          "tracks":[{{"name":"Speaker","language":"en"}}],"cues":[{rows}]}}"#
        ),
    )
    .unwrap();
    reopen(&timeline);
    wait("timed transcript", || ui.text(MATCHES) == "900 / 900");
    // Issue Edit immediately, without waiting for the search debounce.
    let replace_query = |text: &str| {
        ui.send(QUERY, EM_SETSEL, 0, -1);
        ui.send(QUERY, EM_REPLACESEL, 1, wide(text).as_ptr() as isize);
    };
    replace_query("Line 899");
    ui.notify(WM_COMMAND, EDIT as u32);
    wait("fast edit after search", || unsafe {
        IsWindowVisible(ui.child(ORIGINAL)) != 0
    });
    assert_eq!(ui.text(PHRASE), "900 / 900");
    assert_eq!(ui.text(ORIGINAL), "Line 899");
    ui.click(DISCARD);
    wait("back to filtered transcript", || unsafe {
        IsWindowVisible(ui.child(QUERY)) != 0
    });
    replace_query("missing cue");
    ui.notify(WM_COMMAND, EDIT as u32);
    wait("empty search stays in the transcript", || {
        ui.text(MATCHES) == "0 / 900"
    });
    assert_eq!(unsafe { IsWindowVisible(ui.child(ORIGINAL)) }, 0);
    ui.send(QUERY, EM_SETSEL, 0, -1);
    let q = wide("line");
    ui.send(QUERY, EM_REPLACESEL, 1, q.as_ptr() as isize);
    wait("filtered timeline", || ui.text(MATCHES) == "450 / 900");
    ui.click(FORWARD_FIVE);
    wait("end of timeline", || {
        ui.text(POSITION).starts_with("00:00:01")
    });
    ui.click(LOCATE);
    wait("last search page", || {
        ui.send(PAGE_RANGE, CB_GETCURSEL, 0, 0) == 2
    });
    assert_eq!(ui.text(QUERY), "line");
    assert!(ui.send(RESULT, EM_GETFIRSTVISIBLELINE, 0, 0) > 0);
    ui.click(EDIT);
    wait("original row behind filtered page", || {
        ui.text(PHRASE) == "900 / 900"
    });
    assert_eq!(ui.text(ORIGINAL), "Line 899");
    ui.click(DISCARD);
    println!("Extracted app: locate and edit across search pages without audio OK");
    ui.exit(&mut child);

    // Correct a detector mistake on one Auto cue. The adjacent Russian
    // phrase, its manual translation and the original WAV stay unchanged.
    let mixed = root.join("Conversation.dicktator");
    let data = r#"{"version":2,"audio":true,"duration_ms":1000,
    "tracks":[{"name":"Speaker","language":"auto"}],"cues":[
    {"track":0,"start":100,"end":550,"language":"ru","original":"The weather is nice today.","translated":""},
    {"track":0,"start":600,"end":950,"language":"ru","original":"Привет","translated":"Hi there!"}]}"#;
    fs::write(&mixed, data).unwrap();
    let (mut child, ui) = launch(&mixed);
    ui.click(EDIT);
    wait("detected language shown for the first cue", || {
        ui.text(ORIGINAL).contains("weather") && ui.send(CUE_RU, BM_GETCHECK, 0, 0) == 1
    });
    let long = wide(&"я".repeat(9_000));
    ui.send(TRANS, EM_REPLACESEL, 1, long.as_ptr() as isize);
    wait("a valid long edit is not clipped", || {
        ui.send(TRANS, WM_GETTEXTLENGTH, 0, 0) == 9_000
    });
    ui.click(RESET_PHRASE);
    wait("previous text restored", || ui.text(TRANS).is_empty());
    ui.click(CUE_EN);
    wait("new translation direction", || {
        ui.text(TRANS_LABEL).ends_with("RU")
    });
    ui.click(NEXT);
    wait("neighbor still uses Russian", || {
        ui.text(TRANS) == "Hi there!" && ui.send(CUE_RU, BM_GETCHECK, 0, 0) == 1
    });
    ui.click(PREVIOUS);
    wait("English correction survived navigation", || {
        ui.text(ORIGINAL).contains("weather") && ui.send(CUE_EN, BM_GETCHECK, 0, 0) == 1
    });
    ui.click(SUGGEST);
    wait("translate in the corrected direction", || {
        ui.text(TRANS).to_lowercase().contains("погод")
    });
    ui.click(SAVE_COPY);
    wait("saving the corrected language", || {
        ui.text(MESSAGE)
            .contains(tr("Копия сохранена", "Copy saved"))
    });
    let label = ui.text(MESSAGE);
    let name = label
        .strip_prefix(tr("Копия сохранена · ", "Copy saved · "))
        .unwrap();
    assert!(name.starts_with("DickTator-") && name.ends_with(".dicktator"));
    let edited = root.join(name);
    let exports = edited.with_extension("");
    for ext in ["txt", "srt", "vtt"] {
        let en = fs::read_to_string(exports.join(format!("en.{ext}"))).unwrap();
        let ru = fs::read_to_string(exports.join(format!("ru.{ext}"))).unwrap();
        assert!(en.contains("weather") && en.contains("Hi there!") && !en.contains("Привет"));
        assert!(
            ru.to_lowercase().contains("погод") && ru.contains("Привет") && !ru.contains("weather")
        );
    }
    ui.exit(&mut child);
    let (mut child, ui) = launch(&edited);
    ui.click(EDIT);
    wait("language persisted on reopen", || {
        ui.text(TRANS).to_lowercase().contains("погод") && ui.send(CUE_EN, BM_GETCHECK, 0, 0) == 1
    });
    ui.click(DISCARD);
    ui.exit(&mut child);
    assert_eq!(fs::read_to_string(&mixed).unwrap(), data);
    assert_eq!(fs::read(&wave).unwrap(), pcm);
    println!("Extracted app: corrected Auto language, translation and bilingual exports OK");
    fs::remove_dir_all(root).unwrap();
    println!("Extracted app: SRT, project launch, translations, manual edits and safe save OK");
}
