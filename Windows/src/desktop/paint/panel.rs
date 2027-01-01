//! A no-activate dictation HUD and a draggable captions panel. The controls
//! keep their native accessibility text. Only the visible end is drawn.
use super::super::project::Captions;
use super::{brush::*, *};
use std::cell::Cell;
use tiny_skia::Pixmap;

thread_local! {
    static LEVELS:Cell<[u8;7]> = const {Cell::new([0;7])};
    static CAPTION:Cell<(Option<[u8;7]>,bool)> = const {Cell::new((None,false))};
}

// WinUser.h defines DWLP_USER just after DWLP_DLGPROC. The dialog's
// GWLP_USERDATA is already used for the pause state. Keep only an integer
// here so WM_PAINT never needs to borrow Ui or access a Rust pointer.
const DWLP_USER: i32 = (size_of::<LRESULT>() + size_of::<DLGPROC>()) as i32;

fn panel_dpi(panel: HWND) -> i32 {
    match unsafe { GetWindowLongPtrW(panel, DWLP_USER) } {
        0 => layout::window_dpi(panel) as i32,
        value => value as i32,
    }
}

pub fn reset_dpi(panel: HWND) {
    unsafe {
        SetWindowLongPtrW(panel, DWLP_USER, 0);
    }
}

// Unlike the Studio window a panel only needs a few rows. Give it the
// screen's full scale unless this would put controls outside the work area.
fn fit_dpi(raw: i32, work: RECT) -> i32 {
    raw.min((work.right - work.left - 20) * 96 / 360)
        .min((work.bottom - work.top - 20) * 96 / 186)
        .max(60)
}

// Each popup owns only the fonts it actually uses. They stay alive while
// the main window is restyled, even when Studio is on a different display.
#[derive(Default)]
pub struct Style(Cell<Option<Fonts>>);

impl Style {
    fn apply(&self, panel: HWND, captions: bool, dpi: i32) {
        unsafe {
            if GetWindowLongPtrW(panel, DWLP_USER) == dpi as isize {
                return;
            }
            let mut fonts = Fonts([null_mut(); FONTS.len()]);
            let mut set = |id, index: usize| {
                let font = &mut fonts.0[index];
                if font.is_null() {
                    *font = create_font(FONTS[index], dpi);
                }
                let item = GetDlgItem(panel, id);
                SetWindowSubclass(item, Some(native_control), 1, id as usize);
                SendMessageW(item, WM_SETFONT, *font as usize, 0);
            };
            if captions {
                set(501, 9);
                set(502, 10);
                for id in CAP_PAUSE..=CAP_CLOSE {
                    set(id, 0);
                }
                for id in CAP_COLUMN..=CAP_LAST {
                    set(id, [8, 12, 13][((id - CAP_COLUMN) % 3) as usize]);
                }
            } else {
                for (id, index) in [(202, 1), (203, 8), (204, 11), (205, 1), (206, 1)] {
                    set(id, index);
                }
            }
            SetWindowLongPtrW(panel, DWLP_USER, dpi as isize);
            // All controls now reference the new fonts. Release the old
            // ones before the single redraw at the end of layout.
            self.0.set(Some(fonts));
        }
    }
}

pub fn reset_signal() {
    CAPTION.set((None, false));
}
pub fn signal(panel: HWND, wave: Option<&[u8; 80]>, record: bool) {
    let last = wave.map(|v| std::array::from_fn(|n| v[73 + n]));
    let current = (last, record);
    if CAPTION.replace(current) != current {
        unsafe {
            InvalidateRect(GetDlgItem(panel, CAP_SIGNAL), null_mut(), 0);
        }
    }
}

pub fn reset() {
    LEVELS.set([0; 7]);
}

pub fn level(overlay: HWND, value: u8) {
    let mut marks = LEVELS.get();
    marks.rotate_left(1);
    marks[6] = value.min(100);
    if LEVELS.replace(marks) != marks {
        unsafe {
            InvalidateRect(GetDlgItem(overlay, 201), null_mut(), 0);
        }
    }
}

fn fit(dc: HDC, text: &[u16], width: i32) -> usize {
    unsafe {
        let mut count = 0;
        let mut size = SIZE::default();
        GetTextExtentExPointW(
            dc,
            text.as_ptr(),
            text.len() as _,
            width.max(1),
            &mut count,
            null_mut(),
            &mut size,
        );
        count.max(0) as usize
    }
}

