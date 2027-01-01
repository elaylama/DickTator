//! Native edits keep keyboard, IME, accessibility and undo.
//! Only an empty prompt and the visibility of the standard scrollbar change.
use super::*;

fn query_hint() -> windows_sys::core::PCWSTR {
    ui_wide!("Найти в тексте и переводе", "Search text and translation")
}

pub fn install(hwnd: HWND, id: i32) {
    unsafe {
        SetWindowSubclass(hwnd, Some(edit), 2, id as usize);
        if id == QUERY {
            // Keep the native cue available to accessibility clients in every theme.
            SendMessageW(hwnd, EM_SETCUEBANNER, 1, query_hint() as isize);
        }
    }
}

fn content_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    unsafe {
        SendMessageW(hwnd, EM_GETRECT, 0, (&raw mut rect) as isize);
    }
    rect
}

fn prompt(hwnd: HWND, dc: HDC, id: i32) {
    if dc.is_null() || !matches!(id, 115 | TYPED | QUERY) {
        return;
    }
    unsafe {
        if GetWindowTextLengthW(hwnd) != 0 {
            return;
        }
        let saved = SaveDC(dc);
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, colors().dim);
        let mut flags = DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
        let mut rect = RECT::default();
        let text = if id == QUERY {
            GetClientRect(hwnd, &mut rect);
            Canvas(dc).fill(rect, colors().field);
            rect.left = (SendMessageW(hwnd, EM_GETMARGINS, 0, 0) & 0xffff) as i32;
            flags |= DT_VCENTER;
            query_hint()
        } else if id == TYPED {
            ui_wide!("Введи текст…", "Enter text…")
        } else if IsDlgButtonChecked(GetParent(hwnd), 111) == BST_CHECKED {
            ui_wide!("Поставь курсор сюда", "Place the cursor here")
        } else {
            ui_wide!(
                "Скопируй текст с баннера и вставь сюда",
                "Copy the text from the panel and paste it here"
            )
        };
        if id != QUERY {
            rect = content_rect(hwnd);
        }
        rect.left += layout::get().v(3);
        DrawTextW(dc, text, -1, &mut rect, flags);
        RestoreDC(dc, saved);
    }
}

pub fn scroll(hwnd: HWND) {
    unsafe {
        let area = content_rect(hwnd);
        let height = area.bottom - area.top;
        if height < 2 || area.right <= area.left {
            return;
        }
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return;
        }
        let saved = SaveDC(dc);
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        let mut metrics = TEXTMETRICW::default();
        GetTextMetricsW(dc, &mut metrics);
        RestoreDC(dc, saved);
        ReleaseDC(hwnd, dc);
        let lines = SendMessageW(hwnd, EM_GETLINECOUNT, 0, 0);
        let need = lines > (height / metrics.tmHeight.max(1)).max(1) as isize;
        let shown = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VSCROLL != 0;
        if need != shown {
            ShowScrollBar(hwnd, SB_VERT, need.into());
        }
    }
}

unsafe extern "system" fn edit(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        // The native cue uses system gray even on a dark background. Replace
        // just its empty paint pass. BeginPaint/EndPaint protect the caret.
        if data as i32 == QUERY {
            if matches!(msg, WM_PAINT | WM_PRINTCLIENT)
                && colors().dark
                && GetWindowTextLengthW(hwnd) == 0
            {
                if msg == WM_PAINT {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    prompt(hwnd, dc, QUERY);
                    EndPaint(hwnd, &ps);
                } else {
                    prompt(hwnd, w as HDC, QUERY);
                }
                return 0;
            }
            return DefSubclassProc(hwnd, msg, w, l);
        }
        let answer = DefSubclassProc(hwnd, msg, w, l);
        if data as i32 != 115 && matches!(msg, WM_SIZE | WM_SETTEXT | WM_SETFONT) {
            scroll(hwnd);
        }
        match msg {
            WM_PAINT if matches!(data as i32, 115 | TYPED) && GetWindowTextLengthW(hwnd) == 0 => {
                let dc = GetDC(hwnd);
                if !dc.is_null() {
                    prompt(hwnd, dc, data as i32);
                    ReleaseDC(hwnd, dc);
                }
            }
            WM_PRINTCLIENT => prompt(hwnd, w as HDC, data as i32),
            _ => {}
        }
        answer
    }
}
