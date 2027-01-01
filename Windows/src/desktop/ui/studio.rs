//! Create the Studio controls only when a user opens Studio or a file.
//! A native edit keeps its original notification target. Create each child
//! directly on the final dialog, never under a temporary parent.
use super::*;
use crate::interface::tr;
use windows_sys::Win32::System::SystemServices::{
    SS_CENTER, SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_NOPREFIX, SS_OWNERDRAW,
};

enum Kind {
    Button,
    Check,
    Edit,
    Label,
    Language,
    Menu,
    Meter,
    Seek,
}
use Kind::*;

// Declaration order is also the keyboard traversal order. The native text
// remains available to Narrator when an action uses a symbol on screen.
static ITEMS: std::sync::LazyLock<[(i32, Kind, &str); 94]> = std::sync::LazyLock::new(|| {
    [
        (SUBTITLE, Label, ""),
        (FOLDER, Button, tr("Папка записи", "Recording folder")),
        (ACTIVITY, Label, tr("Готов к записи", "Ready to record")),
        (CLOCK, Label, "00:00:00"),
        (WAVE, Meter, ""),
        (START, Button, tr("Записать", "Record")),
        (PAUSE, Button, tr("Пауза", "Pause")),
        (SOURCES, Label, tr("Источники", "Sources")),
        (REFRESH, Button, tr("Обновить", "Refresh")),
        (ADD, Button, tr("+ Приложение", "+ App")),
        (INPUT, Menu, ""),
        (METER, Meter, ""),
        (AUTO_LANE, Language, tr("Авто", "Auto")),
        (FIRST_LANG, Language, "RU"),
        (FIRST_LANG + 1, Language, "EN"),
        (REMOVE, Button, tr("Выкл.", "Off")),
        (GAIN, Button, ""),
        (MUTE, Check, ""),
        (FIRST_APP, Menu, ""),
        (METER + 1, Meter, ""),
        (AUTO_LANE + 1, Language, tr("Авто", "Auto")),
        (FIRST_LANG + 2, Language, "RU"),
        (FIRST_LANG + 3, Language, "EN"),
        (REMOVE + 1, Button, tr("Убрать приложение", "Remove app")),
        (GAIN + 1, Button, ""),
        (MUTE + 1, Check, ""),
        (SECOND_APP, Menu, ""),
        (LAST_METER, Meter, ""),
        (LAST_AUTO_LANE, Language, tr("Авто", "Auto")),
        (FIRST_LANG + 4, Language, "RU"),
        (LAST_LANG, Language, "EN"),
        (LAST_REMOVE, Button, tr("Убрать приложение", "Remove app")),
        (LAST_GAIN, Button, ""),
        (LAST_MUTE, Check, ""),
        (TRANSLATE, Check, tr("Перевод", "Translate")),
        (FLOAT, Check, tr("Поверх окон", "Always on top")),
        (CHOOSE, Button, tr("Выбрать файл", "Choose file")),
        (AUDIO_LABEL, Label, tr("Звук файла", "File audio")),
        (AUDIO_STREAM, Menu, ""),
        (LANGUAGE, Label, tr("Язык речи", "Speech")),
        (SOURCE_AUTO, Language, tr("Авто", "Auto")),
        (SOURCE_RU, Language, "RU"),
        (SOURCE_EN, Language, "EN"),
        (
            SWAP,
            Button,
            tr("С русского на английский", "Russian to English"),
        ),
        (AUTO_LANGUAGE, Check, tr("Авто", "Auto")),
        (CLEAR_TYPED, Button, tr("Очистить", "Clear")),
        (TYPED, Edit, ""),
        (PROCESS, Button, tr("Распознать", "Transcribe")),
        (PROGRESS, Label, ""),
        (MESSAGE, Label, ""),
        (
            WAV_FOLDER,
            Button,
            tr("Открыть папку WAV", "Open WAV folder"),
        ),
        (HEADER, Label, tr("Расшифровка", "Transcript")),
        (COPY_ORIGINAL, Button, tr("Коп. текст", "Copy text")),
        (
            COPY_TRANSLATED,
            Button,
            tr("Коп. перевод", "Copy translation"),
        ),
        (EXPORT, Button, tr("Сохранить", "Save")),
        (EXPAND, Button, ""),
        (
            CLEAR_RESULT,
            Button,
            tr("Очистить результат", "Clear result"),
        ),
        (FIND, Label, tr("Поиск", "Search")),
        (LOCATE, Button, tr("К фразе", "Locate")),
        (PAGE_RANGE, Menu, ""),
        (QUERY, Edit, ""),
        (MATCHES, Label, ""),
        (RESET_QUERY, Button, tr("Сбросить", "Reset")),
        (EDIT, Button, tr("Правка", "Edit")),
        (EDIT_COUNT, Label, ""),
        (PREVIOUS, Button, tr("Назад", "Back")),
        (PHRASE, Label, ""),
        (NEXT, Button, tr("Далее", "Next")),
        (PLAY, Button, ""),
        (BACK_FIVE, Button, ""),
        (FORWARD_FIVE, Button, ""),
        (POSITION, Label, ""),
        (SOLO, Menu, ""),
        (SAVE_WAV, Button, ""),
        (FIRST_WAVE, Button, ""),
        (FIRST_WAVE + 1, Button, ""),
        (FIRST_WAVE + 2, Button, ""),
        (LAST_WAVE, Button, ""),
        (
            SEEK,
            Seek,
            tr("Позиция воспроизведения", "Playback position"),
        ),
        (REPLAY, Button, ""),
        (SPEAKER, Label, ""),
        (
            RESET_PHRASE,
            Button,
            tr("Вернуть исходный текст", "Restore original text"),
        ),
        (ORIGINAL_LABEL, Label, ""),
        (CUE_RU, Language, "RU"),
        (CUE_EN, Language, "EN"),
        (ORIGINAL, Edit, ""),
        (TRANS_LABEL, Label, ""),
        (SUGGEST, Button, ""),
        (TRANS, Edit, ""),
        (EDIT_INFO, Label, ""),
        (DISCARD, Button, tr("Отмена", "Cancel")),
        (SAVE_COPY, Button, tr("Сохранить копию", "Save a copy")),
        (RESULT, Edit, ""),
        (
            EMPTY,
            Label,
            tr(
                "Здесь появятся речь и перевод",
                "Speech and translation will appear here",
            ),
        ),
    ]
});

