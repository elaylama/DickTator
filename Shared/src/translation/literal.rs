//! Literal text in messages, imported subtitles and user edits. A translated
//! URL, address or build identifier may look plausible but no longer work.
use std::ops::Range;

fn verbatim(token: &str) -> bool {
    let mut bytes = token.bytes();
    if token.contains("://")
        || token.starts_with("www.")
        || token.starts_with("\\\\")
        || token
            .strip_prefix('/')
            .is_some_and(|p| !p.is_empty() && p.contains('/'))
        || token.starts_with("~/")
        || (bytes.next().is_some_and(|c| c.is_ascii_alphabetic())
            && bytes.next() == Some(b':')
            && matches!(bytes.next(), Some(b'\\' | b'/')))
    {
        return true;
    }
    if let Some((local, domain)) = token.split_once('@') {
        return if local.is_empty() {
            !domain.is_empty() && domain.chars().all(|c| c.is_alphanumeric() || c == '_')
        } else {
            domain
                .split_once('.')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        };
    }
    // Keep version numbers and dotted dates. Leave normal decimals,
    // percentages and units to the translator.
    let version = token.strip_prefix(['v', 'V']).unwrap_or(token);
    let core = version.split(['-', '+']).next().unwrap_or("");
    core.bytes().filter(|c| *c == b'.').count() >= 2
        && core
            .split('.')
            .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
}

/// Ranges are ordered, non-overlapping UTF-8 byte spans. Delimiters around
/// a link belong to its sentence. Inline code may contain spaces.
pub(crate) fn ranges(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let rest = &text[at..];
            let c = rest.chars().next()?;
            if c.is_whitespace() || "([{\"'«“<".contains(c) {
                at += c.len_utf8();
                continue;
            }
            let start = at;
            if c == '`' {
                at += 1;
                if let Some(len) = rest[1..].find(['`', '\n', '\r'])
                    && rest.as_bytes()[len + 1] == b'`'
                {
                    at += len + 1;
                    return Some(start..at);
                }
                continue;
            }
            let n = rest
                .find(|ch: char| ch.is_whitespace() || ch == '`')
                .unwrap_or(rest.len());
            at += n;
            let token = rest[..n].trim_end_matches(|ch: char| ".,!?:;…\"'»”]}>".contains(ch));
            let token = if token.contains('(') {
                token
            } else {
                token.trim_end_matches(')')
            };
            if verbatim(token) {
                return Some(start..start + token.len());
            }
        }
    })
}

// Only restore when each marker survives once in the right order. Never
// substitute into an already restored fragment, even on malformed output.
fn restore(masked: &str, slots: &[(String, &str)]) -> Option<String> {
    let mut rest = masked;
    let mut result = String::new();
    for (marker, value) in slots {
        if masked.matches(marker).count() != 1 {
            return None;
        }
        let (head, tail) = rest.split_once(marker)?;
        if head.ends_with(|c: char| c.is_ascii_digit())
            || tail.starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        result.push_str(head);
        result.push_str(value);
        rest = tail;
    }
    result.push_str(rest);
    Some(result)
}

pub(super) fn translate(input: &str, translate: impl Fn(&str) -> String) -> String {
    let spans = ranges(input).collect::<Vec<_>>();
    if spans.is_empty() {
        return translate(input);
    }
    let mut start = 0;
    let mut masked = String::new();
    let mut slots = Vec::with_capacity(spans.len());
    let mut id = 941_807_usize;
    for span in &spans {
        let token = loop {
            let value = id.to_string();
            id += 1;
            if !input.contains(&value) {
                break value;
            }
        };
        masked.push_str(&input[start..span.start]);
        masked.push_str(&token);
        slots.push((token, &input[span.clone()]));
        start = span.end;
    }
    masked.push_str(&input[start..]);
    if !masked.chars().any(char::is_alphabetic) {
        return input.to_owned();
    }
    // Preserve the natural word order and context if the original can be
    // translated intact. Compare *all* spans so a repeated address cannot
    // be silently replaced by an earlier one. Skip very long identifiers.
    if spans.iter().all(|span| span.len() <= 96) {
        let result = translate(input);
        if ranges(&result)
            .map(|span| &result[span])
            .eq(slots.iter().map(|(_, text)| *text))
        {
            return result;
        }
    }
    if let Some(result) = restore(&translate(&masked), &slots) {
        return result;
    }

    // The model may reformat a number, drop a marker or repeat it. Translate
    // only the surrounding prose in this case. Keep separators byte-exact.
    let mut result = String::new();
    let mut start = 0;
    for span in spans
        .into_iter()
        .chain(std::iter::once(input.len()..input.len()))
    {
        let part = &input[start..span.start];
        let content = part.trim();
        if content.chars().any(char::is_alphabetic) {
            let prefix = part.len() - part.trim_start().len();
            result.push_str(&part[..prefix]);
            result.push_str(&translate(content));
            result.push_str(&part[prefix + content.len()..]);
        } else {
            result.push_str(part);
        }
        start = span.end;
        result.push_str(&input[span]);
    }
    result
}

