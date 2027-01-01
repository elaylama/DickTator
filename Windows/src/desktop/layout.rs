//! Native controls are laid out in 96-dpi logical pixels. The same geometry
//! also drives the painted surfaces and the minimum window size.
mod metrics;
pub(super) use metrics::window_dpi;
use std::{cell::Cell, ptr::null_mut};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub const OPEN_STUDIO: i32 = 304;
pub const OPEN_COMPACT: i32 = 305;
pub const SPEECH_AUTO: i32 = 307;
pub const SPEECH_LABEL: i32 = 308;
pub const RECORD: i32 = 400;
pub const LIVE: i32 = 401;
pub const FILE: i32 = 402;
pub const TEXT: i32 = 403;
pub const DICTATION: i32 = 404;
pub const TITLE: i32 = 410;
pub const SUBTITLE: i32 = 411;
pub const FOLDER: i32 = 412;
pub const ACTIVITY: i32 = 413;
pub const CLOCK: i32 = 414;
pub const WAVE: i32 = 415;
pub const START: i32 = 416;
pub const PAUSE: i32 = 417;
pub const SOURCES: i32 = 420;
pub const REFRESH: i32 = 421;
pub const ADD: i32 = 422;
pub const INPUT: i32 = 423;
pub const FIRST_APP: i32 = 424;
pub const SECOND_APP: i32 = 425;
pub const METER: i32 = 426;
pub const LAST_METER: i32 = 428;
pub const FIRST_LANG: i32 = 430;
pub const LAST_LANG: i32 = 435;
pub const REMOVE: i32 = 436;
pub const LAST_REMOVE: i32 = 438;
pub const TRANSLATE: i32 = 439;
pub const FLOAT: i32 = 440;
pub const PLAY: i32 = 441;
pub const SEEK: i32 = 442;
pub const POSITION: i32 = 443;
pub const SOLO: i32 = 444;
pub const CUE: i32 = 445;
pub const EXPAND: i32 = 446;
pub const QUERY: i32 = 447;
pub const MATCHES: i32 = 448;
pub const RESET_QUERY: i32 = 449;
pub const HEADER: i32 = 450;
pub const COPY_ORIGINAL: i32 = 451;
pub const COPY_TRANSLATED: i32 = 452;
pub const EXPORT: i32 = 453;
pub const CLEAR_RESULT: i32 = 454;
pub const RESULT: i32 = 455;
pub const MESSAGE: i32 = 456;
pub const EMPTY: i32 = 457;
pub const FIND: i32 = 458;
pub const CHOOSE: i32 = 460;
pub const LANGUAGE: i32 = 461;
pub const SOURCE_RU: i32 = 462;
pub const SOURCE_EN: i32 = 463;
pub const PROCESS: i32 = 464;
pub const SWAP: i32 = 465;
pub const TYPED: i32 = 466;
pub const CLEAR_TYPED: i32 = 467;
pub const PROGRESS: i32 = 468;
pub const GAIN: i32 = 469;
pub const LAST_GAIN: i32 = 471;
pub const MUTE: i32 = 472;
pub const LAST_MUTE: i32 = 474;
pub const AUDIO_LABEL: i32 = 476;
pub const AUDIO_STREAM: i32 = 477;
pub const SAVE_WAV: i32 = 478;
pub const WAV_FOLDER: i32 = 479;
pub const TRAY_STOP: i32 = 480;
pub const TRAY_PAUSE: i32 = 481;
pub const AUTO_LANGUAGE: i32 = 482;
pub const AUTO_LANE: i32 = 483;
pub const LAST_AUTO_LANE: i32 = 485;
pub const SOURCE_AUTO: i32 = 486;
pub const CAP_PAUSE: i32 = 503;
pub const CAP_STOP: i32 = 504;
pub const CAP_CLOSE: i32 = 505;
pub const CAP_SIGNAL: i32 = 506;
// Each column has three accessible labels, in reading order.
pub const CAP_COLUMN: i32 = 600;
pub const CAP_LAST: i32 = CAP_COLUMN + 3 * 3 - 1;
pub const EDIT: i32 = 510;
pub const EDIT_COUNT: i32 = 511;
pub const PREVIOUS: i32 = 512;
pub const PHRASE: i32 = 513;
pub const NEXT: i32 = 514;
pub const REPLAY: i32 = 515;
pub const SPEAKER: i32 = 516;
pub const RESET_PHRASE: i32 = 517;
pub const ORIGINAL_LABEL: i32 = 518;
pub const ORIGINAL: i32 = 519;
pub const TRANS_LABEL: i32 = 520;
pub const TRANS: i32 = 521;
pub const EDIT_INFO: i32 = 522;
pub const DISCARD: i32 = 523;
pub const SAVE_COPY: i32 = 524;
pub const SUGGEST: i32 = 525;
pub const PAGE_RANGE: i32 = 526;
pub const BACK_FIVE: i32 = 527;
pub const FORWARD_FIVE: i32 = 528;
pub const FIRST_WAVE: i32 = 529;
pub const LAST_WAVE: i32 = 532;
pub const START_SCRUB: i32 = 533;
pub const CANCEL_SCRUB: i32 = 534;
pub const LOCATE: i32 = 535;
pub const CUE_RU: i32 = 536;
pub const CUE_EN: i32 = 537;

