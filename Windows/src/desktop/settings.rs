use super::wide;
use crate::recognition::{SPEECH_LANGUAGES, speech_index};
use std::ptr;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
    UI::Input::KeyboardAndMouse::*,
};

const PREFS: &str = r"Software\DickTator";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const KEYS: [(&str, u16); 3] = [("F8", VK_F8), ("F9", VK_F9), ("F10", VK_F10)];

fn get(path: &str, name: &str) -> Option<String> {
    let mut value = [0u16; 1024];
    let mut bytes = size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = value.iter().position(|&c| c == 0)?;
    String::from_utf16(&value[..end]).ok()
}

fn set(path: &str, name: &str, text: &str) -> bool {
    let value = wide(text);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value.as_slice()) as u32,
        ) == ERROR_SUCCESS
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub language: usize,
    pub key: usize,
    pub device: String,
    pub automatic: bool,
}

impl Settings {
    pub fn load() -> Self {
        let lang = get(PREFS, "Language");
        let key = get(PREFS, "Shortcut");
        Self {
            language: speech_index(lang.as_deref()),
            key: KEYS
                .iter()
                .position(|k| Some(k.0) == key.as_deref())
                .unwrap_or_default(),
            device: get(PREFS, "Microphone").unwrap_or_default(),
            automatic: get(PREFS, "Insertion").as_deref() != Some("manual"),
        }
    }

    pub fn save(&self) -> bool {
        set(PREFS, "Language", SPEECH_LANGUAGES[self.language])
            && set(PREFS, "Shortcut", KEYS[self.key].0)
            && set(PREFS, "Microphone", &self.device)
            && set(
                PREFS,
                "Insertion",
                if self.automatic { "auto" } else { "manual" },
            )
    }
}

fn startup_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --tray", exe.to_str()?))
}

pub fn startup() -> bool {
    startup_command().is_some_and(|cmd| get(RUN, "DickTator").as_ref() == Some(&cmd))
}

// Only change the per-user startup entry on an explicit checkbox action.
pub fn set_startup(enabled: bool) -> bool {
    if enabled {
        return startup_command()
            .is_some_and(|cmd| cmd.encode_utf16().count() < 260 && set(RUN, "DickTator", &cmd));
    }
    if !startup() {
        return true;
    }
    let status = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide("DickTator").as_ptr(),
        )
    };
    status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
}

pub fn read(key: &str) -> Option<String> {
    get(PREFS, key)
}
pub fn write(key: &str, value: &str) {
    let _ = set(PREFS, key, value);
}
