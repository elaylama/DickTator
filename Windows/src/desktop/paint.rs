//! Lightweight presentation for the native controls. The button procedure
//! still owns focus, tab order, radio groups, accessibility and activation.
//! In high contrast mode use native controls, with system-coloured symbols
//! for the small icon buttons that have no space to show a full text label.
mod brush;
mod controls;
mod edit;
pub(super) use edit::scroll;
mod meters;
mod motion;
pub(super) mod panel;
mod plate;
mod symbols;
mod timeline;
use super::{
    layout::{self, *},
    wide,
};
use controls::draw_control;
pub use meters::meter;
use std::{cell::Cell, ptr::null_mut};
pub(crate) use timeline::update_waveform;
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Power::*, Registry::*},
        UI::{
            Accessibility::*,
            Controls::*,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const fn rgb(color: u32) -> u32 {
    color.swap_bytes() >> 8
}

pub const PLUM: u32 = rgb(0x211b37);
pub const SEA: u32 = rgb(0x79f5de);
pub const PINK: u32 = rgb(0xff9dbb);
pub const WHITE: u32 = rgb(0xffffff);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Colors {
    surface: u32,
    field: u32,
    rail: u32,
    line: u32,
    ink: u32,
    dim: u32,
    accent: u32,
    on_accent: u32,
    mint: u32,
    selected: u32,
    warning: u32,
    violet: u32,
    contrast: bool,
    dark: bool,
    glass: bool,
    motion: bool,
}

fn preference(key: *const u16) -> bool {
    let mut value = 1u32;
    let mut size = 4;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            key,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut size,
        );
    }
    value != 0
}