fn preferred_height(panel: HWND, w: i32) -> i32 {
    let d = panel_dpi(panel);
    let px = |n| scale(n, d);
    unsafe {
        let label = GetDlgItem(panel, 204);
        let mut text = [0u16; 512];
        let count = GetWindowTextW(label, text.as_mut_ptr(), text.len() as _).max(0) as usize;
        let dc = GetDC(label);
        if dc.is_null() {
            return px(117);
        }
        let saved = SaveDC(dc);
        let font = SendMessageW(label, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        let width = w - px(36) - 3;
        let n = if fit(dc, &text[..count], width) == count {
            1
        } else {
            lines(&text[..count], 3, |s| fit(dc, s, width))
                .len()
                .clamp(1, 3) as i32
        };
        let mut metrics = TEXTMETRICW::default();
        GetTextMetricsW(dc, &mut metrics);
        RestoreDC(dc, saved);
        ReleaseDC(label, dc);
        px(56) + n * (metrics.tmHeight + px(1)).max(px(19))
    }
}

// Anchor a growing draft to the bottom edge. Re-layout only when the number
// of wrapped lines changes, never for a level update.
pub fn resize(style: &Style, panel: HWND) {
    unsafe {
        if IsWindowVisible(panel) == 0 {
            return;
        }
        let mut size = RECT::default();
        GetClientRect(panel, &mut size);
        if preferred_height(panel, size.right) != size.bottom {
            show_dictation(style, panel, IsWindowVisible(GetDlgItem(panel, 205)) != 0);
        }
    }
}

fn dimensions(panel: HWND, captions: bool, work: RECT) -> (i32, i32) {
    let d = panel_dpi(panel);
    let width = scale(if captions { 770 } else { 448 }, d);
    let w = width.min((work.right - work.left - 20).max(1));
    let height = if captions {
        scale(146, d)
    } else {
        preferred_height(panel, w)
    };
    let h = height.min((work.bottom - work.top - 20).max(1));
    unsafe {
        let radius = scale(if captions { 26 } else { 23 }, d) * 2;
        let clip = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius);
        if !clip.is_null() && SetWindowRgn(panel, clip, 1) == 0 {
            DeleteObject(clip);
        }
    }
    (w, h)
}

fn place(panel: HWND, id: i32, x: i32, y: i32, w: i32, h: i32, visible: bool) {
    let d = panel_dpi(panel);
    unsafe {
        SetWindowPos(
            GetDlgItem(panel, id),
            null_mut(),
            scale(x, d),
            scale(y, d),
            scale(w, d).max(1),
            scale(h, d).max(1),
            SWP_NOZORDER
                | SWP_NOACTIVATE
                | SWP_NOCOPYBITS
                | if visible {
                    SWP_SHOWWINDOW
                } else {
                    SWP_HIDEWINDOW
                },
        );
    }
}

pub fn show_dictation(style: &Style, panel: HWND, copy: bool) {
    show(style, panel, copy, None);
}

pub fn show_captions(style: &Style, panel: HWND, frame: &Captions) {
    show(style, panel, false, Some(frame));
}

// Keep the pause/stop and close controls clear even with three sources.
// Divide the remainder first so the outer margins stay symmetric.
fn column_rect(points: i32, count: i32, index: i32) -> (i32, i32) {
    let span = (points - 124 + 16).max(1);
    let start = span * index / count;
    let end = span * (index + 1) / count;
    (62 + start, (end - start - 16).max(1))
}

fn caption_labels(panel: HWND, points: i32, frame: &Captions) {
    let named = frame.named();
    let secondary = !frame.columns[0].translated.is_empty();
    place(
        panel,
        501,
        62,
        12,
        points - 124,
        if secondary { 58 } else { 122 },
        !named,
    );
    place(panel, 502, 62, 74, points - 124, 60, !named && secondary);
    for i in 0..3 {
        let header = CAP_COLUMN + 3 * i;
        if let Some(col) = frame.columns.get(i as usize).filter(|_| named) {
            let (x, width) = column_rect(points, frame.columns.len() as i32, i);
            let translated = !col.translated.is_empty();
            place(panel, header, x, 10, width, 20, true);
            place(
                panel,
                header + 1,
                x,
                32,
                width,
                if translated { 46 } else { 103 },
                true,
            );
            place(panel, header + 2, x, 80, width, 55, translated);
        } else {
            for id in header..header + 3 {
                place(panel, id, 0, 0, 1, 1, false);
            }
        }
    }
}

