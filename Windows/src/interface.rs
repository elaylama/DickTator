//! One process-wide display language. Speech choices, registry values and saved
//! track IDs are independent of Windows language and regional number formats.
use std::sync::LazyLock;

static ENGLISH: LazyLock<bool> = LazyLock::new(|| {
    // Lets an installed build run its UI checks in both languages without
    // editing the Windows profile or persisting an application setting.
    if let Ok(value) = std::env::var("DICKTATOR_UI_LANGUAGE")
        && let Some(preference) = english_tag(&value)
    {
        return preference;
    }
    system_english()
});

fn english_tag(tag: &str) -> Option<bool> {
    let base = tag.split(['-', '_']).next()?;
    if base.eq_ignore_ascii_case("en") {
        Some(true)
    } else if base.eq_ignore_ascii_case("ru") {
        Some(false)
    } else {
        None
    }
}

#[cfg(windows)]
fn system_english() -> bool {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut length) = (0, 0);
    // SAFETY: the sizing call returns a MULTI_SZ length in UTF-16 code units.
    unsafe {
        if GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut length,
        ) == 0
            || !(2..=65_536).contains(&length)
        {
            return true;
        }
        let mut buffer = vec![0; length as usize];
        if GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            buffer.as_mut_ptr(),
            &mut length,
        ) == 0
        {
            return true;
        }
        buffer
            .split(|c| *c == 0)
            .take(count as usize)
            .find_map(|tag| english_tag(&String::from_utf16_lossy(tag)))
            .unwrap_or(true)
    }
}

#[cfg(not(windows))]
fn system_english() -> bool {
    true
}

#[inline]
pub fn english() -> bool {
    *ENGLISH
}

#[inline]
pub fn tr(ru: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { ru }
}

/// Only for diagnostics crossing the engine boundary, never for user text.
#[cfg(windows)]
pub fn diagnostic(raw: &str) -> &str {
    if english() {
        dicktator_core::messages::english_message(raw).unwrap_or(raw)
    } else {
        raw
    }
}

// Select the literal before formatting. In particular, this avoids converting
// an application's name, a file path or a transcript to a translation key.
#[cfg(windows)]
macro_rules! ui_format {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::interface::english() {
            format!($en $(, $arg)*)
        } else {
            format!($ru $(, $arg)*)
        }
    };
}

// The caller imports w! from either windows or windows-sys.
#[cfg(windows)]
macro_rules! ui_wide {
    ($ru:literal, $en:literal) => {
        if $crate::interface::english() {
            w!($en)
        } else {
            w!($ru)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ui_language_in_preference_order_without_using_region() {
        let choose = |languages: &[&str]| {
            languages
                .iter()
                .find_map(|t| english_tag(t))
                .unwrap_or(true)
        };
        assert!(!choose(&["fr-CA", "RU-gb", "en"]));
        assert!(choose(&["en_RU", "ru"]));
        assert!(choose(&["fr", "de"]));
        assert!(choose(&[]));
        assert_eq!(english_tag("rus"), None);
    }
}