pub const RAIL: i32 = 202;
pub const LEFT: i32 = RAIL + 24;
pub const COMPACT_WIDTH: i32 = 526;
pub const COMPACT_HEIGHT: i32 = 550;
pub const MIN_WIDTH: i32 = 872;
pub const MIN_HEIGHT: i32 = 636;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub compact: bool,
    pub page: i32,
    pub three: bool,
    pub running: bool,
    pub lanes: [bool; 3],
    pub result: bool,
    pub copy: bool,
    pub translation: bool,
    pub export: bool,
    pub review: bool,
    pub wave_rows: i32,
    pub expanded: bool,
    pub editing: bool,
    pub detected_cue: bool,
    pub paged: bool,
    pub archive: bool,
    pub subtitle: bool,
    pub file_streams: bool,
    pub multi: bool,
    pub clear: bool,
    pub message: bool,
    pub wav_folder: bool,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            compact: false,
            page: RECORD,
            three: false,
            running: false,
            lanes: [true, false, false],
            result: false,
            copy: false,
            translation: false,
            export: false,
            review: false,
            wave_rows: 0,
            expanded: false,
            editing: false,
            detected_cue: false,
            paged: false,
            archive: false,
            subtitle: false,
            file_streams: false,
            multi: false,
            clear: false,
            message: false,
            wav_folder: false,
        }
    }
}

impl Screen {
    pub fn minimum(self) -> (i32, i32) {
        if self.compact {
            (COMPACT_WIDTH, COMPACT_HEIGHT)
        } else {
            (MIN_WIDTH, MIN_HEIGHT)
        }
    }

    pub fn wave_height(self) -> i32 {
        if self.wave_rows > 2 { 25 } else { 32 }
    }

