//! Selectable, accessible transcript. Keep a plain version for comparison
//! and as a fallback on systems without the native Rich Edit control.
use super::{
    layout::{self, CUE, RESULT},
    paint::{timestamp_colors, transcript_colors},
    project::timestamp,
    ui::ACTION,
};
use dicktator_core::studio::{Cue, Meter, Mode, SpokenLanguage, Track};
use std::{fmt::Write, ptr, sync::OnceLock};
use windows::Win32::UI::Controls::RichEdit::*;
use windows_core::{IUnknown, Interface};
use windows_sys::Win32::UI::{
    Controls::{EM_GETSEL, EM_SETREADONLY},
    Shell::{DefSubclassProc, SetWindowSubclass},
};
use windows_sys::{
    Win32::{Foundation::HWND, System::LibraryLoader::*, UI::WindowsAndMessaging::*},
    core::w,
};

#[derive(Copy, Clone)]
enum Part {
    Time(usize),
    Speaker(usize),
    Original,
    Draft,
    Translation,
    Text,
    Break,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    offset: u32,
    plain_offset: u32,
    width: u32,
    start: u64,
    end: u64,
    track: usize,
}

#[derive(Default)]
pub struct Transcript {
    pub plain: String,
    parts: Vec<(Part, usize)>,
    markers: Vec<Marker>,
    units: u32,
    plain_units: u32,
}

impl Transcript {
    pub fn from_cues(mode: Mode, tracks: &[Track], cues: &[Cue], meters: &[Meter]) -> Self {
        let mut out = Self::default();
        for cue in cues {
            if mode == Mode::Text {
                out.push(Part::Text, &cue.translated);
            } else {
                out.line(
                    tracks,
                    cue.track,
                    Some((cue.start, cue.end)),
                    cue.language
                        .filter(|_| meters.is_empty() || !mode.streams()),
                    &cue.original,
                    &cue.translated,
                );
            }
        }
        for (i, meter) in meters.iter().enumerate() {
            if !meter.draft.is_empty() {
                out.line(tracks, i, None, None, &meter.draft, &meter.translated);
            }
        }
        out
    }

    pub fn clear(&mut self) {
        // Each new result is built by from_cues. None of these buffers
        // will be reused, even for a whole translated document.
        *self = Self::default();
    }
    pub fn timestamp_at(&self, offset: u32) -> Option<u64> {
        let end = self.markers.partition_point(|mark| mark.offset <= offset);
        let mark = self.markers.get(end.checked_sub(1)?)?;
        (offset - mark.offset <= mark.width).then_some(mark.start)
    }
    pub fn range(&self, row: usize, rich: bool) -> Option<(u32, u32)> {
        let mark = self.markers.get(row)?;
        let start = if rich { mark.offset } else { mark.plain_offset };
        Some((start, start + mark.width))
    }
    pub fn phrase_at(&self, offset: u32, rich: bool) -> usize {
        self.markers
            .partition_point(|mark| (if rich { mark.offset } else { mark.plain_offset }) <= offset)
            .saturating_sub(1)
    }