fn position(work: RECT, size: (i32, i32), bottom: i32, dragged: Option<RECT>) -> (i32, i32) {
    let (w, h) = size;
    let (x, y) = dragged.map_or(
        ((work.left + work.right - w) / 2, work.bottom - h - bottom),
        |rect| (rect.left, rect.top),
    );
    (
        x.clamp(work.left, (work.right - w).max(work.left)),
        y.clamp(work.top, (work.bottom - h).max(work.top)),
    )
}

fn show(style: &Style, panel: HWND, secondary: bool, frame: Option<&Captions>) {
    unsafe {
        let shown = IsWindowVisible(panel) != 0;
        let captions = frame.is_some();
        let target = if shown { panel } else { GetForegroundWindow() };
        let work = work_area(target);
        if !shown
            && MonitorFromWindow(panel, MONITOR_DEFAULTTONEAREST)
                != MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST)
        {
            // An unrelated foreground HWND may report 96 DPI even on a
            // scaled display. Move the hidden dialog first, without focus,
            // then measure our own window in its new DPI context.
            SetWindowPos(
                panel,
                null_mut(),
                (work.left + work.right) / 2,
                (work.top + work.bottom) / 2,
                1,
                1,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }
        let dpi = fit_dpi(layout::window_dpi(panel) as i32, work);
        style.apply(panel, captions, dpi);
        let (w, h) = dimensions(panel, captions, work);
        let points = (w * 96 + dpi / 2) / dpi;
        if let Some(frame) = frame {
            caption_labels(panel, points, frame);
            place(panel, CAP_SIGNAL, 16, 15, 32, 20, true);
            place(panel, CAP_PAUSE, 16, 45, 32, 32, true);
            place(panel, CAP_STOP, 16, 86, 32, 32, true);
            place(panel, CAP_CLOSE, points - 44, 12, 31, 31, true);
        } else {
            // In a copy result, reuse the redundant clipboard icon's slot
            // for RU/EN. Leave the title and both actions their full width.
            let result_badge = secondary && GetWindowTextLengthW(GetDlgItem(panel, 203)) > 0;
            place(panel, 201, 16, 13, 36, 24, !result_badge);
            place(
                panel,
                202,
                61,
                11,
                points - if secondary { 228 } else { 130 },
                28,
                true,
            );
            if result_badge {
                place(panel, 203, 14, 10, 40, 29, true);
            } else {
                place(panel, 203, points - 62, 10, 48, 29, !secondary);
            }
            let body = h * 96 / dpi - 53;
            place(panel, 204, 18, 44, points - 36, body, true);
            place(panel, 205, points - 162, 10, 110, 30, secondary);
            place(panel, 206, points - 44, 10, 30, 30, secondary);
        }
        let mut old = RECT::default();
        let dragged = (shown && captions && GetWindowRect(panel, &mut old) != 0).then_some(old);
        let (x, y) = position(
            work,
            (w, h),
            scale(if captions { 40 } else { 24 }, dpi),
            dragged,
        );
        SetWindowPos(
            panel,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        // A STATIC that shrinks from four centred lines to two can keep
        // pixels from its previous layout, including half a line of text.
        // Refresh children too, but only on a layout transition.
        RedrawWindow(
            panel,
            null_mut(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_NOERASE,
        );
    }
}

fn backdrop(b: &mut Brush, f: Frame, caption: bool, p: Colors) {
    let [x, y, w, h] = f;
    let dark = caption || p.dark;
    let base = if caption && !p.contrast {
        PLUM
    } else {
        p.field
    };
    b.pixels.fill(tone(base, 255));
    let radius = if caption { 26. } else { 23. };
    if p.glass {
        let (start, end, top) = if dark {
            (rgb(0x255967), rgb(0x923d70), rgb(0x6e55b7))
        } else {
            (rgb(0xc3f3f4), rgb(0xffdfed), rgb(0xe1deff))
        };
        let opacity = if caption {
            100
        } else if p.dark {
            47
        } else {
            171
        };
        b.panel(
            f,
            radius,
            &ramp(
                (x, y),
                (x + w, y),
                &[(start, opacity), (base, 0), (end, opacity)],
            ),
        );
        b.panel(
            f,
            radius,
            &ramp((x, y), (x, y + h), &[(top, opacity), (base, 0)]),
        );
        b.rim(f, radius, if dark { 110 } else { 255 });
    } else {
        b.stroke(
            &rounded(inset(f, 0.7), radius - 0.7),
            1.4,
            &ink(if caption && !p.contrast { WHITE } else { p.dim }, 255),
        );
    }
}

pub(super) fn tile(hwnd: HWND, id: i32, area: RECT) -> Option<Brush> {
    let mut size = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        let parent = if id == 0 { hwnd } else { GetParent(hwnd) };
        GetClientRect(parent, &mut size);
        if parent != hwnd {
            MapWindowPoints(hwnd, parent, &mut origin, 1);
        }
        let d = panel_dpi(parent) as f32 / 96.;
        let mut b = Brush::new(Pixmap::new(area.right as u32, area.bottom as u32)?, d);
        let frame = [
            -(origin.x as f32) / d,
            -(origin.y as f32) / d,
            size.right as f32 / d,
            size.bottom as f32 / d,
        ];
        let caption = if id == 0 {
            !GetDlgItem(parent, 501).is_null()
        } else {
            id >= 501
        };
        backdrop(&mut b, frame, caption, colors());
        Some(b)
    }
}

pub fn background(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        if IsRectEmpty(&ps.rcPaint) == 0 {
            print(hwnd, dc);
        }
        EndPaint(hwnd, &ps);
    }
}

