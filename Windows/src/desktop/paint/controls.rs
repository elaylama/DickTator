//! Presentation only. Buttons, check boxes, radio groups and combo boxes
//! retain the Win32 role, accessible name, value, tab order and hit testing.
use super::{brush::*, motion::State, *};
use crate::interface::tr;
use tiny_skia::{LineCap, Stroke, StrokeDash};

pub(super) fn label(id: i32) -> bool {
    matches!(
        id,
        202..=204 | 501 | 502 | CAP_COLUMN..=CAP_LAST | 102..=104
            | SPEECH_LABEL
            | 107
            | 109
            | 113
            | 114
            | 119
            | 120
            | TITLE
            | SUBTITLE
            | ACTIVITY
            | CLOCK
            | SOURCES
            | AUDIO_LABEL
            | LANGUAGE
            | PROGRESS
            | MESSAGE
            | HEADER
            | FIND
            | MATCHES
            | EDIT_COUNT
            | PHRASE
            | POSITION
            | SPEAKER
            | ORIGINAL_LABEL
            | TRANS_LABEL
            | EDIT_INFO
            | EMPTY
    )
}

pub(super) fn icon_button(id: i32) -> bool {
    matches!(id, PAUSE | MUTE..=LAST_MUTE | EXPAND | REMOVE..=LAST_REMOVE |
        CLEAR_RESULT | REFRESH | CAP_PAUSE..=CAP_CLOSE | 206)
}

// Keep full accessibility names on the native controls. Use system colours
// for glyphs that would otherwise be replaced by truncated button text.
fn contrast_button(b: &mut Brush, id: i32, enabled: bool, state: State) {
    let p = colors();
    let selected = state.selected > 0.5;
    let latched =
        selected && matches!(id, MUTE..=LAST_MUTE) || id == REMOVE && layout::get().screen.lanes[0];
    let hot = enabled && (state.down > 0.5 || state.over > 0.5 || latched);
    let tint = if !enabled {
        unsafe { GetSysColor(COLOR_GRAYTEXT) }
    } else if hot {
        p.on_accent
    } else {
        p.ink
    };
    b.pixels
        .fill(tone(if hot { p.accent } else { p.field }, 255));
    b.stroke(&rounded(inset(b.bounds(), 0.75), 5.), 1.5, &ink(tint, 255));
    let (x, y) = (b.w / 2., b.h / 2.);
    let glyph = match id {
        MUTE..=LAST_MUTE => return b.speaker(x, y, tint, selected),
        206 => CAP_CLOSE,
        PAUSE if SIGNAL.get().paused => PLAY,
        CAP_PAUSE if selected => PLAY,
        _ if id > REMOVE && id <= LAST_REMOVE => LAST_REMOVE,
        _ => id,
    };
    b.glyph(glyph, x, y, tint);
}

fn toggle(b: &mut Brush, id: i32, p: Colors, enabled: bool, state: State) {
    let cx = b.w - 24.;
    let y = b.h / 2.;
    let active = if enabled { p.accent } else { p.dim };
    let base = if p.dark { rgb(0x474b60) } else { rgb(0xadb2c2) };
    let track = mix(base, active, state.selected);
    let frame = [cx - 21., y - 10.5, 42., 21.];
    let x = cx + (state.selected - 0.5) * 21.;
    b.panel(frame, 10.5, &ink(track, if enabled { 255 } else { 159 }));
    if enabled && p.glass {
        b.glint(frame, 10.5, 20);
    }
    b.dot(x, y + 0.8, 9., PLUM, 33);
    let radius = 8.6 + state.over * 0.45;
    b.panel(
        [
            x - radius - state.down * 1.1,
            y - radius,
            2. * radius + state.down * 2.2,
            2. * radius,
        ],
        radius,
        &ink(mix(WHITE, p.on_accent, state.selected), 245),
    );
    if matches!(id, 111 | 112) {
        b.symbol(id, 15., y, p.accent);
    }
}

fn drop_area(b: &mut Brush, p: Colors, hot: f32) {
    let frame = b.bounds();
    b.panel(frame, 20., &ink(mix(p.field, p.selected, hot * 0.5), 233));
    if p.glass {
        b.rim(frame, 20., if p.dark { 64 } else { 251 });
    }
    let stroke = Stroke {
        width: 1.2,
        line_cap: LineCap::Round,
        dash: StrokeDash::new(vec![5., 5.], 0.),
        ..Default::default()
    };
    b.pixels.stroke_path(
        &rounded(inset(frame, 6.5), 15.),
        &ink(p.accent, (93. + hot * 104.) as u8),
        &stroke,
        b.transform,
        None,
    );
    b.documents(p, if p.motion { hot } else { 0. });
}

