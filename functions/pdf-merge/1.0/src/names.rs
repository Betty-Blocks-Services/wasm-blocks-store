//! The name the merged PDF is stored under, made safe from the Name option. The cleaning is the
//! same as in the ZIP step.

/// The longest file name kept, in bytes. Longer names are shortened before the extension.
const MAX_NAME_BYTES: usize = 200;

/// The longest extension kept when a long name is shortened, in bytes, dot included.
const MAX_EXTENSION_BYTES: usize = 20;

/// The start of `text`, at most `max` bytes, cut at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `name` shortened to at most `max` bytes, keeping its extension. Only a dot after the first
/// character starts an extension, and an extension longer than [`MAX_EXTENSION_BYTES`] is taken as
/// part of the name.
fn shorten(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= MAX_EXTENSION_BYTES => name.split_at(dot),
        _ => (name, ""),
    };
    let room = max.saturating_sub(extension.len());
    format!("{}{extension}", cut(stem, room).trim_end())
}

/// `name` as a single file name: the folders before its last `/` or `\` removed, NUL and other
/// control characters removed, spaces around it trimmed. `None` when nothing usable is left:
/// empty, `.`, `..` or only `.pdf`.
fn clean_file_name(name: &str) -> Option<String> {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    // Nothing usable: empty, `.`, `..`, or only the extension (`.pdf`, which would be stored as a
    // name without a name).
    if name.is_empty() || name == "." || name == ".." || name.eq_ignore_ascii_case(".pdf") {
        return None;
    }
    Some(name.to_string())
}

/// The name the merged PDF is stored under: the configured name (default `merged`), cleaned (no
/// folders, no control characters), at most [`MAX_NAME_BYTES`] long, with `.pdf` added unless it
/// already ends in it.
pub fn pdf_file_name(file_name: Option<&str>) -> String {
    let name = file_name.and_then(clean_file_name);
    let name = name.as_deref().unwrap_or("merged");
    if name.to_ascii_lowercase().ends_with(".pdf") {
        shorten(name, MAX_NAME_BYTES)
    } else {
        format!("{}.pdf", shorten(name, MAX_NAME_BYTES - ".pdf".len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_gets_the_pdf_extension_once() {
        assert_eq!(pdf_file_name(None), "merged.pdf");
        assert_eq!(pdf_file_name(Some("  ")), "merged.pdf");
        assert_eq!(pdf_file_name(Some("Contracts")), "Contracts.pdf");
        assert_eq!(pdf_file_name(Some("report.PDF")), "report.PDF");
        assert_eq!(pdf_file_name(Some("v1.2")), "v1.2.pdf");
    }

    #[test]
    fn folders_and_control_characters_are_removed() {
        assert_eq!(pdf_file_name(Some("../../x")), "x.pdf");
        assert_eq!(pdf_file_name(Some("a\\b\u{0}c")), "bc.pdf");
        assert_eq!(pdf_file_name(Some("..")), "merged.pdf");
        assert_eq!(pdf_file_name(Some("a\r\nb")), "ab.pdf");
        assert_eq!(pdf_file_name(Some(".pdf")), "merged.pdf");
        assert_eq!(pdf_file_name(Some(" .PDF ")), "merged.pdf");
        assert_eq!(pdf_file_name(Some("x/.pdf")), "merged.pdf");
        assert_eq!(pdf_file_name(Some(".pdf.pdf")), ".pdf.pdf");
    }

    #[test]
    fn a_long_name_is_shortened_before_the_extension() {
        let long = pdf_file_name(Some(&"a".repeat(500)));
        assert_eq!(long.len(), MAX_NAME_BYTES);
        assert!(long.ends_with("a.pdf"), "{long}");
        let long = pdf_file_name(Some(&format!("{}.pdf", "é".repeat(300))));
        assert!(long.len() <= MAX_NAME_BYTES, "{} bytes", long.len());
        assert!(long.ends_with("é.pdf"), "{long}");
    }
}