impl Colors {
    fn load(hwnd: HWND) -> Self {
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let mut power = SYSTEM_POWER_STATUS::default();
        let mut animations = 1i32;
        unsafe {
            SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0);
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&raw mut animations).cast(),
                0,
            );
            GetSystemPowerStatus(&mut power);
        }
        let high = hc.dwFlags & HCF_HIGHCONTRASTON != 0;
        let dark = !high && !preference(w!("AppsUseLightTheme"));
        let economy = high || power.SystemStatusFlag == 1;
        let glass = !economy && preference(w!("EnableTransparency"));
        let motion = !economy && animations != 0;
        if !hwnd.is_null() {
            // Older DWM versions may decline individual attributes. Our own
            // background remains fully opaque regardless of desktop content.
            for (key, value) in [
                (DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark)),
                (
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    if high { DWMWCP_DEFAULT } else { DWMWCP_ROUND },
                ),
                (
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    if glass {
                        DWMSBT_MAINWINDOW
                    } else {
                        DWMSBT_NONE
                    },
                ),
            ] {
                unsafe {
                    DwmSetWindowAttribute(hwnd, key as _, (&raw const value).cast(), 4);
                }
            }
        }
        if high {
            unsafe {
                let ink = GetSysColor(COLOR_WINDOWTEXT);
                let bg = GetSysColor(COLOR_WINDOW);
                return Self {
                    surface: bg,
                    field: bg,
                    rail: bg,
                    line: ink,
                    ink,
                    dim: ink,
                    accent: GetSysColor(COLOR_HIGHLIGHT),
                    on_accent: GetSysColor(COLOR_HIGHLIGHTTEXT),
                    mint: ink,
                    selected: bg,
                    warning: ink,
                    violet: ink,
                    contrast: true,
                    dark,
                    glass,
                    motion,
                };
            }
        }
        let pair = |a, b| rgb(if dark { b } else { a });
        Self {
            surface: pair(0xeff2fc, 0x101324),
            field: pair(0xffffff, 0x1e2134),
            rail: pair(0xf3f5fd, 0x23263c),
            line: pair(0xdce0ef, 0x3c4056),
            ink: pair(0x191a30, 0xf9f9ff),
            dim: pair(0x52546d, 0xc1c6dc),
            accent: pair(0xaa124e, 0xff99bb),
            on_accent: pair(0xffffff, 0x211933),
            mint: pair(0x006356, 0x78f3d8),
            selected: pair(0xffe4ef, 0x542c4b),
            warning: pair(0x843900, 0xffd08c),
            violet: pair(0x6142bb, 0xc5b4ff),
            contrast: false,
            dark,
            glass,
            motion,
        }
    }
    fn background(self, id: i32) -> u32 {
        match id {
            CAP_PAUSE..=CAP_CLOSE | 205 | 206 => PLUM,
            101..=103 | RECORD..=DICTATION | OPEN_COMPACT => self.rail,
            ACTIVITY..=PAUSE if !self.contrast => PLUM,
            ORIGINAL | TRANS => self.surface,
            _ => self.field,
        }
    }
    fn text(self, id: i32) -> u32 {
        match id {
            103 | TRANS_LABEL => self.mint,
            104 => match STATUS.get() {
                Indicator::Ready => self.mint,
                Indicator::Listening => self.accent,
                Indicator::Busy => self.violet,
                Indicator::Attention => self.warning,
            },
            114 | 119 | 120 | SPEECH_LABEL | SUBTITLE | EMPTY | PROGRESS | MATCHES | FIND
            | ORIGINAL_LABEL | EDIT_INFO => self.dim,
            EDIT_COUNT if !self.contrast => self.accent,
            ACTIVITY | CLOCK if !self.contrast => WHITE,
            MESSAGE if SIGNAL.get().confirmed => self.mint,
            MESSAGE => self.warning,
            _ => self.ink,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Signal {
    pub levels: [u8; 3],
    pub wave: [u8; 80],
    pub active: i32,
    pub paused: bool,
    pub confirmed: bool,
}

impl Default for Signal {
    fn default() -> Self {
        Self {
            levels: [0; 3],
            wave: [0; 80],
            active: 0,
            paused: false,
            confirmed: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Indicator {
    Ready,
    Listening,
    Busy,
    Attention,
}

pub fn indicator(window: HWND, next: Indicator) {
    if STATUS.replace(next) != next {
        unsafe {
            InvalidateRect(GetDlgItem(window, 104), null_mut(), 0);
        }
    }
}

thread_local! {
    static STATUS: Cell<Indicator> = const { Cell::new(Indicator::Busy) };
    static THEME: Cell<Option<Colors>> = const { Cell::new(None) };
    static SIGNAL: Cell<Signal> = Cell::new(Signal::default());
    static HOVER: Cell<HWND> = const { Cell::new(null_mut()) };
}

fn colors() -> Colors {
    THEME.get().unwrap_or_else(|| Colors::load(null_mut()))
}

pub fn transcript_colors() -> [u32; 6] {
    let p = colors();
    [
        p.field,
        p.ink,
        p.dim,
        if p.contrast { p.ink } else { p.accent },
        p.mint,
        if p.contrast {
            p.ink
        } else {
            timeline::color(2)
        },
    ]
}

pub fn timestamp_colors(track: usize, current: bool) -> (u32, u32) {
    let p = colors();
    if current {
        let fill = if p.contrast {
            p.accent
        } else {
            timeline::color(track)
        };
        (p.on_accent, fill)
    } else {
        (
            if p.contrast {
                p.ink
            } else {
                timeline::color(track)
            },
            p.field,
        )
    }
}

pub fn update_signal(hwnd: HWND, signal: Signal) {
    let old = SIGNAL.replace(signal);
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return;
        }
        let redraw = |id| {
            let control = GetDlgItem(hwnd, id);
            if !control.is_null() && IsWindowVisible(control) != 0 {
                InvalidateRect(control, null_mut(), 0);
            }
        };
        if signal.wave != old.wave || signal.paused != old.paused {
            redraw(WAVE);
        }
        for (i, &level) in signal.levels.iter().enumerate() {
            if meters::segments(level) != meters::segments(old.levels[i])
                || signal.paused != old.paused
            {
                redraw(METER + i as i32);
            }
        }
        if old.active != signal.active || old.paused != signal.paused {
            for id in [old.active, signal.active] {
                if id != 0 {
                    redraw(id);
                }
            }
            redraw(PAUSE);
            redraw(ACTIVITY);
        }
        if old.confirmed != signal.confirmed {
            redraw(MESSAGE);
        }
    }
}

pub fn suspend() {
    motion::stop_all();
    HOVER.set(null_mut());
    timeline::release();
}

pub fn release() {
    suspend();
    plate::clear();
}

pub fn control_color(dc: HDC, child: HWND, list: bool) -> isize {
    unsafe {
        let id = GetDlgCtrlID(child);
        let p = colors();
        let bg = if list { p.field } else { p.background(id) };
        if !p.contrast && !list && (controls::label(id) || button(id) || combo(id)) {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, p.text(id));
            return GetStockObject(HOLLOW_BRUSH) as isize;
        }
        SetBkColor(dc, bg);
        SetDCBrushColor(dc, bg);
        SetTextColor(dc, p.text(id));
        GetStockObject(DC_BRUSH) as isize
    }
}

struct Canvas(HDC);
impl Canvas {
    fn fill(&self, rect: RECT, color: u32) {
        unsafe {
            SetDCBrushColor(self.0, color);
            FillRect(self.0, &rect, GetStockObject(DC_BRUSH));
        }
    }
    fn round(&self, rect: RECT, radius: i32, fill: u32, line: u32) {
        unsafe {
            let old_pen = SelectObject(self.0, GetStockObject(DC_PEN));
            let old_brush = SelectObject(self.0, GetStockObject(DC_BRUSH));
            SetDCPenColor(self.0, line);
            SetDCBrushColor(self.0, fill);
            RoundRect(
                self.0,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                radius * 2,
                radius * 2,
            );
            SelectObject(self.0, old_pen);
            SelectObject(self.0, old_brush);
        }
    }
    fn dot(&self, x: i32, y: i32, r: i32, color: u32) {
        self.round(
            RECT {
                left: x - r,
                top: y - r,
                right: x + r,
                bottom: y + r,
            },
            r,
            color,
            color,
        );
    }
}

pub fn print(hwnd: HWND, dc: HDC) {
    let mut client = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    plate::background(dc, client);
}

pub fn background(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && IsRectEmpty(&ps.rcPaint) == 0 {
            print(hwnd, dc);
        }
        EndPaint(hwnd, &ps);
    }
}

// Composite the original transparent icon on the actual rail. SS_ICON
// otherwise draws an opaque system-colored tile on some Windows themes.
pub fn logo(draw: &DRAWITEMSTRUCT, icon: HICON) {
    let area = draw.rcItem;
    plate::base(draw.hDC, 101, area);
    unsafe {
        DrawIconEx(
            draw.hDC,
            area.left,
            area.top,
            icon,
            area.right - area.left,
            area.bottom - area.top,
            0,
            null_mut(),
            DI_NORMAL,
        );
    }
}

fn combo(id: i32) -> bool {
    matches!(
        id,
        108 | 110 | INPUT..=SECOND_APP | SOLO | AUDIO_STREAM | PAGE_RANGE
    )
}
fn button(id: i32) -> bool {
    matches!(id,
        1 | 111 | 112 | 116 | 118 | 302 | 303 | SPEECH_AUTO | AUTO_LANE..=SOURCE_AUTO | OPEN_STUDIO | OPEN_COMPACT | RECORD..=DICTATION | FOLDER | START | PAUSE
        | REFRESH | ADD | FIRST_LANG..=FLOAT | COPY_ORIGINAL..=CLEAR_RESULT | CHOOSE | GAIN..=LAST_MUTE
        | SOURCE_RU..=SWAP | CUE_RU | CUE_EN | AUTO_LANGUAGE | CLEAR_TYPED | PLAY | EXPAND | RESET_QUERY | LOCATE
        | BACK_FIVE..=LAST_WAVE
        | EDIT | PREVIOUS | NEXT | REPLAY | RESET_PHRASE | DISCARD | SAVE_COPY | SUGGEST | SAVE_WAV | WAV_FOLDER
    )
}

// Let the native trackbar own keyboard input, accessibility and hit testing.
// Only replace its paint pass when Windows high contrast is off.
fn draw_seek(hwnd: HWND, dc: HDC) {
    let p = colors();
    let g = layout::get();
    let canvas = Canvas(dc);
    let mut area = RECT::default();
    let mut thumb = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut area);
        if timeline::draw(hwnd, dc, area) {
            return;
        }
        SendMessageW(hwnd, TBM_GETTHUMBRECT, 0, (&raw mut thumb) as isize);
        canvas.fill(area, p.field);
        let x = (thumb.left + thumb.right) / 2;
        let y = (thumb.top + thumb.bottom) / 2;
        let half = g.v(2);
        let mut rail = RECT {
            left: g.v(9),
            top: y - half,
            right: area.right - g.v(9),
            bottom: y + half,
        };
        canvas.round(rail, half, p.line, p.line);
        if x > rail.left {
            rail.right = x;
            canvas.round(rail, half, p.accent, p.accent);
        }
        let active = GetCapture() == hwnd || HOVER.get() == hwnd;
        canvas.dot(x, y, g.v(if active { 7 } else { 6 }), p.accent);
        if GetFocus() == hwnd {
            DrawFocusRect(dc, &area);
        }
    }
}