pub fn print(hwnd: HWND, dc: HDC) {
    unsafe {
        let mut area = RECT::default();
        GetClientRect(hwnd, &mut area);
        if let Some(mut b) = tile(hwnd, 0, area) {
            if !GetDlgItem(hwnd, CAP_COLUMN).is_null() {
                let count = (0..3)
                    .take_while(|&i| IsWindowVisible(GetDlgItem(hwnd, CAP_COLUMN + 3 * i)) != 0)
                    .count() as i32;
                for index in 1..count {
                    let (x, _) = column_rect(b.w.round() as i32, count, index);
                    let x = (x - 8) as f32;
                    let tint = if colors().contrast {
                        colors().ink
                    } else {
                        WHITE
                    };
                    b.line(&[(x, 18.), (x, b.h - 18.)], 1., tint, 60);
                }
            }
            b.blit(dc, area);
        }
    }
}

pub fn meter(draw: &DRAWITEMSTRUCT) {
    let id = draw.CtlID as i32;
    let Some(mut b) = tile(draw.hwndItem, id, draw.rcItem) else {
        return;
    };
    if id == CAP_SIGNAL {
        let (samples, recording) = CAPTION.get();
        if let Some(samples) = samples {
            meters::live(&mut b, &samples, false, false);
        } else {
            let tint = if colors().contrast {
                colors().ink
            } else if recording {
                PINK
            } else {
                SEA
            };
            b.dot(b.w / 2., b.h / 2., 7., tint, 45);
            b.dot(b.w / 2., b.h / 2., 3.7, tint, 255);
        }
    } else if unsafe { IsWindowVisible(GetDlgItem(GetParent(draw.hwndItem), 205)) != 0 } {
        b.glyph(COPY_ORIGINAL, b.w / 2., b.h / 2., colors().mint);
    } else {
        meters::live(&mut b, &LEVELS.get(), false, true);
    }
    b.blit(draw.hDC, draw.rcItem);
}

pub fn color(dc: HDC, hwnd: HWND) -> isize {
    let p = colors();
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, p.ink);
        if p.contrast {
            return GetSysColorBrush(COLOR_WINDOW) as isize;
        }
        let id = GetDlgCtrlID(hwnd);
        if matches!(id,201..=206|501..=CAP_CLOSE) {
            return GetStockObject(HOLLOW_BRUSH) as isize;
        }
        SetDCBrushColor(dc, p.field);
        GetStockObject(DC_BRUSH) as isize
    }
}

