//! Capture metadata only. Automatic insertion never uses the clipboard and
//! consumes the target, including on timeout or a partial write.
use super::{Com, driver::Access, wide};
use std::{ptr, sync::mpsc, thread, time::Duration};
use windows::Win32::{
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Accessibility::*,
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{DataExchange::*, Memory::*},
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(PartialEq, Eq)]
pub enum Outcome {
    Inserted,
    Manual,
    Verify,
}

#[derive(PartialEq, Eq)]
struct Focus {
    window: HWND,
    field: HWND,
    process: u32,
}

impl Focus {
    fn current() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            let mut process = 0;
            let thread = GetWindowThreadProcessId(window, &mut process);
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if thread == 0
                || GetGUIThreadInfo(thread, &mut gui) == 0
                || gui.hwndActive != window
                || gui.hwndFocus.is_null()
                || IsWindowEnabled(gui.hwndFocus) == 0
                || gui.flags & !GUI_CARETBLINKING != 0
            {
                return None;
            }
            Some(Self {
                window,
                field: gui.hwndFocus,
                process,
            })
        }
    }
}

fn message(field: HWND, msg: u32, w: usize, l: isize) -> Option<usize> {
    let mut result = 0;
    let flags = SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT;
    let ok = unsafe { SendMessageTimeoutW(field, msg, w, l, flags, 100, &mut result) };
    (ok != 0).then_some(result)
}

#[derive(Debug, PartialEq, Eq)]
struct Selection {
    start: usize,
    end: usize,
    length: usize,
}

impl Selection {
    fn native(field: HWND) -> Option<Self> {
        let flags = unsafe { GetWindowLongW(field, GWL_STYLE) };
        if flags & (ES_PASSWORD | ES_READONLY | ES_NUMBER) != 0
            || unsafe { IsWindowUnicode(field) } == 0
            || message(field, EM_GETPASSWORDCHAR, 0, 0)? != 0
        {
            return None;
        }
        // The packed reply is -1 beyond 64K. In that case prefer manual copy.
        let packed = message(field, EM_GETSEL, 0, 0)? as u32;
        let start = (packed & 0xffff) as usize;
        let end = (packed >> 16) as usize;
        let length = message(field, WM_GETTEXTLENGTH, 0, 0)?;
        (packed != u32::MAX && start <= end && end <= length).then_some(Self { start, end, length })
    }

    fn can_resume(&self, after: &Self, inserted: Option<&str>) -> bool {
        match inserted {
            Some(text) => self.confirms(after, text.encode_utf16().count()),
            None => self == after,
        }
    }

    fn confirms(&self, after: &Self, units: usize) -> bool {
        after.start == after.end
            && after.start == self.start + units
            && after.length == self.length - (self.end - self.start) + units
    }
}

// UI Automation providers may block or call back into an application. Keep
// the COM objects entirely off the UI thread. This worker never sends input.
struct Check {
    request: mpsc::SyncSender<()>,
    result: mpsc::Receiver<bool>,
}

impl Check {
    fn start() -> Option<Self> {
        // A previous provider can still be blocked after its target was
        // dropped. Dictation stays available with an explicit manual copy.
        let lease = Access::Automation.reserve().ok()?;
        let (request, wait) = mpsc::sync_channel(0);
        let (reply, result) = mpsc::channel();
        thread::Builder::new()
            .name("check-target".into())
            .spawn(move || {
                let approved = verify_automation(wait).unwrap_or(false);
                drop(lease);
                let _ = reply.send(approved);
            })
            .ok()?;
        Some(Self { request, result })
    }

    fn approved(self) -> bool {
        // A slow first snapshot is not evidence of focus at key-down.
        self.request.try_send(()).is_ok()
            && self
                .result
                .recv_timeout(Duration::from_millis(300))
                .unwrap_or(false)
    }
}