    // The control contains only the current page. Preserve overlapping
    // speakers and filter muted tracks even when paused at a timestamp.
    pub fn active(&self, position: u64, solo: Option<usize>) -> impl Iterator<Item = Marker> + '_ {
        self.markers.iter().copied().filter(move |marker| {
            marker.start <= position
                && position < marker.end
                && solo.is_none_or(|index| marker.track == index)
        })
    }

    fn push(&mut self, part: Part, text: &str) {
        self.plain.push_str(text);
        self.parts.push((part, self.plain.len()));
        // The standard Edit fallback expands newlines to CRLF. In Rich Edit
        // a paragraph break is one unit and embedded CRs are stripped.
        for unit in text.encode_utf16() {
            self.plain_units += 1 + u32::from(unit == 10);
            self.units += u32::from(unit != 13);
        }
        if matches!(part, Part::Break) {
            self.units -= 1; // "\n\n" becomes one RTF paragraph.
        }
    }

    fn line(
        &mut self,
        tracks: &[Track],
        track: usize,
        interval: Option<(u64, u64)>,
        language: Option<SpokenLanguage>,
        speech: &str,
        translation: &str,
    ) {
        if !self.plain.is_empty() {
            self.push(Part::Break, "\n\n");
        }
        let time = interval
            .map(|(start, _)| timestamp(start))
            .unwrap_or_else(|| "•••".into());
        if let Some((start, end)) = interval {
            self.markers.push(Marker {
                offset: self.units,
                plain_offset: self.plain_units,
                width: time.len() as u32,
                start,
                end,
                track,
            });
        }
        self.push(Part::Time(track), &format!("{time}\t"));
        if let Some(language) = language {
            let badge = match language {
                SpokenLanguage::Russian => "RU",
                SpokenLanguage::English => "EN",
            };
            self.push(Part::Speaker(track), badge);
            self.push(
                Part::Speaker(track),
                if tracks.len() > 1 { " · " } else { "  " },
            );
        }
        if tracks.len() > 1 {
            self.push(Part::Speaker(track), &format!("{}\n", tracks[track].name));
        }
        self.push(
            if interval.is_some() {
                Part::Original
            } else {
                Part::Draft
            },
            speech,
        );
        if !translation.is_empty() {
            self.push(Part::Translation, &format!("\n{translation}"));
        }
    }

    fn rtf(&self, colors: [u32; 6], interactive: bool) -> String {
        fn track_color(track: usize) -> &'static str {
            match track {
                1 => r"\cf4 ",
                2 => r"\cf5 ",
                _ => r"\cf3 ",
            }
        }

        let mut out = String::from(r"{\rtf1\ansi\deff0\uc1{\fonttbl{\f0 Segoe UI;}}{\colortbl ;");
        for value in &colors[1..] {
            let [r, g, b, _] = value.to_le_bytes();
            let _ = write!(out, r"\red{r}\green{g}\blue{b};");
        }
        out.push_str(r"}\viewkind4\pard ");
        let mut index = 0;
        for &(part, end) in &self.parts {
            let text = &self.plain[index..end];
            index = end;
            let style = match part {
                Part::Time(track) => {
                    out.push_str(r"\pard\li1185\fi-1185\tx1185\sa145\f0\fs19\b0");
                    if interactive {
                        track_color(track)
                    } else {
                        r"\cf2 "
                    }
                }
                Part::Speaker(track) => {
                    out.push_str(r"\f0\fs18\b");
                    track_color(track)
                }
                Part::Original => r"\f0\fs22\b0\cf1 ",
                Part::Draft => r"\f0\fs22\b0\cf2 ",
                Part::Translation => r"\f0\fs22\b0\cf4 ",
                Part::Text => r"\f0\fs24\b0\cf1 ",
                Part::Break => {
                    out.push_str(r"\par ");
                    continue;
                }
            };
            out.push_str(style);
            if matches!(part, Part::Text) {
                for (i, line) in text.split('\n').enumerate() {
                    if i != 0 {
                        out.push_str(r"\par ");
                    }
                    escape(&mut out, line);
                }
            } else {
                escape(&mut out, text);
            }
        }
        out.push('}');
        out
    }

    pub fn stream(&self, control: HWND, interactive: bool) -> bool {
        let input = self.rtf(transcript_colors(), interactive);
        let mut cursor = input.as_bytes();
        let mut stream = EDITSTREAM {
            dwCookie: (&raw mut cursor) as usize,
            dwError: 0,
            pfnCallback: Some(read),
        };
        // EM_STREAMIN consumes the stream synchronously on this UI thread.
        let read = unsafe {
            SendMessageW(
                control,
                EM_STREAMIN,
                SF_RTF as usize,
                (&raw mut stream) as isize,
            )
        };
        stream.dwError == 0 && read > 0
    }
}

// Native Rich Edit denies TOM formatting while ES_READONLY is set. This
// guard lives only for the synchronous UI-thread formatting calls below,
// never across input handling, a message pump or an asynchronous operation.
struct ReadOnly(HWND);

impl Drop for ReadOnly {
    fn drop(&mut self) {
        unsafe { SendMessageW(self.0, EM_SETREADONLY, 1, 0) };
    }
}