// Wrap by measured glyph width, not a fixed character limit. If the panel
// overflows, keep consecutive final lines rather than hiding a middle phrase.
fn lines(text: &[u16], max: usize, fit: impl Fn(&[u16]) -> usize) -> Vec<Vec<u16>> {
    let mut rest = text;
    let mut out = Vec::new();
    let is_space = |v: &u16| matches!(*v, 9 | 10 | 13 | 32);
    while !rest.is_empty() {
        let n = fit(rest).clamp(1, rest.len());
        let mut end = if let Some(index) = rest[..n].iter().position(|&v| v == 10 || v == 13) {
            index
        } else if n == rest.len() || is_space(&rest[n]) {
            n
        } else {
            rest[..n]
                .iter()
                .rposition(is_space)
                .filter(|&i| i > 0)
                .unwrap_or(n)
        };
        if end > 0 && end < rest.len() && (0xdc00..=0xdfff).contains(&rest[end]) {
            if end == 1 {
                end += 1;
            } else {
                end -= 1;
            }
        }
        if end > 0 {
            while end < rest.len() && (0x300..=0x36f).contains(&rest[end]) {
                end += 1;
            }
            out.push(rest[..end].to_vec());
        }
        rest = &rest[end..];
        while rest.first().is_some_and(is_space) {
            rest = &rest[1..];
        }
    }
    if out.len() > max {
        out.drain(..out.len() - max);
        let leading = &mut out[0];
        leading.insert(0, 0x2026);
        // Prefer a complete first word. Fall back to character boundaries
        // for a single word wider than the panel.
        if fit(leading) < leading.len()
            && let Some(boundary) = leading.iter().position(is_space)
            && boundary + 1 < leading.len()
        {
            leading.drain(1..boundary);
        }
        if leading.len() > 1 && leading[1] != 32 {
            leading.insert(1, 32);
            if fit(leading) < leading.len() {
                leading.remove(1);
            }
        }
        while leading.len() > 1 && fit(leading) < leading.len() {
            let mut end = 2;
            while end < leading.len() && matches!(leading[end],0xdc00..=0xdfff|0x300..=0x36f) {
                end += 1;
            }
            leading.drain(1..end);
        }
    }
    out
}

fn layout_text(dc: HDC, area: RECT, title: &[u16], center: bool, limit: usize, gap: i32) {
    let mut metrics = TEXTMETRICW::default();
    unsafe {
        GetTextMetricsW(dc, &mut metrics);
        let stride = metrics.tmHeight.max(1) + gap;
        let limit = limit.min((area.bottom / stride).max(1) as usize);
        let rows = lines(title, limit, |chars| fit(dc, chars, area.right - 2));
        let mut row = area;
        if center {
            row.top = (area.bottom - stride * rows.len() as i32) / 2;
        }
        let flags = DT_NOPREFIX | DT_SINGLELINE | if center { DT_CENTER } else { DT_LEFT };
        for value in &rows {
            DrawTextW(dc, value.as_ptr(), value.len() as _, &mut row, flags);
            row.top += stride;
        }
    }
}