fn transport(b: &mut Brush, id: i32, enabled: bool, state: State) {
    let p = colors();
    let mid = b.h / 2.;
    let rect = inset(b.bounds(), state.down * 1.3 + 0.35);
    if id == PAUSE {
        b.panel(rect, mid, &ink(WHITE, (58. + state.over * 30.) as u8));
        b.glyph(
            if SIGNAL.get().paused { PLAY } else { PAUSE },
            b.w / 2.,
            mid,
            if enabled { WHITE } else { rgb(0xc3bdd4) },
        );
    } else {
        let color = mix(
            mix(rgb(0xff86ab), WHITE, state.over * 0.22),
            PLUM,
            state.down * 0.13,
        );
        b.panel(rect, mid, &ink(color, if enabled { 255 } else { 180 }));
        if p.glass {
            b.glint(rect, mid, 90);
        }
        if layout::get().screen.running {
            b.glyph(CAP_STOP, 26., mid, PLUM);
        } else {
            b.stroke(
                &rounded([22., mid - 5.8, 11.6, 11.6], 6.),
                4.4,
                &ink(PLUM, 255),
            );
        }
    }
}

fn nav(b: &mut Brush, id: i32, p: Colors, state: State) -> u32 {
    let mid = b.h / 2.;
    let chosen = state.selected;
    let hover = state.over;
    let press = state.down;
    let base = if id == OPEN_COMPACT { p.dim } else { p.ink };
    let c = mix(base, p.accent, chosen);
    let frame = inset(b.bounds(), 0.4 + press * 1.8);
    if hover > 0. || press > 0. {
        b.panel(frame, mid, &ink(p.ink, (hover * 14. + press * 9.) as u8));
    }
    if chosen > 0. {
        b.panel(frame, mid, &ink(p.selected, (242. * chosen) as u8));
        if p.glass {
            b.rim(
                frame,
                mid,
                ((if p.dark { 67. } else { 245. }) * chosen) as u8,
            );
        }
    }
    b.glyph(id, 22. + press, mid, c);
    if SIGNAL.get().active == id {
        b.dot(b.w - 15., mid, 7., p.accent, 35);
        b.dot(b.w - 15., mid, 3.5, p.accent, 255);
    }
    c
}

struct Caption {
    bounds: RECT,
    flags: u32,
    color: u32,
    visible: bool,
}

impl Caption {
    fn new(area: RECT, color: u32) -> Self {
        Self {
            bounds: area,
            color,
            visible: true,
            flags: DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_CENTER | DT_NOPREFIX,
        }
    }
    fn inset(&mut self, left: i32, right: i32) {
        self.bounds.left += layout::get().v(left);
        self.bounds.right -= layout::get().v(right);
    }
    fn left(&mut self, left: i32, right: i32) {
        self.inset(left, right);
        self.flags &= !DT_CENTER;
    }
}

fn static_item(b: &mut Brush, id: i32, text: &mut Caption, p: Colors) {
    text.color = p.text(id);
    text.left(0, 0);
    match id {
        104 | ACTIVITY => {
            let color = if id == ACTIVITY {
                if layout::get().screen.running && !SIGNAL.get().paused {
                    PINK
                } else {
                    SEA
                }
            } else {
                text.color
            };
            let x = if id == 104 { 6.5 } else { 10. };
            b.dot(x, b.h / 2., 6.4, color, 46);
            b.dot(x, b.h / 2., 3.2, color, 255);
            text.inset(if id == 104 { 17 } else { 21 }, 0);
        }
        EMPTY => {
            text.flags |= DT_CENTER;
            if b.h > 98. {
                b.dot(b.w / 2., b.h / 2. - 17., 22., p.violet, 25);
                b.glyph(EMPTY, b.w / 2., b.h / 2. - 17., p.violet);
                text.bounds.top += layout::get().v(53);
            }
        }
        POSITION | PHRASE => text.flags |= DT_CENTER,
        _ => {}
    }
}