// Use a separate Text Object Model range for the timestamp. Changing the
// control's selection would disrupt copying and could scroll a long result.
// EM_GETOLEINTERFACE returns an owned reference. Release it on this thread.
pub fn highlight(edit: HWND, previous: &[Marker], active: &[Marker]) {
    let mut ole: Option<IUnknown> = None;
    unsafe {
        SendMessageW(edit, EM_GETOLEINTERFACE, 0, (&raw mut ole) as isize);
        let Some(document) = ole.and_then(|value| value.cast::<ITextDocument>().ok()) else {
            return;
        };
        let _restore = ReadOnly(edit);
        if SendMessageW(edit, EM_SETREADONLY, 0, 0) == 0 {
            return;
        }
        for (group, other, current) in [(previous, active, false), (active, previous, true)] {
            for m in group {
                if other.contains(m) {
                    continue;
                }
                let start = m.offset as i32;
                if let Ok(range) = document.Range(start, start + m.width as i32)
                    && let Ok(font) = range.GetFont()
                {
                    let (ink, fill) = timestamp_colors(m.track, current);
                    if font.SetBackColor(fill as i32).is_ok()
                        && font.SetForeColor(ink as i32).is_err()
                    {
                        let _ = font.SetBackColor(tomAutoColor.0);
                    }
                }
            }
        }
    }
}

// No RTF instructions, objects or color escapes can come from a track name,
// a translation or a recognized sentence. Unicode uses signed UTF-16 units.
fn escape(output: &mut String, input: &str) {
    for unit in input.encode_utf16() {
        match unit {
            9 => output.push_str(r"\tab "),
            10 => output.push_str(r"\line "),
            13 => (),
            92 | 123 | 125 => {
                output.push('\\');
                output.push(unit as u8 as char);
            }
            32..=126 => output.push(unit as u8 as char),
            _ => {
                let _ = write!(output, r"\u{}?", unit as i16);
            }
        }
    }
}

unsafe extern "system" fn read(cookie: usize, dst: *mut u8, length: i32, copied: *mut i32) -> u32 {
    if cookie == 0 || dst.is_null() || length < 0 || copied.is_null() {
        return 1;
    }
    unsafe {
        let cursor = &mut *(cookie as *mut &[u8]);
        let n = cursor.len().min(length as usize);
        ptr::copy_nonoverlapping(cursor.as_ptr(), dst, n);
        *cursor = &cursor[n..];
        *copied = n as i32;
    }
    0
}

unsafe extern "system" fn click_time(
    edit: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    unsafe {
        let ret = DefSubclassProc(edit, msg, w, l);
        if msg == WM_LBUTTONUP
            && layout::get().screen.review
            && (0..layout::get().v(62)).contains(&(l as i16 as i32))
        {
            let (mut from, mut to) = (0u32, 0u32);
            SendMessageW(
                edit,
                EM_GETSEL,
                (&raw mut from) as usize,
                (&raw mut to) as isize,
            );
            if from == to {
                PostMessageW(
                    GetParent(edit),
                    ACTION,
                    CUE as usize | ((from as usize) << 16),
                    0,
                );
            }
        }
        ret
    }
}

