//! Keep a native, keyboard-accessible trackbar. Paint actual levels in its
//! client area and map pointer drags to the same axis as the time labels.
mod backdrop;
use self::backdrop::Backdrop;
use super::super::{project::timestamp, ui::ACTION};
use super::*;
use dicktator_core::studio::Waveform;
use std::{cell::RefCell, sync::Arc};

#[derive(Default)]
struct Timeline {
    rows: Option<Arc<Waveform>>,
    solo: Option<usize>,
    duration: u64,
}

thread_local! {
    static VIEW: RefCell<Timeline> = RefCell::new(Timeline::default());
    static SCRUB: Cell<bool> = const { Cell::new(false) };
    static BACKDROP: RefCell<Option<Backdrop>> = const { RefCell::new(None) };
}

/// Release only rendered pixels. The native control keeps its seek position.
pub(super) fn release() {
    BACKDROP.replace(None);
}

pub(crate) fn update_waveform(
    window: HWND,
    levels: Option<&Arc<Waveform>>,
    solo: Option<usize>,
    duration: u64,
) {
    let levels = levels.filter(|rows| !rows.is_empty());
    VIEW.with_borrow_mut(|view| {
        let same = match (&view.rows, levels) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same || view.solo != solo || view.duration != duration {
            release();
            *view = Timeline {
                rows: levels.cloned(),
                solo,
                duration,
            };
        }
    });
    unsafe {
        let slider = GetDlgItem(window, SEEK);
        if !slider.is_null() {
            // One second per arrow key, five seconds per page key.
            let step = |ms: u64| (ms * 10_000 / duration.max(1)).clamp(1, 10_000) as isize;
            SendMessageW(slider, TBM_SETLINESIZE, 0, step(1000));
            SendMessageW(slider, TBM_SETPAGESIZE, 0, step(5000));
            InvalidateRect(slider, null_mut(), 0);
        }
    }
}

pub(super) fn color(index: usize) -> u32 {
    track_color(colors(), index)
}

fn track_color(p: Colors, index: usize) -> u32 {
    match index {
        0 => p.accent,
        1 => p.mint,
        2 => p.violet,
        _ => p.warning,
    }
}

pub(super) fn indicator(id: i32) -> (u32, bool) {
    let index = (id - FIRST_WAVE) as usize;
    VIEW.with_borrow(|view| {
        let on = view.solo.is_none_or(|i| i == index);
        (
            if on { color(index) } else { colors().dim },
            view.solo == Some(index),
        )
    })
}

fn fade(color: u32, bg: u32, amount: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16] {
        out |= ((((color >> shift) & 255) * amount + ((bg >> shift) & 255) * (100 - amount)) / 100)
            << shift;
    }
    out
}

fn fraction(x: i32, width: i32, pad: i32) -> i32 {
    let span = (width - 2 * pad).max(1);
    ((x - pad).clamp(0, span) * 10_000 + span / 2) / span
}