pub(super) fn label(hwnd: HWND, id: i32, dc: HDC, area: RECT, title: &[u16]) {
    if let Some(mut b) = tile(hwnd, id, area) {
        let p = colors();
        if id == 203 {
            b.panel(b.bounds(), 14., &ink(p.ink, 18));
        }
        b.blit(dc, area);
        let named = (CAP_COLUMN..=CAP_LAST).contains(&id);
        let part = (id - CAP_COLUMN) % 3;
        let caption = id == 501 || id == 502 || named;
        let color = if p.contrast {
            p.ink
        } else {
            match id {
                _ if named && part == 0 => rgb(0xe1dbee),
                _ if named && part == 2 => SEA,
                _ if named => WHITE,
                501 => WHITE,
                502 => SEA,
                203 => p.dim,
                _ => p.ink,
            }
        };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, color);
            if matches!(id, 202 | 203) || named && part == 0 {
                let mut row = area;
                let flags = DT_NOPREFIX
                    | DT_SINGLELINE
                    | DT_VCENTER
                    | DT_END_ELLIPSIS
                    | if id == 203 || named { DT_CENTER } else { 0 };
                DrawTextW(dc, title.as_ptr(), title.len() as i32, &mut row, flags);
            } else {
                let rows = if !caption {
                    3
                } else if (id == 501 || named && part == 1)
                    && IsWindowVisible(GetDlgItem(GetParent(hwnd), id + 1)) == 0
                {
                    4
                } else {
                    2
                };
                layout_text(
                    dc,
                    area,
                    title,
                    caption,
                    rows,
                    scale(1, panel_dpi(GetParent(hwnd))),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_scale_and_dragged_position_follow_the_current_work_area() {
        let work = RECT {
            left: -1280,
            top: -720,
            right: 0,
            bottom: -40,
        };
        // A 720p display at 150% cannot fit Studio at full scale. It
        // comfortably fits both floating panels at that scale.
        assert_eq!(fit_dpi(144, work), 144);
        for dpi in [96, 120, 144, 192, 288, 384] {
            let actual = fit_dpi(dpi, work);
            assert!(scale(360, actual) <= 1260 && scale(186, actual) <= 660);
        }
        let size = (scale(770, 144), scale(146, 144));
        assert_eq!(position(work, size, 60, None), (-1217, -319));
        for (x, y, expected) in [
            (-1234, -488, (-1234, -488)),
            (-2000, -800, (-1280, -720)),
            (-350, -120, (-1155, -259)),
        ] {
            let old = RECT {
                left: x,
                top: y,
                ..Default::default()
            };
            assert_eq!(position(work, size, 60, Some(old)), expected);
        }
    }

    #[test]
    fn popup_fonts_are_cached_per_window_and_use_the_local_scale() {
        let style = Style::default();
        let ui = crate::desktop::ui::Ui::create().expect("popup templates");
        let panel = ui.caption;
        let font = |id| unsafe { SendDlgItemMessageW(panel, id, WM_GETFONT, 0, 0) };
        for dpi in [96, 144, 192, 120, 96] {
            style.apply(panel, true, dpi);
            assert_eq!(panel_dpi(panel), dpi);
            let current = font(CAP_COLUMN + 1);
            assert_ne!(current, 0);
            assert_eq!(current, font(CAP_COLUMN + 4));
            let mut spec = LOGFONTW::default();
            let bytes = size_of::<LOGFONTW>() as i32;
            assert_eq!(
                unsafe { GetObjectW(current as _, bytes, (&mut spec as *mut LOGFONTW).cast()) },
                bytes
            );
            assert_eq!(spec.lfHeight, -scale(16, dpi));
            style.apply(panel, true, dpi);
            assert_eq!(font(CAP_COLUMN + 1), current);
        }
    }

    #[test]
    fn columns_keep_equal_widths_and_clear_the_transport() {
        for width in [322, 480, 526, 644, 770] {
            for count in 1..=3 {
                let mut right = 46;
                let expected = column_rect(width, count, 0).1;
                for i in 0..count {
                    let (x, w) = column_rect(width, count, i);
                    assert_eq!(x - right, 16);
                    assert!(w.abs_diff(expected) <= 1);
                    assert!(w > 0);
                    right = x + w;
                }
                assert_eq!(right, width - 62);
            }
        }
    }

    #[test]
    fn long_caption_keeps_a_continuous_suffix() {
        for input in [
            "Раз два три четыре пять шесть семь",
            "Привет! One two three four five 🌳",
            "WWWWWWWWWWWWWWWWWWW🙂e\u{301}🌍",
        ] {
            let data: Vec<_> = input.encode_utf16().collect();
            for limit in 5..12 {
                let rows = lines(&data, 2, |s| s.len().min(limit));
                assert!(rows.len() <= 2);
                let (head, tail) = (rows.first().unwrap(), rows.last().unwrap());
                assert_eq!(head[0], 0x2026);
                let last = String::from_utf16(tail).unwrap();
                assert!(input.ends_with(&last));
                let previous = String::from_utf16(&head[1..])
                    .unwrap()
                    .trim_start()
                    .to_owned();
                assert!(
                    input
                        .strip_suffix(&last)
                        .unwrap()
                        .trim_end()
                        .ends_with(previous.trim_end())
                );
            }
        }
    }
    #[test]
    fn short_captions_need_no_ellipsis() {
        let value: Vec<_> = "Это строка".encode_utf16().collect();
        let rows = lines(&value, 2, |s| s.len());
        assert_eq!(rows, [value]);
    }
}