fn verify_automation(wait: mpsc::Receiver<()>) -> Option<bool> {
    let _com = Com::worker().ok()?;
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let snapshot = || {
            let field = automation.GetFocusedElement().ok()?;
            let kind = field.CurrentControlType().ok()?;
            if (kind != UIA_EditControlTypeId && kind != UIA_DocumentControlTypeId)
                || field.CurrentIsPassword().ok()?.as_bool()
                || !field.CurrentIsEnabled().ok()?.as_bool()
                || !field.CurrentHasKeyboardFocus().ok()?.as_bool()
            {
                return None;
            }
            let value: IUIAutomationValuePattern =
                field.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            if value.CurrentIsReadOnly().ok()?.as_bool() {
                return None;
            }
            let text: IUIAutomationTextPattern =
                field.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let selection = text.GetSelection().ok()?;
            if selection.Length().ok()? != 1 {
                return None;
            }
            Some((field, selection.GetElement(0).ok()?))
        };
        let (field, selection) = snapshot()?;
        wait.recv().ok()?;
        let (current, range) = snapshot()?;
        Some(
            automation.CompareElements(&field, &current).ok()?.as_bool()
                && selection.Compare(&range).ok()?.as_bool(),
        )
    }
}

enum Editor {
    Native(Selection),
    Automation(Check),
}

pub struct Target {
    focus: Focus,
    editor: Editor,
    continues_phrase: bool,
}

fn needs_separator(previous: &str) -> bool {
    previous.ends_with(|ch: char| ch.is_alphanumeric() || ".,!?:;…»”)".contains(ch))
}

impl Target {
    pub fn capture() -> Option<Self> {
        Self::capture_editor(true)
    }

    // Deferred capture must be able to prove exactly where the caret was
    // at key-down. UI Automation and synthetic key insertion cannot do so.
    pub fn for_pending_press() -> Option<Self> {
        Self::capture_editor(false)
    }

    fn capture_editor(allow_automation: bool) -> Option<Self> {
        let focus = Focus::current()?;
        let mut class = [0u16; 128];
        let n = unsafe { GetClassNameW(focus.field, class.as_mut_ptr(), class.len() as i32) };
        let class = String::from_utf16_lossy(&class[..n as usize]).to_ascii_lowercase();
        let editor = match class.as_str() {
            "edit" | "richedit20w" | "richedit50w" | "richeditd2dpt" => {
                Editor::Native(Selection::native(focus.field)?)
            }
            "" => return None,
            _ if allow_automation => Editor::Automation(Check::start()?),
            _ => return None,
        };
        Some(Self {
            focus,
            editor,
            continues_phrase: false,
        })
    }

    pub fn current(&self) -> bool {
        Focus::current().as_ref() == Some(&self.focus)
    }

    // Only the previous confirmed insertion may move the caret while a
    // second key-down waits. Retain the verified selection for this gesture.
    pub fn resume(mut self, inserted: Option<&str>) -> Option<Self> {
        if !self.current() {
            return None;
        }
        let Editor::Native(before) = &self.editor else {
            return None;
        };
        let after = Selection::native(self.focus.field)?;
        if !before.can_resume(&after, inserted) || !self.current() {
            return None;
        }
        self.editor = Editor::Native(after);
        self.continues_phrase = inserted.is_some_and(needs_separator);
        Some(self)
    }

    // Never inspect surrounding text. Only a confirmed, consecutive
    // dictation in the same selection can supply a word boundary.
    pub fn separate(&self, text: &str) -> bool {
        self.continues_phrase
            && text.starts_with(|ch: char| ch.is_alphanumeric() || "«“(".contains(ch))
    }

    pub fn insert(self, text: &str) -> Outcome {
        if text.is_empty() || text.chars().any(char::is_control) || !self.current() {
            return Outcome::Manual;
        }
        let field = self.focus.field;
        let data = wide(text);
        let units = data.len() - 1;
        match self.editor {
            Editor::Native(before) => {
                if Selection::native(field).as_ref() != Some(&before)
                    || Focus::current().as_ref() != Some(&self.focus)
                {
                    return Outcome::Manual;
                }
                // Exactly one synchronous, undoable selection replacement.
                let sent = message(field, EM_REPLACESEL, 1, data.as_ptr() as isize);
                if sent.is_some()
                    && Selection::native(field).is_some_and(|s| before.confirms(&s, units))
                {
                    Outcome::Inserted
                } else {
                    Outcome::Verify
                }
            }
            Editor::Automation(check) => {
                if units > 4096 || !check.approved() {
                    return Outcome::Manual;
                }
                let input = unicode_keys(&data[..units]);
                if Focus::current().as_ref() != Some(&self.focus)
                    || [VK_SHIFT, VK_MENU, VK_CONTROL, VK_LWIN, VK_RWIN, VK_ESCAPE]
                        .into_iter()
                        .any(|key| unsafe { GetAsyncKeyState(key as i32) < 0 })
                {
                    return Outcome::Manual;
                }
                let sent = unsafe {
                    SendInput(
                        input.len() as u32,
                        input.as_ptr(),
                        size_of::<INPUT>() as i32,
                    )
                };
                // SendInput confirms queuing only, not that the editor accepted it.
                if sent == 0 {
                    Outcome::Manual
                } else {
                    Outcome::Verify
                }
            }
        }
    }
}