fn button_item(b: &mut Brush, id: i32, text: &mut Caption, p: Colors, enabled: bool, state: State) {
    let g = layout::get();
    let mid = b.h / 2.;
    let central = b.w / 2.;
    let area = inset(b.bounds(), 0.35 + state.down);
    let hot = (state.over + state.down).min(1.);
    let pressed = mix(p.selected, p.line, state.down);
    let active = state.selected;
    let dimmed = |c| if enabled { c } else { p.dim };
    let ink_color = dimmed(p.ink);
    let only_icon = |b: &mut Brush, id, c, text: &mut Caption| {
        b.glyph(id, central, mid, c);
        text.visible = false;
    };
    match id {
        RECORD..=DICTATION | OPEN_COMPACT => {
            text.color = nav(b, id, p, state);
            text.left(44, if id == OPEN_COMPACT { 3 } else { 19 });
        }
        FIRST_WAVE..=LAST_WAVE => {
            let (tint, solo) = timeline::indicator(id);
            text.color = dimmed(tint);
            b.panel(area, 9., &ink(p.line, (hot * 240.) as u8));
            b.dot(9., mid, 4., text.color, 255);
            if solo {
                b.dot(9., mid, 2., p.field, 255);
            }
            text.left(20, 3);
        }
        111 | 112 | TRANSLATE | FLOAT | AUTO_LANGUAGE => {
            toggle(b, id, p, enabled, state);
            text.left(if matches!(id, 111 | 112) { 38 } else { 1 }, 50);
            text.color = mix(ink_color, p.accent, hot * 0.75);
        }
        302
        | 303
        | SPEECH_AUTO
        | AUTO_LANE..=SOURCE_AUTO
        | FIRST_LANG..=LAST_LANG
        | SOURCE_RU
        | SOURCE_EN
        | CUE_RU
        | CUE_EN => {
            let fill = mix(p.accent, p.ink, state.down * 0.12);
            if hot > 0. {
                b.panel(area, mid, &ink(p.ink, (hot * 22.) as u8));
            }
            if active > 0. {
                b.panel(area, mid, &ink(fill, (active * 255.) as u8));
            }
            text.color = mix(p.dim, p.on_accent, active);
        }
        START | PAUSE => {
            transport(b, id, enabled, state);
            if id == START {
                text.color = PLUM;
                text.inset(28, 5);
            } else {
                text.visible = false;
            }
        }
        GAIN..=LAST_GAIN => {
            b.panel(area, mid, &ink(p.ink, (17. + hot * 24.) as u8));
            text.color = ink_color;
            text.inset(3, 16);
            b.glyph(108, b.w - 13., mid, p.dim);
        }
        MUTE..=LAST_MUTE => {
            let track = timeline::color(g.track((id - MUTE) as usize));
            let color = dimmed(mix(track, p.dim, active));
            b.dot(central, mid, mid - 0.5, color, (28. + 30. * hot) as u8);
            b.speaker(central, mid, color, active >= 0.5);
            text.visible = false;
        }
        CHOOSE => {
            drop_area(b, p, hot);
            text.color = ink_color;
            text.inset(20, 20);
            text.bounds.top += g.v(26);
        }
        EXPAND | REMOVE..=LAST_REMOVE | CLEAR_RESULT | REFRESH => {
            if hot > 0. {
                b.panel(area, mid, &ink(pressed, (hot * 255.) as u8));
            }
            only_icon(
                b,
                if id > REMOVE && id <= LAST_REMOVE {
                    LAST_REMOVE
                } else {
                    id
                },
                if id == REMOVE && !g.screen.lanes[0] {
                    p.dim
                } else {
                    text.color
                },
                text,
            );
        }
        CAP_PAUSE..=CAP_CLOSE => {
            if id == CAP_STOP {
                b.panel(area, mid, &ink(mix(PINK, WHITE, hot * 0.28), 255));
            } else if id != CAP_CLOSE || hot > 0. {
                b.panel(area, mid, &ink(WHITE, (40. + hot * 40.) as u8));
                if p.glass {
                    b.rim(area, mid, 55);
                }
            }
            let icon = if id == CAP_PAUSE && state.selected >= 0.5 {
                PLAY
            } else {
                id
            };
            only_icon(b, icon, if id == CAP_STOP { PLUM } else { WHITE }, text);
        }
        205 => {
            b.panel(area, mid, &ink(mix(p.accent, p.ink, hot * 0.12), 255));
            text.color = p.on_accent;
        }
        206 => {
            b.panel(area, mid, &ink(p.ink, (31. + hot * 20.) as u8));
            only_icon(b, CAP_CLOSE, p.dim, text);
        }
        1 | OPEN_STUDIO | PROCESS | PLAY | FOLDER | EXPORT | SWAP | 116 | SAVE_COPY | DISCARD
        | SAVE_WAV => {
            let primary = matches!(id, 1 | PROCESS | PLAY | SAVE_COPY);
            let base = if !enabled {
                p.line
            } else if primary {
                p.accent
            } else {
                p.field
            };
            let hover = if primary {
                mix(base, p.ink, 0.12)
            } else {
                p.selected
            };
            let tint = mix(base, hover, hot);
            b.panel(area, mid, &ink(tint, if primary { 255 } else { 225 }));
            if p.glass && !primary {
                b.rim(area, mid, if p.dark { 60 } else { 245 });
            }
            if primary && enabled {
                text.color = p.on_accent;
            }
            if matches!(id, SWAP | FOLDER | OPEN_STUDIO) {
                b.glyph(id, 20., mid, text.color);
                text.inset(32, 9);
            } else {
                text.inset(5, 5);
            }
        }
        _ => {
            if hot > 0. {
                b.panel(area, mid, &ink(pressed, (hot * 246.) as u8));
            }
            if matches!(id, COPY_ORIGINAL | COPY_TRANSLATED) {
                b.glyph(id, 13., mid, text.color);
                text.inset(21, 2);
            }
            if matches!(id, 118 | CLEAR_TYPED) && !enabled {
                text.visible = false;
            }
        }
    }
}