pub fn install(parent: HWND) -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    // Keep the library loaded for the lifetime of its registered window class.
    if !*LOADED.get_or_init(|| unsafe {
        !LoadLibraryExW(
            w!("msftedit.dll"),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .is_null()
    }) {
        return false;
    }
    unsafe {
        let previous = GetDlgItem(parent, RESULT);
        let style = GetWindowLongW(previous, GWL_STYLE) as u32;
        let edit = CreateWindowExW(
            0,
            MSFTEDIT_CLASS.0,
            w!(""),
            style,
            0,
            0,
            1,
            1,
            parent,
            RESULT as _,
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        if edit.is_null() {
            return false;
        }
        SetWindowPos(
            edit,
            previous,
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
        );
        let font = SendMessageW(previous, WM_GETFONT, 0, 0);
        if font != 0 {
            SendMessageW(edit, WM_SETFONT, font as usize, 0);
        }
        DestroyWindow(previous);
        SetWindowSubclass(edit, Some(click_time), 1, 0);
        SendMessageW(edit, EM_AUTOURLDETECT, 0, 0);
        SendMessageW(edit, EM_SETUNDOLIMIT, 0, 0);
        SendMessageW(edit, EM_EXLIMITTEXT, 0, i32::MAX as isize);
        true
    }
}

pub fn style(parent: HWND) {
    unsafe {
        let color = transcript_colors()[0];
        SendDlgItemMessageW(parent, RESULT, EM_SETBKGNDCOLOR, 0, color as isize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_indices_match_rich_edit_utf16_and_paragraphs() {
        let mut t = Transcript::default();
        t.line(&[], 0, Some((555, 8900)), None, "🙂 да", "yes");
        t.line(&[], 0, Some((8900, 10_000)), None, "ok", "ок");
        assert_eq!(t.timestamp_at(0), Some(555));
        assert_eq!(t.timestamp_at(9), None);
        let offset = "00:00:00\t🙂 да\nyes\n".encode_utf16().count() as u32;
        assert_eq!(t.timestamp_at(offset), Some(8900));
        assert_eq!(t.timestamp_at(offset + 7), Some(8900));
        t.clear();
        assert_eq!(t.timestamp_at(offset), None);
        assert_eq!(t.parts.capacity(), 0);
        assert_eq!(t.markers.capacity(), 0);
    }

    #[test]
    fn auto_badges_do_not_change_timestamp_hit_targets() {
        let tracks = [Track {
            name: "Mic".into(),
            language: "auto".into(),
        }];
        let mut cues = [
            Cue {
                language: Some(SpokenLanguage::Russian),
                end: 500,
                original: "Привет".into(),
                ..Cue::default()
            },
            Cue {
                language: Some(SpokenLanguage::English),
                start: 1500,
                end: 2500,
                original: "Hello".into(),
                ..Cue::default()
            },
        ];
        let t = Transcript::from_cues(Mode::File, &tracks, &cues, &[]);
        assert_eq!(t.plain, "00:00:00\tRU  Привет\n\n00:00:01\tEN  Hello");
        assert_eq!(t.timestamp_at(9), None);
        let offset = "00:00:00\tRU  Привет\n".encode_utf16().count() as u32;
        assert_eq!(t.range(1, true), Some((offset, offset + 8)));
        assert_eq!(t.timestamp_at(offset + 1), Some(1500));
        let live = Transcript::from_cues(Mode::Live, &tracks, &cues, &[Meter::default()]);
        assert!(!live.plain.contains("RU"));
        cues[1].language = None;
        let draft = Transcript::from_cues(Mode::Text, &tracks, &cues, &[]);
        assert!(!draft.plain.contains("RU"));
    }

    #[test]
    fn time_links_match_tracks_and_text_only_times_stay_neutral() {
        let mut t = Transcript::default();
        for track in 0..3 {
            t.line(&[], track, Some((1000, 2000)), None, "hello", "привет");
        }
        let links = t.rtf([0; 6], true);
        for color in 3..=5 {
            assert!(links.contains(&format!(r"\cf{color} 00:00:01")));
        }
        assert_eq!(t.rtf([0; 6], false).matches(r"\cf2 00:00:01").count(), 3);
    }

    #[test]
    fn playhead_matches_overlapping_rows_with_half_open_intervals_and_solo() {
        let mut t = Transcript::default();
        t.line(&[], 0, Some((1200, 3200)), None, "пример\r\n🙂", "example");
        t.line(&[], 1, Some((2400, 3900)), None, "test", "тест");
        let at = |ms, solo| t.active(ms, solo).map(|m| m.track).collect::<Vec<_>>();
        assert!(at(1199, None).is_empty());
        assert_eq!(at(1200, None), [0]);
        assert_eq!(at(2400, None), [0, 1]);
        assert_eq!(at(2400, Some(1)), [1]);
        assert_eq!(at(3200, None), [1]);
        assert!(at(3900, None).is_empty());
        let second = "00:00:01\tпример\n🙂\nexample\n".encode_utf16().count() as u32;
        assert_eq!(t.timestamp_at(second), Some(2400));
    }

    #[test]
    fn reveal_and_edit_agree_on_the_row_in_both_native_controls() {
        let mut t = Transcript::default();
        t.line(&[], 1, Some((0, 500)), None, "🙂\nтест", "line");
        t.line(&[], 1, Some((501, 999)), None, "да", "yes");
        let rich = "00:00:00\t🙂\nтест\nline\n".encode_utf16().count() as u32;
        let plain = "00:00:00\t🙂\r\nтест\r\nline\r\n\r\n"
            .encode_utf16()
            .count() as u32;
        for (is_rich, at) in [(true, rich), (false, plain)] {
            assert_eq!(t.range(1, is_rich), Some((at, at + 8)));
            assert_eq!(t.phrase_at(at - 1, is_rich), 0);
            assert_eq!(t.phrase_at(at, is_rich), 1);
            assert_eq!(t.range(2, is_rich), None);
        }
    }

    #[test]
    fn escapes_entire_input_including_backslashes_and_surrogates() {
        let mut result = String::new();
        escape(&mut result, "{\\rtf1}\tЯ\n🦀");
        assert_eq!(result, r"\{\\rtf1\}\tab \u1071?\line \u-10178?\u-8832?");
    }
}