impl Kind {
    fn control(&self, id: i32) -> (windows_sys::core::PCWSTR, u32) {
        let group = WS_TABSTOP | WS_GROUP;
        match self {
            Button => (WC_BUTTONW, WS_TABSTOP),
            Check => (WC_BUTTONW, WS_TABSTOP | BS_AUTOCHECKBOX as u32),
            Language => {
                let first = matches!(id, AUTO_LANE..=SOURCE_AUTO | CUE_RU);
                (
                    WC_BUTTONW,
                    (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32 | if first { group } else { 0 },
                )
            }
            Edit => {
                let multiline = group | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
                let style = match id {
                    QUERY => group | ES_AUTOHSCROLL as u32,
                    RESULT => multiline | ES_READONLY as u32,
                    _ => multiline | ES_WANTRETURN as u32,
                };
                (WC_EDITW, style)
            }
            Label => (
                WC_STATICW,
                SS_NOPREFIX
                    | SS_CENTERIMAGE
                    | if id == EMPTY {
                        SS_CENTER
                    } else {
                        SS_ENDELLIPSIS
                    },
            ),
            Menu => (WC_COMBOBOXW, group | WS_VSCROLL | CBS_DROPDOWNLIST as u32),
            Meter => (WC_STATICW, SS_OWNERDRAW),
            Seek => (TRACKBAR_CLASSW, group | TBS_NOTICKS),
        }
    }
}

// Each group has one permanent representative. Once created, its controls
// survive navigation, lock and tray transitions without losing native state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    Common,
    Capture,
    Import,
    Review,
}

impl Group {
    fn of(id: i32) -> Self {
        match id {
            FOLDER..=LAST_REMOVE | FLOAT | GAIN..=LAST_MUTE | AUTO_LANE..=LAST_AUTO_LANE => {
                Self::Capture
            }
            CHOOSE..=PROGRESS | AUDIO_LABEL | AUDIO_STREAM | AUTO_LANGUAGE | SOURCE_AUTO => {
                Self::Import
            }
            PLAY..=SOLO
            | QUERY..=RESET_QUERY
            | FIND
            | SAVE_WAV
            | EDIT..=LAST_WAVE
            | LOCATE
            | CUE_RU
            | CUE_EN => Self::Review,
            _ => Self::Common,
        }
    }

    pub(super) fn loaded(self, window: HWND) -> bool {
        let id = match self {
            Self::Common => RESULT,
            Self::Capture => INPUT,
            Self::Import => TYPED,
            Self::Review => SEEK,
        };
        unsafe { !GetDlgItem(window, id).is_null() }
    }
}

pub(super) fn install(window: HWND, group: Group) -> Option<Vec<HWND>> {
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let mut children = Vec::new();
        for (id, kind, text) in ITEMS.iter() {
            if Group::of(*id) != group {
                continue;
            }
            let (class, style) = kind.control(*id);
            // Leave WS_VISIBLE off until the layout for this page is ready.
            let control = CreateWindowExW(
                0,
                class,
                wide(text).as_ptr(),
                WS_CHILD | style,
                0,
                0,
                1,
                1,
                window,
                *id as _,
                instance,
                null_mut(),
            );
            if control.is_null() {
                for child in children {
                    DestroyWindow(child);
                }
                return None;
            }
            children.push(control);
        }
        Some(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn studio_controls_have_independent_ids_and_native_language_groups() {
        let mut ids = std::collections::HashSet::new();
        for (id, kind, text) in ITEMS.iter() {
            assert!(*id >= SUBTITLE && ids.insert(*id));
            let (_, flags) = kind.control(*id);
            assert_eq!(flags & WS_VISIBLE, 0);
            if matches!(kind, Language) {
                // The editor chooses the language of one phrase. Unlike
                // source pickers, it has no Auto entry to start the group.
                let first = *id == CUE_RU || *text == tr("Авто", "Auto");
                assert_eq!(flags & WS_GROUP != 0, first);
                assert_eq!(flags & WS_TABSTOP != 0, first);
            }
        }
    }
}