fn combo_item(b: &mut Brush, id: i32, text: &mut Caption, p: Colors, enabled: bool, state: State) {
    let g = layout::get();
    let source = (INPUT..=SECOND_APP).contains(&id);
    let empty = source && !g.screen.lanes[(id - INPUT) as usize];
    text.color = if empty || !enabled && !source {
        p.dim
    } else {
        p.ink
    };
    let opacity = if source { 0. } else { 15. };
    let a = (opacity + state.over * 15. + state.down * 8.) as u8;
    if a > 0 {
        b.panel(inset(b.bounds(), 0.4), 10., &ink(p.ink, a));
    }
    text.left(if source { 5 } else { 10 }, if enabled { 27 } else { 5 });
    if enabled {
        b.glyph(108, b.w - 14., b.h / 2., p.dim);
    }
}

// Keep the full hint in one native label for Narrator. On screen, group
// the hold key with its verb and align the cancel shortcut with the field.
fn shortcut(b: &mut Brush, dc: HDC, area: RECT, title: &[u16], p: Colors) -> bool {
    let Some(space) = title.iter().position(|&unit| unit == 32) else {
        return false;
    };
    let Some(split) = title.iter().position(|&unit| unit == 0xb7) else {
        return false;
    };
    let mut key = &title[space + 1..split];
    while key.last() == Some(&32) {
        key = &key[..key.len() - 1];
    }
    let mut cancel = &title[split + 1..];
    while cancel.first() == Some(&32) {
        cancel = &cancel[1..];
    }
    let measure = |value: &[u16]| {
        let mut size = SIZE::default();
        unsafe {
            GetTextExtentPoint32W(dc, value.as_ptr(), value.len() as i32, &mut size);
        }
        size.cx
    };
    let g = layout::get();
    let left = measure(&title[..space]) + g.v(7);
    let right = left + measure(key) + g.v(16);
    if right + g.v(14) + measure(cancel) >= area.right {
        return false;
    }
    let scale = 96. / g.dpi as f32;
    let rect = [
        left as f32 * scale,
        (b.h - 20.) / 2.,
        (right - left) as f32 * scale,
        20.,
    ];
    b.panel(rect, 5., &ink(p.ink, 16));
    b.stroke(&rounded(inset(rect, 0.55), 5.), 1.1, &ink(p.ink, 92));
    b.blit(dc, area);
    let mut verb = Caption::new(area, p.dim);
    verb.left(0, 0);
    draw_title(dc, &mut verb, &title[..space]);
    let mut cap = Caption::new(area, p.ink);
    cap.bounds.left = left;
    cap.bounds.right = right;
    draw_title(dc, &mut cap, key);
    let mut esc = Caption::new(area, p.dim);
    esc.flags = esc.flags & !DT_CENTER | DT_RIGHT;
    draw_title(dc, &mut esc, cancel);
    true
}

fn draw_title(dc: HDC, caption: &mut Caption, title: &[u16]) {
    if !caption.visible || title.is_empty() {
        return;
    }
    unsafe {
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, caption.color);
        DrawTextW(
            dc,
            title.as_ptr(),
            title.len() as i32,
            &mut caption.bounds,
            caption.flags,
        );
    }
}