pub(super) fn pointer(hwnd: HWND, msg: u32, l: LPARAM) -> bool {
    if matches!(msg, WM_SIZE | WM_SHOWWINDOW | WM_NCDESTROY) {
        release();
        return false;
    }
    let dragging = SCRUB.get();
    if !dragging && !VIEW.with_borrow(|v| v.rows.is_some()) {
        return false;
    }
    let mut area = RECT::default();
    unsafe {
        let parent = GetParent(hwnd);
        let post = |id| PostMessageW(parent, ACTION, id as usize, 0);
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetFocus(hwnd);
                SetCapture(hwnd);
                SCRUB.set(true);
                post(START_SCRUB);
            }
            WM_CAPTURECHANGED | WM_CANCELMODE if dragging => {
                SCRUB.set(false);
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                post(CANCEL_SCRUB);
                return false;
            }
            WM_MOUSEMOVE | WM_LBUTTONUP if dragging => {}
            WM_MOUSEMOVE => {
                InvalidateRect(hwnd, null_mut(), 0);
                return false;
            }
            _ => return false,
        }
        GetClientRect(hwnd, &mut area);
        let f = fraction(l as i16 as i32, area.right, layout::get().v(8));
        SendMessageW(hwnd, TBM_SETPOS, 1, f as isize);
        if msg == WM_LBUTTONUP {
            SCRUB.set(false);
            ReleaseCapture();
            post(SEEK | (f << 16));
        }
        InvalidateRect(hwnd, null_mut(), 0);
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Axis {
    width: i32,
    height: i32,
    dpi: i32,
    full: bool,
    theme: Colors,
    font: isize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cursor {
    x: i32,
    hover: Option<i32>,
}

impl Axis {
    fn v(self, units: i32) -> i32 {
        layout::scale(units, self.dpi)
    }
    fn pad(self) -> i32 {
        self.v(8)
    }
    fn span(self) -> i32 {
        self.width - 2 * self.pad()
    }
    fn top(self) -> i32 {
        self.v(if self.full { 8 } else { 1 })
    }
    fn depth(self) -> i32 {
        self.height
            - if self.full {
                self.v(32)
            } else {
                2 * self.top()
            }
    }
    fn bg(self) -> u32 {
        if self.full {
            self.theme.surface
        } else {
            self.theme.field
        }
    }
    fn tick(self, i: i32) -> i32 {
        self.pad() + self.span() * i / 4
    }
    fn columns(self) -> i32 {
        (self.span() / self.v(3).max(1)).max(1)
    }
    fn boundary(self, i: i32) -> i32 {
        self.pad() + (i64::from(self.span()) * i64::from(i) / i64::from(self.columns())) as i32
    }

    // A whole bar lights up when its left edge is behind the playhead.
    fn cut(self, x: i32) -> i32 {
        let n = (x - self.pad()).clamp(0, self.span()) as u64 * self.columns() as u64;
        self.boundary(n.div_ceil(self.span() as u64) as i32)
    }

    fn tints(self, index: usize, solo: Option<usize>) -> [u32; 2] {
        let muted = solo.is_some_and(|i| i != index);
        let tint = if muted {
            self.theme.dim
        } else {
            track_color(self.theme, index)
        };
        [
            if muted {
                fade(tint, self.bg(), 55)
            } else {
                tint
            },
            fade(tint, self.bg(), if muted { 37 } else { 74 }),
        ]
    }

    fn bars(self, rows: &Waveform, mut visit: impl FnMut(usize, RECT)) {
        let columns = self.columns();
        let n = rows.len() as i32;
        let spacing = self.v(if self.full { 5 } else { 1 });
        for (index, levels) in rows.iter().enumerate() {
            if levels.is_empty() {
                continue;
            }
            let center = self.top() + (index as i32 * 2 + 1) * self.depth() / (n * 2);
            for i in 0..columns {
                let a = i as usize * levels.len() / columns as usize;
                let b = ((i as usize + 1) * levels.len() / columns as usize).max(a + 1);
                let peak = i32::from(*levels[a..b].iter().max().unwrap_or(&0));
                let h = (peak * (self.depth() / n - spacing) / 255).max(self.v(2));
                let left = self.boundary(i);
                let right = (self.boundary(i + 1) - self.v(1)).max(left + 1);
                let top = center - h / 2;
                visit(
                    index,
                    RECT {
                        left,
                        right,
                        top,
                        bottom: top + h,
                    },
                );
            }
        }
    }

    // The only strings in the cached strip are five generated timestamps.
    fn labels(self, dc: HDC, y: i32, duration: u64) {
        let short = duration < 3_600_000;
        let half = self.v(if short { 23 } else { 34 });
        unsafe {
            let saved = SaveDC(dc);
            if self.font != 0 {
                SelectObject(dc, self.font as _);
            }
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, self.theme.dim);
            for i in 0..=4 {
                let stamp = timestamp(duration.saturating_mul(i as u64) / 4);
                let label = wide(if short { &stamp[3..] } else { &stamp });
                let left = (self.tick(i) - half).clamp(0, (self.width - 2 * half).max(0));
                let mut bounds = RECT {
                    left,
                    right: left + 2 * half,
                    top: y,
                    bottom: y + self.height - self.top() - self.depth(),
                };
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    -1,
                    &mut bounds,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }
            if saved != 0 {
                RestoreDC(dc, saved);
            }
        }
    }

    // Very large or memory-constrained controls retain the native fallback.
    fn direct(
        self,
        dc: HDC,
        area: RECT,
        rows: &Waveform,
        solo: Option<usize>,
        duration: u64,
        cursor: Cursor,
    ) {
        let canvas = Canvas(dc);
        canvas.fill(area, self.bg());
        let line = |left, w, c| {
            canvas.fill(
                RECT {
                    left,
                    right: left + w,
                    top: self.top(),
                    bottom: self.top() + self.depth(),
                },
                c,
            )
        };
        if self.full {
            for i in 0..=4 {
                line(self.tick(i), 1, self.theme.line);
            }
            self.labels(dc, self.top() + self.depth(), duration);
        }
        self.bars(rows, |index, r| {
            canvas.fill(r, self.tints(index, solo)[usize::from(r.left >= cursor.x)])
        });
        if let Some(x) = cursor.hover {
            line(x, 1, self.theme.dim);
        }
        line(cursor.x - self.v(1), self.v(2), self.theme.ink);
        canvas.dot(
            cursor.x,
            self.top().max(self.v(4)),
            self.v(3),
            self.theme.ink,
        );
    }
}