    pub fn overview(self) -> i32 {
        if self.review && self.expanded && !self.editing && self.wave_rows > 0 {
            45 + self.wave_height() * self.wave_rows
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub dpi: i32,
    pub screen: Screen,
}

thread_local! {
    static CURRENT: Cell<Geometry> = Cell::new(Geometry::default());
    static LAST_SIZE: Cell<[Option<(i32, i32)>; 2]> = const { Cell::new([None; 2]) };
    static LAST_ZOOM: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
}

pub fn initialize() {
    CURRENT.set(Geometry {
        screen: Screen {
            compact: true,
            page: DICTATION,
            ..Default::default()
        },
        ..Default::default()
    });
    LAST_SIZE.set([None; 2]);
    LAST_ZOOM.set([false; 2]);
}

pub fn get() -> Geometry {
    CURRENT.get()
}

pub fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}

pub fn work_area(window: HWND) -> RECT {
    unsafe {
        let screen = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(screen, &mut monitor);
        monitor.rcWork
    }
}

pub fn dpi(window: HWND) -> i32 {
    let work = work_area(window);
    let dpi = window_dpi(window) as i32;
    // Leave space for non-client chrome on smaller displays and at high scale.
    let (min_width, min_height) = get().screen.minimum();
    dpi.min((work.right - work.left - 18) * 96 / min_width)
        .min((work.bottom - work.top - scale(42, dpi)) * 96 / min_height)
        .max(60)
}

pub fn frame(window: HWND, w: i32, h: i32) -> (i32, i32) {
    unsafe {
        let d = dpi(window);
        let mut rect = RECT {
            right: scale(w, d),
            bottom: scale(h, d),
            ..Default::default()
        };
        metrics::adjust(
            &mut rect,
            GetWindowLongW(window, GWL_STYLE) as u32,
            GetWindowLongW(window, GWL_EXSTYLE) as u32,
            window_dpi(window),
        );
        (rect.right - rect.left, rect.bottom - rect.top)
    }
}

pub fn center(window: HWND) {
    unsafe {
        let work = work_area(window);
        let compact = get().screen.compact;
        let (width, height) = LAST_SIZE.get()[compact as usize].unwrap_or(if compact {
            (COMPACT_WIDTH, COMPACT_HEIGHT)
        } else {
            (990, 704)
        });
        let (w, h) = frame(window, width, height);
        let w = w.min(work.right - work.left);
        let h = h.min(work.bottom - work.top);
        SetWindowPos(
            window,
            null_mut(),
            (work.left + work.right - w) / 2,
            (work.top + work.bottom - h) / 2,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

// Reuse the same native controls, focus chain and tray owner. Keep the two
// sizes independent and suppress nested WM_SIZE until the new frame is ready.
fn change_mode(window: HWND, old: Geometry, screen: Screen) {
    unsafe {
        let visible = IsWindowVisible(window) != 0;
        let zoom = IsZoomed(window) != 0;
        let index = old.screen.compact as usize;
        let mut zooms = LAST_ZOOM.get();
        zooms[index] = zoom;
        LAST_ZOOM.set(zooms);
        if !zoom && IsIconic(window) == 0 {
            let mut sizes = LAST_SIZE.get();
            sizes[index] = Some((old.width, old.height));
            LAST_SIZE.set(sizes);
        }
        CURRENT.set(Geometry {
            screen,
            ..Default::default()
        });
        if visible && zoom {
            ShowWindow(window, SW_RESTORE);
        }
        center(window);
        if visible && zooms[screen.compact as usize] {
            ShowWindow(window, SW_SHOWMAXIMIZED);
        }
        if old.dpi != dpi(window) {
            PostMessageW(window, super::ui::RESTYLE, 0, 0);
        }
    }
}

impl Geometry {
    pub fn v(self, n: i32) -> i32 {
        scale(n, self.dpi)
    }
    pub fn rect(self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.v(x),
            top: self.v(y),
            right: self.v(x + w),
            bottom: self.v(y + h),
        }
    }
    pub fn right(self) -> i32 {
        self.width - 24
    }
    pub fn width(self) -> i32 {
        self.right() - LEFT
    }
    pub fn sources(self) -> usize {
        if self.screen.three { 3 } else { 2 }
    }
    pub fn track(self, lane: usize) -> usize {
        self.screen.lanes[..lane].iter().filter(|&&on| on).count()
    }
    pub fn rows(self) -> i32 {
        if self.screen.running {
            self.track(self.sources()) as i32
        } else {
            self.sources() as i32
        }
    }
    pub fn show_header(self) -> bool {
        let t = self.screen;
        t.result || t.clear || t.copy || t.review || t.expanded || t.export
    }
    pub fn typed_height(self) -> i32 {
        (self.height / 3).clamp(140, 308)
    }
    pub fn result_y(self) -> i32 {
        let base = match self.screen.page {
            _ if self.screen.expanded => 92,
            FILE if self.screen.file_streams => 327,
            FILE => 285,
            TEXT => 144 + self.typed_height(),
            _ => 279 + self.rows() * 48,
        };
        base + if self.screen.message { 32 } else { 0 }
    }
    fn compact_position(self, id: i32) -> Option<(i32, i32, i32, i32)> {
        let w = self.width;
        let h = self.height;
        let right = w - 26;
        Some(match id {
            101 => (24, 17, 58, 58),
            102 => (96, 14, w - 330, 35),
            104 => (96, 49, w - 330, 23),
            SPEECH_LABEL => (right - 198, 29, 53, 32),
            SPEECH_AUTO => (right - 138, 29, 56, 32),
            302 | 303 => (right - 80 + 41 * (id - 302), 29, 39, 32),
            107 | 109 => (75, 95 + 44 * ((id - 107) / 2), 147, 30),
            108 | 110 => (226, 95 + 44 * ((id - 108) / 2), right - 239, 215),
            111 | 112 => (43, 183 + 44 * (id - 111), w - 86, 30),
            113 => (26, 281, w - 170, 30),
            118 => (right - 96, 281, 96, 30),
            114 => (26, 315, w - 52, 23),
            115 => (40, 359, w - 80, h - 489),
            119 | 120 => (52, h - 109 + 20 * (id - 119), w - 78, 20),
            OPEN_STUDIO => (26, h - 56, 165, 35),
            116 => (201, h - 56, w - 350, 35),
            1 => (right - 110, h - 56, 110, 35),
            _ => return None,
        })
    }

    // Returning None hides a control. Never hide/re-show an unchanged input
    // when results update, so caret and keyboard state survive UI refreshes.
    pub fn position(self, id: i32) -> Option<(i32, i32, i32, i32)> {
        if self.screen.compact {
            return self.compact_position(id);
        }
        let t = self.screen;
        let x = LEFT;
        let r = self.right();
        let w = self.width();
        let h = self.height;
        let stream = matches!(t.page, RECORD | LIVE);
        let result = self.result_y();
        let search = if t.expanded && !t.editing { 42 } else { 0 };
        let overview = t.overview();
        let bar = search + if t.review { 42 } else { 0 } + overview;
        let wav = if t.editing { 0 } else { 105 };
        let solo = if t.multi {
            if w < 700 { 141 } else { 170 }
        } else {
            0
        };
        let bottom = h - 24;
        let editor = result + 55 + bar;
        let section = (bottom - editor - 125) / 2;
        let toggle = 231 + self.rows() * 48;
        let group = match id {
            INPUT..=SECOND_APP => id - INPUT,
            METER..=LAST_METER => id - METER,
            FIRST_LANG..=LAST_LANG => (id - FIRST_LANG) / 2,
            AUTO_LANE..=LAST_AUTO_LANE => id - AUTO_LANE,
            REMOVE..=LAST_REMOVE => id - REMOVE,
            GAIN..=LAST_GAIN => id - GAIN,
            MUTE..=LAST_MUTE => id - MUTE,
            _ => 0,
        };
        let source = group as usize;
        let lane = stream && source < self.sources() && (!t.running || t.lanes[source]);
        let row = 235
            + 48 * (if t.running {
                self.track(source) as i32
            } else {
                group
            });
        let app_action = !t.running && t.lanes[1] && (!t.three || t.lanes[2]);
        let offset = if t.file_streams {
            274
        } else if t.page == FILE {
            232
        } else {
            79
        };
        let show = match id {
            101 => (26, 26, 42, 42),
            102 => (76, 25, 118, 43),
            RECORD..=DICTATION => (
                22,
                94 + (id - RECORD) * 47 + if id == DICTATION { 20 } else { 0 },
                RAIL - 32,
                42,
            ),
            103 => (65, h - 110, RAIL - 79, 30),
            OPEN_COMPACT => (22, h - 64, RAIL - 32, 38),
            TITLE => (
                x,
                if t.expanded || t.page == DICTATION {
                    17
                } else {
                    23
                },
                w - if t.page == DICTATION { 210 } else { 184 },
                38,
            ),
            SUBTITLE if t.page == FILE && t.expanded => (x, 55, w, 22),
            104 if t.page == DICTATION => (x, 55, w, 22),
            SPEECH_LABEL if t.page == DICTATION => (r - 198, 24, 53, 29),
            SPEECH_AUTO if t.page == DICTATION => (r - 138, 24, 56, 29),
            302 | 303 if t.page == DICTATION => (r - 80 + 41 * (id - 302), 24, 39, 29),
            107 | 109 if t.page == DICTATION => (x + 49, 104 + 54 * ((id - 107) / 2), 160, 35),
            108 | 110 if t.page == DICTATION => {
                (x + 226, 104 + 54 * ((id - 108) / 2), w - 247, 215)
            }
            111 | 112 if t.page == DICTATION => (x + 19, 207 + 53 * (id - 111), w - 38, 40),
            113 if t.page == DICTATION => (x, 333, w - 118, 31),
            118 if t.page == DICTATION => (r - 98, 333, 98, 29),
            114 if t.page == DICTATION => (x, 373, w, 26),
            115 if t.page == DICTATION => (x + 15, 423, w - 30, h - 540),
            116 if t.page == DICTATION => (x, h - 75, 200, 33),
            119 | 120 if t.page == DICTATION => (x + 219, h - 80 + (id - 119) * 21, w - 219, 21),
            _ if t.page == DICTATION => return None,
            LOCATE if t.expanded && !t.editing && t.review && t.copy => {
                (x + 6, result + 52, 70, 30)
            }
            EDIT if t.expanded && !t.editing => (r - 93, result + 52, 80, 30),
            EDIT_COUNT if t.editing => (x + 173, result + 6, w - 413, 34),
            PREVIOUS if t.editing => (r - 233, result + 8, 70, 30),
            PHRASE if t.editing => (r - 160, result + 8, 79, 30),
            NEXT if t.editing => (r - 78, result + 8, 65, 30),
            REPLAY if t.editing => (x + 12, editor, 87, 30),
            SPEAKER if t.editing => (x + 108, editor, w - 325, 30),
            RESET_PHRASE if t.editing => (r - 211, editor, 197, 30),
            ORIGINAL_LABEL if t.editing => (
                x + 17,
                editor + 34,
                if t.detected_cue { 84 } else { w - 34 },
                24,
            ),
            CUE_RU | CUE_EN if t.editing && t.detected_cue => {
                (x + 106 + (id - CUE_RU) * 40, editor + 34, 39, 24)
            }
            TRANS_LABEL if t.editing => (x + 17, editor + 34 + section, w - 236, 24),
            SUGGEST if t.editing => (r - 211, editor + 31 + section, 197, 30),
            ORIGINAL | TRANS if t.editing => (
                x + 28,
                editor + 68 + if id == TRANS { section } else { 0 },
                w - 56,
                section - 48,
            ),
            EDIT_INFO if t.editing => (x + 17, bottom - 84, w - 34, 24),
            DISCARD if t.editing => (r - 286, bottom - 47, 101, 34),
            SAVE_COPY if t.editing => (r - 174, bottom - 47, 158, 34),
            SAVE_WAV if t.review && !t.editing => (r - 112, result + search + 52, 96, 30),
            WAV_FOLDER if t.wav_folder => (r - 153, result - 32, 153, 26),
            PAGE_RANGE if t.paged && !t.editing => (x + 10, result + 8, 178, 250),
            HEADER if t.paged && !t.editing => return None,
            BACK_FIVE | FORWARD_FIVE if overview > 0 => (
                x + 110 + 48 * (id - BACK_FIVE),
                result + search + 52,
                44,
                30,
            ),
            FIRST_WAVE..=LAST_WAVE
                if overview > 0 && t.wave_rows > 1 && id - FIRST_WAVE < t.wave_rows =>
            {
                (
                    x + 23,
                    result + 139 + (id - FIRST_WAVE) * t.wave_height(),
                    103,
                    t.wave_height(),
                )
            }
            _ if t.editing && !matches!(id, MESSAGE | HEADER | PLAY..=SOLO) => return None,
            _ if t.expanded && !(PLAY..=FIND).contains(&id) => return None,
            FOLDER if t.page == RECORD => (r - 144, 28, 144, 32),
            ACTIVITY if stream => (x + 19, 98, 166, 19),
            CLOCK if stream => (x + 21, 117, 161, 46),
            WAVE if stream => (x + 192, 97, w - 392, 64),
            START if stream => (
                r - if t.running { 124 } else { 155 },
                108,
                if t.running { 102 } else { 133 },
                43,
            ),
            PAUSE if stream && t.running => (r - 180, 109, 41, 41),
            SOURCES if stream => (x, 190, 166, 29),
            REFRESH if stream && !t.running => (r - if app_action { 181 } else { 40 }, 190, 40, 29),
            ADD if stream && app_action => (r - 133, 190, 133, 29),
            INPUT..=SECOND_APP if lane && t.running => (x + 49, row, w - 344, 235),
            INPUT..=SECOND_APP if lane => (x + 49, row, w - 375, 235),
            METER..=LAST_METER if lane && t.running => (r - 285, row + 3, 112, 23),
            GAIN..=LAST_GAIN if lane && t.lanes[source] => {
                if t.running {
                    (r - 163, row, 110, 30)
                } else {
                    (r - 316, row, 72, 30)
                }
            }
            MUTE..=LAST_MUTE if lane && t.lanes[source] => {
                (r - if t.running { 43 } else { 235 }, row, 30, 30)
            }
            AUTO_LANE..=LAST_AUTO_LANE if lane && !t.running && t.lanes[source] => {
                (r - 193, row, 49, 30)
            }
            FIRST_LANG..=LAST_LANG if lane && !t.running && t.lanes[source] => {
                (r - 142 + (id % 2) * 38, row, 36, 30)
            }
            REMOVE..=LAST_REMOVE if lane && !t.running && (group != 1 || t.lanes[1]) => {
                (r - 56, row, 44, 30)
            }
            TRANSLATE if stream => (x, toggle, 123, 31),
            FLOAT if stream => (x + 147, toggle, 151, 31),
            CHOOSE if t.page == FILE => (x, 79, w, 139),
            AUDIO_LABEL if t.file_streams => (x, 232, 105, 32),
            AUDIO_STREAM if t.file_streams => (x + 113, 232, w - 113, 256),
            LANGUAGE if t.page == FILE && t.archive => (x, offset, w - 304, 34),
            LANGUAGE if t.page == FILE => (x, offset, 98, 34),
            SOURCE_AUTO if t.page == FILE && !t.archive && !t.subtitle => {
                (x + 102, offset + 3, 50, 29)
            }
            SOURCE_RU | SOURCE_EN if t.page == FILE && !t.archive => (
                x + if t.subtitle { 102 } else { 154 } + (id - SOURCE_RU) * 39,
                offset + 3,
                37,
                29,
            ),
            TRANSLATE if t.page == FILE && !t.archive => {
                (x + if t.subtitle { 192 } else { 244 }, offset, 124, 34)
            }
            SWAP if t.page == TEXT => (x, offset, 240, 34),
            AUTO_LANGUAGE if t.page == TEXT && !t.running => (x + 254, offset, 104, 34),
            CLEAR_TYPED if t.page == TEXT && !t.running => (r - 238, offset, 90, 34),
            TYPED if t.page == TEXT => (x + 15, 142, w - 30, self.typed_height() - 30),
            PROCESS if !stream => (r - 139, offset, 139, 34),
            PROGRESS if t.page == FILE && !t.archive && t.running => {
                let progress = (w - 529).clamp(88, 146);
                (r - 146 - progress, offset, progress, 34)
            }
            PROGRESS if !stream && t.running => (r - 293, offset, 146, 34),
            MESSAGE if t.message => (x, result - 31, w - if t.wav_folder { 164 } else { 0 }, 24),
            HEADER if self.show_header() => (x + 16, result + 6, 154, 34),
            COPY_ORIGINAL if t.copy && t.page != TEXT => (r - 417, result + 8, 84, 30),
            COPY_TRANSLATED if t.translation => (r - 332, result + 8, 106, 30),
            EXPORT if t.export => (r - 221, result + 8, 134, 30),
            EXPAND if !t.running && (t.copy || t.review) && t.page != TEXT => {
                (r - 82, result + 8, 33, 30)
            }
            CLEAR_RESULT if t.clear => (r - 44, result + 8, 33, 30),
            FIND if t.expanded && !(t.review && t.copy) => (x + 16, result + 52, 60, 30),
            QUERY if t.expanded => (x + 92, result + 58, w - 413, 21),
            MATCHES if t.expanded => (r - 292, result + 52, 106, 30),
            RESET_QUERY if t.expanded => (r - 183, result + 52, 88, 30),
            PLAY if t.review => (x + 16, result + search + 52, 87, 30),
            POSITION if overview > 0 => (x + 208, result + search + 52, 145, 30),
            POSITION if t.review => (x + 117, result + search + 52, 145, 30),
            SEEK if overview > 0 => {
                let left = if t.wave_rows > 1 { 128 } else { 19 };
                (x + left, result + 131, w - left - 19, overview - 13)
            }
            SEEK if t.review => (
                x + 270,
                result + search + 52,
                w - wav - solo - if t.multi { 299 } else { 287 },
                30,
            ),
            SOLO if t.review && t.multi => (r - 15 - solo - wav, result + search + 52, solo, 224),
            RESULT if t.result => (
                x + 16,
                result + 58 + bar,
                w - 32,
                bottom - result - 71 - bar,
            ),
            EMPTY if !self.show_header() => (x + 16, result + 5, w - 32, bottom - result - 10),
            EMPTY if !t.result => (
                x + 16,
                result + 49 + bar,
                w - 32,
                bottom - result - 57 - bar,
            ),
            _ => return None,
        };
        Some(show)
    }
}

pub fn apply(window: HWND, screen: Screen, force: bool) {
    unsafe {
        let old = get();
        if old.dpi > 0 && screen.compact != old.screen.compact {
            change_mode(window, old, screen);
        }
        let (min_width, min_height) = screen.minimum();
        let mut client = RECT::default();
        GetClientRect(window, &mut client);
        let dpi = dpi(window);
        let width = ((client.right * 96 + dpi / 2) / dpi).max(min_width);
        let height = ((client.bottom * 96 + dpi / 2) / dpi).max(min_height);
        if !force
            && old.screen == screen
            && old.width == width
            && old.height == height
            && old.dpi == dpi
        {
            return;
        }
        let g = Geometry {
            width,
            height,
            dpi,
            screen,
        };
        CURRENT.set(g);
        let mut item = GetWindow(window, GW_CHILD);
        while !item.is_null() {
            let id = GetDlgCtrlID(item);
            if let Some((x, y, w, h)) = g.position(id) {
                // Preserve the caret and open native menus on unrelated layout changes.
                if force || g.dpi != old.dpi || old.position(id) != Some((x, y, w, h)) {
                    SetWindowPos(
                        item,
                        null_mut(),
                        g.v(x),
                        g.v(y),
                        g.v(w).max(1),
                        g.v(h).max(1),
                        SWP_NOCOPYBITS | SWP_NOZORDER | SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                }
                InvalidateRect(item, null_mut(), 0);
            } else if GetWindowLongW(item, GWL_STYLE) as u32 & WS_VISIBLE != 0 {
                ShowWindow(item, SW_HIDE);
            }
            item = GetWindow(item, GW_HWNDNEXT);
        }
        InvalidateRect(window, null_mut(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_contains_just_dictation_and_a_way_to_open_studio() {
        for (width, height) in [(COMPACT_WIDTH, COMPACT_HEIGHT), (684, 657), (1366, 768)] {
            let g = Geometry {
                width,
                height,
                dpi: 96,
                screen: Screen {
                    compact: true,
                    page: DICTATION,
                    ..Default::default()
                },
            };
            assert!(g.position(OPEN_STUDIO).is_some() && g.position(OPEN_COMPACT).is_none());
            assert!(g.position(115).is_some() && g.position(1).is_some());
            assert!((RECORD..=CUE_EN).all(|id| g.position(id).is_none()));
            let mut rects = Vec::new();
            for id in 1..=SPEECH_LABEL {
                if let Some((x, y, w, h)) = g.position(id) {
                    let h = if matches!(id, 108 | 110) { 30 } else { h };
                    assert!(
                        x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= width && y + h <= height
                    );
                    for &(n, l, t, r, b) in &rects {
                        assert!(
                            x >= r || x + w <= l || y >= b || y + h <= t,
                            "{id} overlaps {n}"
                        );
                    }
                    rects.push((id, x, y, x + w, y + h));
                }
            }
        }
    }

    #[test]
    fn recording_shows_only_active_sources_in_signal_order() {
        for mask in 1..8 {
            let lanes = [1, 2, 4].map(|bit| mask & bit != 0);
            let g = Geometry {
                width: MIN_WIDTH,
                height: MIN_HEIGHT,
                dpi: 96,
                screen: Screen {
                    page: RECORD,
                    three: true,
                    running: true,
                    lanes,
                    ..Default::default()
                },
            };
            let mut placed = 0;
            for (i, active) in lanes.into_iter().enumerate() {
                for id in [INPUT, METER, GAIN, MUTE] {
                    let pos = g.position(id + i as i32);
                    assert_eq!(pos.is_some(), active);
                    if let Some((_, y, _, _)) = pos {
                        assert!((y - (235 + 48 * placed)).abs() <= 3);
                    }
                }
                assert_eq!(g.track(i), placed as usize);
                placed += i32::from(active);
            }
            assert_eq!(g.rows(), placed);
            assert!(g.position(ADD).is_none());
        }
    }

    #[test]
    fn visible_controls_fit_without_overlapping() {
        for (width, height) in [(MIN_WIDTH, MIN_HEIGHT), (990, 704), (1366, 768)] {
            for three in [false, true] {
                for page in RECORD..=DICTATION {
                    for (busy, expanded, editing) in [
                        (false, false, false),
                        (true, false, false),
                        (false, true, false),
                        (false, true, true),
                    ] {
                        let g = Geometry {
                            width,
                            height,
                            dpi: 96,
                            screen: Screen {
                                compact: false,
                                page,
                                three,
                                message: true,
                                wav_folder: !busy && !editing && matches!(page, RECORD | FILE),
                                running: busy,
                                lanes: [true; 3],
                                result: true,
                                copy: true,
                                translation: true,
                                export: !busy,
                                review: !busy && matches!(page, RECORD | FILE),
                                wave_rows: if three { 4 } else { 2 },
                                multi: true,
                                expanded: expanded && matches!(page, RECORD | LIVE | FILE),
                                editing: editing && matches!(page, RECORD | LIVE | FILE),
                                detected_cue: editing && three,
                                paged: !busy
                                    && !editing
                                    && three
                                    && matches!(page, RECORD | LIVE | FILE),
                                archive: page == FILE && three,
                                subtitle: false,
                                file_streams: page == FILE && !three,
                                clear: !busy,
                            },
                        };
                        let mut rects = Vec::new();
                        for id in 1..=CUE_EN {
                            if let Some((x, y, w, h)) = g.position(id) {
                                let h = if matches!(
                                    id,
                                    108 | 110 | INPUT
                                        ..=SECOND_APP | SOLO | AUDIO_STREAM | PAGE_RANGE
                                ) {
                                    30
                                } else {
                                    h
                                };
                                assert!(
                                    w > 0
                                        && h > 0
                                        && x >= 0
                                        && y >= 0
                                        && x + w <= g.width
                                        && y + h <= g.height,
                                    "page={page} id={id} rect={x} {y} {w} {h}"
                                );
                                for &(other, left, top, right, bottom) in &rects {
                                    assert!(
                                        x >= right || x + w <= left || y >= bottom || y + h <= top,
                                        "page={page} busy={busy} controls {other} and {id} overlap"
                                    );
                                }
                                rects.push((id, x, y, x + w, y + h));
                            }
                        }
                    }
                }
            }
        }
    }
}
