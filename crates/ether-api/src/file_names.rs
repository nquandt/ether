//! Names and texts of a model that are safe to show.

/// The longest file name, in characters.
pub const MAX_NAME: usize = 120;

/// Text of a model as a person reads it on a card: with no characters that
/// hide something or change the order of the words.
pub fn clean(s: &str) -> String {
    s.replace("\r\n", "\n")
        .chars()
        .filter(|c| {
            let hidden = matches!(*c,
                '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}');
            !hidden && (!c.is_control() || matches!(c, '\n' | '\t'))
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// A file name that is safe to show, to save and to put in a header: the last
/// part of a path, with no hidden or control character and none that a system
/// does not take.
pub fn clean_name(s: &str) -> String {
    let last = s.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = clean(last)
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\n' | '\t' => ' ',
            c => c,
        })
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.trim_matches(['.', ' ']);
    let (stem, end) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.chars().count() <= 16 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let room = MAX_NAME - end.chars().count();
    let stem: String = stem.chars().take(room).collect();
    let stem = stem.trim_end();
    // Names of devices on Windows, with any end.
    let first = stem.split('.').next().unwrap_or_default().to_uppercase();
    let device = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || first
            .strip_prefix("COM")
            .or(first.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && n != "0");
    match (stem.is_empty(), device) {
        (true, _) => format!("file{end}"),
        (_, true) => format!("_{stem}{end}"),
        _ => format!("{stem}{end}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_only_a_name() {
        for (from, to) in [
            ("out/report.html", "report.html"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("a/", "file"),
            (".env", "env"),
            ("a\r\nSet-Cookie: x=1.txt", "a Set-Cookie x=1.txt"),
            ("in\u{202e}gnp.exe", "ingnp.exe"),
            ("a\"b<c>.png", "a b c.png"),
            ("nul.txt", "_nul.txt"),
            ("COM1", "_COM1"),
            ("COM10.txt", "COM10.txt"),
            ("Übersicht 2026.md", "Übersicht 2026.md"),
        ] {
            assert_eq!(clean_name(from), to, "{from:?}");
            assert_eq!(clean_name(to), to, "{to:?} stays");
        }
        let long = clean_name(&format!("{}.html", "é".repeat(500)));
        assert_eq!(long.chars().count(), MAX_NAME);
        assert!(long.ends_with(".html"));
    }
}