// Some SentencePiece models emit UTF-8 byte pieces for symbols outside
// the vocabulary. Decode complete, printable sequences only. Literal
// examples in the source must remain literal.
pub(super) fn detokenize(output: String, original: &str) -> String {
    fn piece(s: &str) -> Option<u8> {
        let hex = s.get(..6)?.strip_prefix("<0x")?.strip_suffix('>')?;
        if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u8::from_str_radix(hex, 16).ok()
    }
    if !output.contains("<0x") || original.contains("<0x") {
        return output;
    }
    let mut source = output.as_str();
    let mut decoded = String::with_capacity(source.len());
    while let Some(start) = source.find("<0x") {
        decoded.push_str(&source[..start]);
        source = &source[start..];
        let mut bytes = Vec::new();
        while let Some(byte) = piece(&source[bytes.len() * 6..]) {
            bytes.push(byte);
        }
        let (raw, rest) = source.split_at((bytes.len() * 6).max(3));
        match std::str::from_utf8(&bytes) {
            Ok(s) if !s.is_empty() && !s.chars().any(char::is_control) => decoded.push_str(s),
            _ => decoded.push_str(raw),
        }
        source = rest;
    }
    decoded.push_str(source);
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_include_code_addresses_paths_and_versions_without_sentence_punctuation() {
        let text = r#"Пиши «hello+studio@example.org», @studio_test. (https://example.org/x?a=1&b=2), C:\temp\1.wav. v0.5.0-preview.1 `cargo test --locked` 37.5% 3.14"#;
        let items: Vec<_> = ranges(text).map(|i| &text[i]).collect();
        assert_eq!(
            items,
            [
                "hello+studio@example.org",
                "@studio_test",
                "https://example.org/x?a=1&b=2",
                r"C:\temp\1.wav",
                "v0.5.0-preview.1",
                "`cargo test --locked`"
            ]
        );
    }

    #[test]
    fn duplicated_or_changed_markers_fall_back_without_copying_model_tokens() {
        let input = "см. @user и @user";
        let result = translate(input, |s| match s {
            "см. @user и @user" => "see @other".into(),
            "см. 941807 и 941808" => "see 941807, 941807".into(),
            "см." => "see".into(),
            "и" => "and".into(),
            _ => panic!("unrecognized segment"),
        });
        assert_eq!(result, "see @user and @user");
        assert_eq!(
            translate("941807 см. @user", |s| s
                .replace("см.", "see")
                .replace("@user", "@other")),
            "941807 see @user"
        );
        assert_eq!(translate("`abc def`", |_| unreachable!()), "`abc def`");
        let slots = vec![("941807".to_owned(), "@user")];
        assert!(restore("9418070", &slots).is_none());
        assert!(restore("941 807", &slots).is_none());
    }

    #[test]
    fn sentencepiece_decodes_whole_printable_utf8_but_never_control_bytes() {
        let value = "A<0x2B>B<0x40>C <0xF0><0x9F><0x8E><0x99>!";
        assert_eq!(detokenize(value.to_string(), ""), "A+B@C 🎙!");
        for s in [
            "<0xFF>",
            "<0x00>",
            "<0x2",
            "<0x0a>",
            "<0xZ1>",
            "<0xF0><0x9F>",
        ] {
            assert_eq!(detokenize(s.to_owned(), ""), s);
        }
        assert_eq!(detokenize("<0x40>".to_owned(), "<0x40>"), "<0x40>");
    }
}