fn unicode_keys(text: &[u16]) -> Vec<INPUT> {
    text.iter()
        .flat_map(|&unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })
        })
        .collect()
}

// Only called after the user explicitly clicks Copy.
pub fn copy(owner: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let data = wide(text);
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, size_of_val(data.as_slice()));
        if block.is_null() {
            return false;
        }
        let dest = GlobalLock(block).cast::<u16>();
        if dest.is_null() {
            GlobalFree(block);
            return false;
        }
        ptr::copy_nonoverlapping(data.as_ptr(), dest, data.len());
        GlobalUnlock(block);
        if OpenClipboard(owner) == 0 {
            GlobalFree(block);
            return false;
        }
        let ok = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, block).is_null();
        CloseClipboard();
        if !ok {
            GlobalFree(block);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::core::w;

    #[test]
    fn replacement_needs_matching_caret_and_length() {
        let before = Selection {
            start: 3,
            end: 7,
            length: 10,
        };
        let mut after = Selection {
            start: 5,
            end: 5,
            length: 8,
        };
        assert!(before.confirms(&after, 2));
        after.length = 10;
        assert!(!before.confirms(&after, 2));
        after.length = 8;
        after.end = 6;
        assert!(!before.confirms(&after, 2));
    }

    #[test]
    fn separate_only_words_of_a_confirmed_continuation() {
        let mut field = Target {
            focus: Focus {
                window: ptr::null_mut(),
                field: ptr::null_mut(),
                process: 0,
            },
            editor: Editor::Native(Selection {
                start: 0,
                end: 0,
                length: 0,
            }),
            continues_phrase: false,
        };
        assert!(!field.separate("Hello"));
        for previous in ["Привет?", "Hello!", "шаг", "2026", "«Да»"] {
            field.continues_phrase = needs_separator(previous);
            assert!(field.separate("Hello"));
            assert!(field.separate("«Привет!»"));
            assert!(!field.separate("!"));
            assert!(!field.separate(" ещё"));
        }
        assert!(!needs_separator("готово "));
        assert!(!needs_separator("по-"));
        assert!(!needs_separator(""));
    }

    #[test]
    fn deferred_capture_accepts_only_an_unchanged_selection_or_our_own_replacement() {
        let before = Selection {
            start: 3,
            end: 7,
            length: 10,
        };
        let after = Selection {
            start: 6,
            end: 6,
            length: 9,
        };
        assert!(before.can_resume(&before, None));
        assert!(!before.can_resume(&after, None));
        assert!(before.can_resume(&after, Some("я🦀")));
        assert!(!before.can_resume(&after, Some("я")));
        assert!(!before.can_resume(&before, Some("я🦀")));
    }

    #[test]
    fn unicode_input_has_no_shortcuts_or_enter() {
        let data: Vec<_> = "День 🦀!".encode_utf16().collect();
        let input = unicode_keys(&data);
        assert_eq!(input.len(), 2 * data.len());
        for (i, event) in input.iter().enumerate() {
            let key = unsafe { event.Anonymous.ki };
            assert_eq!(key.wVk, 0);
            assert_eq!(key.wScan, data[i / 2]);
            assert_eq!(key.dwFlags & KEYEVENTF_KEYUP != 0, i % 2 == 1);
        }
    }

    #[test]
    fn native_selection_rejects_password_and_read_only_edits() {
        unsafe {
            for flags in [0, ES_PASSWORD, ES_READONLY] {
                let edit = CreateWindowExW(
                    0,
                    w!("Edit"),
                    w!("123456"),
                    WS_POPUP | flags as u32,
                    0,
                    0,
                    200,
                    30,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                assert!(!edit.is_null());
                SendMessageW(edit, EM_SETSEL, 2, 5);
                let selection = Selection::native(edit);
                DestroyWindow(edit);
                let expected = (flags == 0).then_some(Selection {
                    start: 2,
                    end: 5,
                    length: 6,
                });
                assert_eq!(selection, expected);
            }
        }
    }
}
