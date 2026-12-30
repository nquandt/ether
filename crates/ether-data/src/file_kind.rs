//! What a file of a thread is, from its bytes.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What a file is: how the web app shows it. The node finds it in the bytes;
/// the end of the name only says which kind of text it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// PNG, JPEG, GIF or WebP.
    Image,
    /// A drawing that can hold a program, as a page can.
    Svg,
    Html,
    Markdown,
    Json,
    Text,
    Pdf,
    /// Only for download.
    #[serde(other)]
    Other,
}

/// The kind of a file and its media type, from the bytes. A picture is one
/// only by its own first bytes, whatever its name says.
pub fn kind_of(name: &str, data: &[u8]) -> (FileKind, &'static str) {
    let image = match data {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    };
    if let Some(t) = image {
        return (FileKind::Image, t);
    }
    if data.starts_with(b"%PDF-") {
        return (FileKind::Pdf, "application/pdf");
    }
    let Some(text) = std::str::from_utf8(data).ok().filter(|t| !t.contains('\0')) else {
        return (FileKind::Other, "application/octet-stream");
    };
    let end = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let begin: String = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .chars()
        .take(500)
        .collect::<String>()
        .to_ascii_lowercase();
    let html = (FileKind::Html, "text/html; charset=utf-8");
    let svg = (FileKind::Svg, "image/svg+xml");
    match end.as_deref() {
        Some("html" | "htm" | "xhtml") => html,
        Some("svg") => svg,
        Some("md" | "markdown") => (FileKind::Markdown, "text/markdown; charset=utf-8"),
        Some("json") => (FileKind::Json, "application/json"),
        // Some other text, or no end: the text says it.
        _ if begin.starts_with("<!doctype html") || begin.starts_with("<html") => html,
        _ if begin.starts_with("<svg")
            || (begin.starts_with("<?xml") && begin.contains("<svg")) =>
        {
            svg
        }
        _ => (FileKind::Text, "text/plain; charset=utf-8"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bytes_say_what_a_file_is() {
        use FileKind::*;
        let png = b"\x89PNG\r\n\x1a\nrest".as_slice();
        for (name, data, kind) in [
            ("a.png", png, Image),
            ("a.html", png, Image),
            ("a.jpg", b"\xff\xd8\xff\xe0", Image),
            ("a.gif", b"GIF89a..", Image),
            ("a.webp", b"RIFF\x01\x02\x03\x04WEBPVP8 ", Image),
            // A page with the name of a picture is a page.
            ("a.png", b"<!DOCTYPE html><script>1</script>", Html),
            ("a.png", b"just text", Text),
            ("a.png", b"\x00\x01", Other),
            ("page.HTM", b"hello", Html),
            ("a.svg", b"<svg/>", Svg),
            ("a.txt", b"\xef\xbb\xbf <?xml version='1.0'?><svg/>", Svg),
            ("a.md", b"# Hi", Markdown),
            ("a.json", b"{}", Json),
            ("a.pdf", b"%PDF-1.7\n\xff", Pdf),
            ("a.pdf", b"hello", Text),
            ("a", b"\xff\xfe\x00", Other),
        ] {
            assert_eq!(kind_of(name, data).0, kind, "{name} {data:?}");
        }
    }
}