pub(super) fn draw_control(hwnd: HWND, dc: HDC, id: i32) {
    let g = layout::get();
    let p = colors();
    let mut area = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut area);
        let popup = matches!(id, 202..=206 | 501..=CAP_CLOSE | CAP_COLUMN..=CAP_LAST);
        if area.right <= 0 || area.bottom <= 0 || (!popup && g.dpi == 0) {
            return;
        }
        let saved = SaveDC(dc);
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        let mut title = [0u16; 512];
        let len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as _).max(0) as usize;
        let title = &title[..len];
        let enabled = IsWindowEnabled(hwnd) != 0;
        let mut text = Caption::new(area, if enabled { p.accent } else { p.dim });
        if matches!(id, 202..=204 | 501 | 502 | CAP_COLUMN..=CAP_LAST) {
            panel::label(hwnd, id, dc, area, title);
            RestoreDC(dc, saved);
            return;
        }
        let canvas = if matches!(id, 205 | 206 | CAP_PAUSE..=CAP_CLOSE) {
            panel::tile(hwnd, id, area)
        } else {
            plate::tile(id, area)
        };
        if let Some(mut b) = canvas {
            if label(id) {
                if id == 114 && shortcut(&mut b, dc, area, title, p) {
                    RestoreDC(dc, saved);
                    return;
                }
                static_item(&mut b, id, &mut text, p);
            } else {
                let pressed =
                    !combo(id) && SendMessageW(hwnd, BM_GETSTATE, 0, 0) as u32 & BST_PUSHED != 0;
                let checked = if id == CAP_PAUSE {
                    GetWindowLongPtrW(GetParent(hwnd), GWLP_USERDATA) != 0
                } else if (RECORD..=DICTATION).contains(&id) {
                    g.screen.page == id
                } else {
                    !combo(id) && SendMessageW(hwnd, BM_GETCHECK, 0, 0) as u32 == BST_CHECKED
                };
                let state = motion::animate(
                    hwnd,
                    State::new(enabled && HOVER.get() == hwnd, pressed, checked),
                );
                if p.contrast {
                    contrast_button(&mut b, id, enabled, state);
                    text.visible = false;
                } else if combo(id) {
                    combo_item(&mut b, id, &mut text, p, enabled, state);
                } else {
                    button_item(&mut b, id, &mut text, p, enabled, state);
                }
                if GetFocus() == hwnd
                    && SendMessageW(hwnd, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0
                {
                    let c = if p.contrast {
                        if checked
                            || state.down > 0.5
                            || state.over > 0.5
                            || id == REMOVE && g.screen.lanes[0]
                        {
                            p.on_accent
                        } else {
                            p.ink
                        }
                    } else if id == START {
                        PLUM
                    } else if id == PAUSE {
                        WHITE
                    } else if matches!(id, 1 | PROCESS | PLAY | SAVE_COPY)
                        || checked
                            && matches!(
                                id,
                                302 | 303 | SPEECH_AUTO | AUTO_LANE..=SOURCE_AUTO | FIRST_LANG..=LAST_LANG | SOURCE_RU | SOURCE_EN | CUE_RU | CUE_EN
                            )
                    {
                        p.on_accent
                    } else {
                        p.accent
                    };
                    let radius = if id == CHOOSE {
                        18.
                    } else if combo(id) {
                        8.
                    } else {
                        b.h / 2.
                    };
                    b.stroke(&rounded(inset(b.bounds(), 2.), radius), 1.6, &ink(c, 255));
                }
                if state.down > 0.48 && p.motion {
                    OffsetRect(&mut text.bounds, 0, 1);
                }
            }
            b.blit(dc, area);
        } else {
            Canvas(dc).fill(area, p.background(id));
            text.color = p.text(id);
        }
        if id == CHOOSE {
            let detail = wide(tr(
                "Аудио · Видео · Субтитры · Проекты",
                "Audio · Video · Subtitles · Projects",
            ));
            let mut line = Caption::new(area, p.dim);
            line.bounds.top += g.v(76);
            let small = SendDlgItemMessageW(GetParent(hwnd), LANGUAGE, WM_GETFONT, 0, 0);
            if small != 0 {
                SelectObject(dc, small as _);
            }
            draw_title(dc, &mut line, &detail[..detail.len() - 1]);
            if font != 0 {
                SelectObject(dc, font as _);
            }
        }
        draw_title(dc, &mut text, title);
        RestoreDC(dc, saved);
    }
}
