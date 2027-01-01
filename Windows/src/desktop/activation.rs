//! Forward one Explorer "Open with" request to the running copy of this EXE.
//! No command line, audio, or settings travel through the message. Only the
//! main loop may decide whether the current Files task can be replaced.
use super::{layout::TITLE, process::Process};
use std::{
    cell::RefCell,
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::DataExchange::COPYDATASTRUCT,
        UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
    },
    core::w,
};

pub const OPEN_FILE: u32 = WM_APP + 7;
const PATH: usize = u32::from_le_bytes(*b"DTP1") as usize;
const LIMIT: usize = 32_767;

thread_local! {
    static PENDING: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub fn take() -> Option<PathBuf> {
    PENDING.take()
}

fn peer(window: HWND) -> Option<Process> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    let process = Process::open(pid)?;
    let own = std::env::current_exe().ok()?;
    let other = process.image()?;
    if own != other && own.canonicalize().ok()? != other.canonicalize().ok()? {
        return None;
    }
    process.alive().then_some(process)
}

fn decode(units: &[u16]) -> Option<PathBuf> {
    if units.is_empty() || units.len() > LIMIT || units.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_wide(units));
    (path.is_absolute() && path.extension().is_some()).then_some(path)
}

// WM_COPYDATA is synchronous. Windows owns this buffer for the duration of
// the call. Copy the UTF-16 now and post a pointer-free notification.
pub unsafe fn receive(window: HWND, sender: HWND, data: isize) -> bool {
    if data == 0
        || sender.is_null()
        || unsafe { IsWindowEnabled(window) } == 0
        || super::concealed()
        || super::DICTATION_STOP.with_borrow(Option::is_some)
        || PENDING.with_borrow(Option::is_some)
        || peer(sender).is_none()
    {
        return false;
    }
    let packet = unsafe { &*(data as *const COPYDATASTRUCT) };
    let bytes = packet.cbData as usize;
    let units = packet.lpData.cast::<u16>();
    if packet.dwData != PATH
        || bytes == 0
        || bytes > 2 * LIMIT
        || !bytes.is_multiple_of(2)
        || units.is_null()
        || !units.is_aligned()
    {
        return false;
    }
    let Some(file) = decode(unsafe { std::slice::from_raw_parts(units, bytes / 2) }) else {
        return false;
    };
    PENDING.set(Some(file));
    if unsafe { PostMessageW(window, OPEN_FILE, 0, 0) } == 0 {
        take();
        return false;
    }
    true
}

fn forward(window: HWND, path: &Path) -> bool {
    let Some(_peer) = peer(window) else {
        return false;
    };
    let mut text: Vec<u16> = path.as_os_str().encode_wide().collect();
    if text.len() > LIMIT {
        return false;
    }
    let packet = COPYDATASTRUCT {
        dwData: PATH,
        cbData: (2 * text.len()) as u32,
        lpData: text.as_mut_ptr().cast(),
    };
    unsafe {
        let sender = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if sender.is_null() {
            return false;
        }
        let mut result = 0;
        let sent = SendMessageTimeoutW(
            window,
            WM_COPYDATA,
            sender as usize,
            &raw const packet as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
            2000,
            &mut result,
        );
        DestroyWindow(sender);
        sent != 0 && result != 0
    }
}

// Message boxes also use this class and title. A notice left by an earlier
// launch must not hide the real window from a new Open With request.
fn main_window() -> HWND {
    let mut after = null_mut();
    loop {
        unsafe {
            let window = FindWindowExW(null_mut(), after, w!("#32770"), w!("DickTator"));
            if window.is_null() || !GetDlgItem(window, TITLE).is_null() {
                return window;
            }
            after = window;
        }
    }
}

pub fn activate(file: Option<PathBuf>) {
    // A second launch can race window creation after the mutex is acquired.
    for _ in 0..40 {
        unsafe {
            let window = main_window();
            if !window.is_null() {
                ShowWindow(window, SW_RESTORE);
                SetForegroundWindow(window);
                if file.as_deref().is_some_and(|path| !forward(window, path)) {
                    MessageBoxW(
                        null_mut(),
                        ui_wide!(
                            "Не удалось передать файл. Заверши текущее действие и перетащи файл в открытое окно DickTator.",
                            "Unable to open the file. Finish the current task and drop it onto the DickTator window."
                        ),
                        w!("DickTator"),
                        MB_ICONINFORMATION,
                    );
                }
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if file.is_some() {
        unsafe {
            MessageBoxW(
                null_mut(),
                ui_wide!(
                    "Окно DickTator пока недоступно. Повтори открытие файла.",
                    "The DickTator window is unavailable. Try opening the file again."
                ),
                w!("DickTator"),
                MB_ICONINFORMATION,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_one_absolute_unicode_path_only() {
        for input in [
            "",
            "recording.wav",
            "--tray",
            "C:\\A.srt\0B.wav",
            "C:\\folder",
        ] {
            assert_eq!(decode(&input.encode_utf16().collect::<Vec<_>>()), None);
        }
        assert_eq!(decode(&vec![65; LIMIT + 1]), None);
        let text = r"C:\Мои записи\Interview 01 🎙.dicktator";
        assert_eq!(
            decode(&text.encode_utf16().collect::<Vec<_>>()),
            Some(text.into())
        );
    }
}