pub(super) fn draw(hwnd: HWND, dc: HDC, area: RECT) -> bool {
    let Some((rows, solo, duration)) =
        VIEW.with_borrow(|view| view.rows.clone().map(|r| (r, view.solo, view.duration)))
    else {
        return false;
    };
    let g = layout::get();
    let full = g.screen.overview() > 0;
    let axis = Axis {
        width: area.right,
        height: area.bottom,
        dpi: g.dpi,
        full,
        theme: colors(),
        font: if full {
            unsafe { SendMessageW(hwnd, WM_GETFONT, 0, 0) }
        } else {
            0
        },
    };
    if axis.span() <= 0 || axis.depth() <= 0 || axis.dpi <= 0 {
        release();
        return false;
    }
    let cursor = unsafe {
        // TBM_GETPOS is WM_USER in the native trackbar API.
        let pos = SendMessageW(hwnd, WM_USER, 0, 0).clamp(0, 10_000) as i32;
        let mut pt = POINT::default();
        let hover = (GetCapture() == hwnd || HOVER.get() == hwnd)
            && GetCursorPos(&mut pt) != 0
            && ScreenToClient(hwnd, &mut pt) != 0
            && (axis.pad()..=axis.pad() + axis.span()).contains(&pt.x);
        Cursor {
            x: axis.pad() + (axis.span() * pos + 5000) / 10_000,
            hover: hover.then_some(pt.x),
        }
    };
    BACKDROP.with_borrow_mut(|storage| {
        if storage.as_ref().is_some_and(|b| b.axis != axis) {
            *storage = None;
        }
        if storage.is_none() {
            *storage = Backdrop::new(dc, axis, &rows, solo, duration);
        }
        match storage {
            Some(image) => image.draw(dc, area, cursor),
            None => axis.direct(dc, area, &rows, solo, duration, cursor),
        }
    });
    if unsafe { GetFocus() } == hwnd {
        unsafe {
            DrawFocusRect(dc, &area);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_stays_on_the_shared_axis_at_all_scales() {
        for dpi in [60, 96, 120, 144, 168, 192, 288] {
            let width = layout::scale(640, dpi);
            let pad = layout::scale(8, dpi);
            let f = |x| fraction(x, width, pad);
            assert_eq!(f(-30), 0);
            assert_eq!(f(pad), 0);
            assert_eq!(f(width / 2), 5000);
            assert_eq!(f(width - pad), 10_000);
            assert_eq!(f(width + 40), 10_000);
        }
    }
}