unsafe extern "system" fn native_control(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY || msg == WM_SHOWWINDOW && w == 0 {
            motion::stop(hwnd);
            if HOVER.get() == hwnd {
                HOVER.set(null_mut());
            }
        }
        if msg == WM_TIMER && motion::timer(hwnd, w) {
            return 0;
        }
        if !colors().contrast
            || controls::icon_button(data as i32)
            || matches!(data as i32, 202..=204 | 501 | 502 | CAP_COLUMN..=CAP_LAST)
        {
            if data as i32 == SEEK && timeline::pointer(hwnd, msg, l) {
                return 0;
            }
            match msg {
                WM_PRINTCLIENT if w != 0 => {
                    if data as i32 == SEEK {
                        draw_seek(hwnd, w as HDC);
                    } else {
                        draw_control(hwnd, w as HDC, data as i32);
                    }
                    return 0;
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    if data as i32 == SEEK {
                        draw_seek(hwnd, dc);
                    } else {
                        draw_control(hwnd, dc, data as i32);
                    }
                    EndPaint(hwnd, &ps);
                    return 0;
                }
                WM_ERASEBKGND => return 1,
                WM_MOUSEMOVE if !controls::label(data as i32) && HOVER.get() != hwnd => {
                    HOVER.set(hwnd);
                    let mut tracking = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tracking);
                    InvalidateRect(hwnd, null_mut(), 0);
                }
                WM_MOUSELEAVE => {
                    if HOVER.get() == hwnd {
                        HOVER.set(null_mut());
                    }
                    InvalidateRect(hwnd, null_mut(), 0);
                }
                WM_UPDATEUISTATE | WM_KILLFOCUS | WM_SETFOCUS | WM_SETTEXT | WM_ENABLE
                | WM_LBUTTONDOWN | WM_LBUTTONUP | BM_SETCHECK | BM_SETSTATE | CB_SETCURSEL => {
                    let result = DefSubclassProc(hwnd, msg, w, l);
                    InvalidateRect(hwnd, null_mut(), 0);
                    return result;
                }
                _ => {}
            }
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

const FONTS: [(i32, i32); 14] = [
    (14, 400),
    (14, 600),
    (16, 600),
    (22, 700),
    (27, 700),
    (33, 600),
    (13, 400),
    (16, 400),
    (12, 500),
    (19, 500),
    (21, 600),
    (15, 400),
    (16, 500),
    (18, 600),
];

fn create_font((height, weight): (i32, i32), dpi: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -scale(height, dpi),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w!("Segoe UI"),
        )
    }
}

pub struct Fonts([HFONT; FONTS.len()]);
impl Fonts {
    pub fn apply(window: HWND) -> Self {
        release();
        THEME.set(Some(Colors::load(window)));
        let dpi = layout::dpi(window);
        unsafe {
            let fonts = FONTS.map(|spec| create_font(spec, dpi));
            let result = Self(fonts);
            let mut item = GetWindow(window, GW_CHILD);
            while !item.is_null() {
                result.attach(item, dpi);
                item = GetWindow(item, GW_HWNDNEXT);
            }
            result
        }
    }

    pub fn attach(&self, child: HWND, dpi: i32) {
        unsafe {
            let id = GetDlgCtrlID(child);
            let index = match id {
                SEEK | FIRST_WAVE..=LAST_WAVE => 8,
                102 => 3,
                TITLE => 4,
                RESULT | TYPED | ORIGINAL | TRANS | 115 => 7,
                CLOCK => 5,
                113 | SOURCES | HEADER | CHOOSE => 2,
                103
                | 114
                | SPEECH_LABEL
                | 119
                | 120
                | LOCATE
                | SUBTITLE
                | ACTIVITY
                | REFRESH
                | ADD
                | POSITION
                | COPY_ORIGINAL..=CLEAR_RESULT
                | REMOVE..=LAST_REMOVE
                | GAIN..=LAST_MUTE
                | EDIT_INFO
                | RESET_PHRASE
                | PREVIOUS
                | NEXT
                | PHRASE
                | 1
                | OPEN_COMPACT
                | MESSAGE
                | PROGRESS => 6,
                RECORD..=DICTATION
                | 104
                | OPEN_STUDIO
                | 302
                | 303
                | SPEECH_AUTO
                | AUTO_LANE..=SOURCE_AUTO
                | START
                | PROCESS
                | PLAY
                | FIRST_LANG..=LAST_LANG
                | SOURCE_RU..=SOURCE_EN
                | CUE_RU..=CUE_EN => 1,
                _ => 0,
            };
            if matches!(id, 115 | TYPED | ORIGINAL | TRANS | QUERY) {
                edit::install(child, id);
            }
            if button(id) || combo(id) || controls::label(id) || id == SEEK {
                SetWindowSubclass(child, Some(native_control), 1, id as usize);
            }
            SendMessageW(child, WM_SETFONT, self.0[index] as usize, 0);
            if combo(id) {
                SendMessageW(child, CB_SETITEMHEIGHT, usize::MAX, scale(23, dpi) as isize);
                SendMessageW(child, CB_SETITEMHEIGHT, 0, scale(23, dpi) as isize);
            }
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in self.0 {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}
