//! The HTML of an Azure DevOps field as Markdown.
//!
//! The rich text fields of a work item and its comments are HTML that other
//! people wrote. Ether keeps and shows them as Markdown, as all its texts, so
//! no HTML from outside goes to a page or into a prompt. What has no Markdown
//! (tables, colors, pictures) becomes its text.

/// `s` as Markdown. A text with no HTML tag stays as it is.
pub fn to_markdown(s: &str) -> String {
    if !has_tag(s) {
        return s.trim().to_string();
    }
    let mut w = Writer::default();
    let mut rest = s;
    while !rest.is_empty() {
        let Some(at) = rest.find('<') else {
            w.text(&entities(rest));
            break;
        };
        w.text(&entities(&rest[..at]));
        rest = &rest[at..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |e| &r[e + 3..]);
            continue;
        }
        let Some((tag, after)) = tag(rest) else {
            w.text("<");
            rest = &rest[1..];
            continue;
        };
        rest = after;
        if !tag.close && matches!(tag.name.as_str(), "script" | "style") {
            // The text up to the end tag is not for people.
            let end = format!("</{}", tag.name);
            rest = match rest.to_ascii_lowercase().find(&end) {
                Some(e) => rest[e..].find('>').map_or("", |g| &rest[e + g + 1..]),
                None => "",
            };
            continue;
        }
        w.tag(&tag);
    }
    w.done()
}

/// `text` as HTML: nothing in it is a tag, and its lines stay lines.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("\r\n", "\n")
        .replace('\n', "<br>")
}

struct Tag<'a> {
    name: String,
    close: bool,
    attrs: &'a str,
}

/// The tag at the start of `s` (which starts with `<`), and what follows it.
fn tag(s: &str) -> Option<(Tag<'_>, &str)> {
    let inner = &s[1..];
    let (close, inner) = match inner.strip_prefix('/') {
        Some(i) => (true, i),
        None => (false, inner),
    };
    if !inner.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let n = inner
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    // A `>` in a quoted attribute does not end the tag.
    let mut quote = None;
    for (i, c) in inner[n..].char_indices() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => {
                let t = Tag {
                    name: inner[..n].to_ascii_lowercase(),
                    close,
                    attrs: &inner[n..n + i],
                };
                return Some((t, &inner[n + i + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// The tags that make a text HTML. `Vec<String>` in a plain text is none.
fn has_tag(s: &str) -> bool {
    const KNOWN: [&str; 27] = [
        "p",
        "br",
        "div",
        "span",
        "b",
        "strong",
        "i",
        "em",
        "u",
        "a",
        "ul",
        "ol",
        "li",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "pre",
        "code",
        "table",
        "img",
        "font",
        "blockquote",
        "hr",
        "body",
    ];
    s.match_indices('<')
        .filter_map(|(i, _)| tag(&s[i..]))
        .any(|(t, _)| KNOWN.contains(&t.name.as_str()))
}

fn attr(attrs: &str, name: &str) -> Option<String> {
    let low = attrs.to_ascii_lowercase();
    let at = low.find(&format!("{name}="))?;
    let v = &attrs[at + name.len() + 1..];
    let v = match v.chars().next()? {
        q @ ('"' | '\'') => v[1..].split(q).next()?,
        _ => v.split_whitespace().next()?,
    };
    Some(entities(v))
}

fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';');
        let c = end.and_then(|(e, _)| one_entity(&rest[1..e]).map(|c| (c, e)));
        match c {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn one_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "bull" => '•',
        _ => {
            let n = name.strip_prefix('#')?;
            let n = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            match char::from_u32(n)? {
                '\u{a0}' => ' ',
                c if c.is_control() && c != '\n' => return None,
                c => c,
            }
        }
    })
}

#[derive(Default)]
struct Writer {
    out: String,
    /// The open lists: the next number of an ordered one.
    lists: Vec<Option<u32>>,
    /// The start and the address of the open link.
    link: Option<(usize, String)>,
    pre: bool,
}

impl Writer {
    fn text(&mut self, s: &str) {
        if self.pre {
            self.out.push_str(s);
            return;
        }
        for (i, word) in s.split(char::is_whitespace).enumerate() {
            if i > 0 && !self.out.is_empty() && !self.out.ends_with([' ', '\n']) {
                self.out.push(' ');
            }
            self.out.push_str(word);
        }
    }

    /// At least `n` line ends before what follows.
    fn lines(&mut self, n: usize) {
        while !self.pre && self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.out.is_empty() {
            return;
        }
        let have = self.out.chars().rev().take_while(|c| *c == '\n').count();
        for _ in have..n {
            self.out.push('\n');
        }
    }

    fn tag(&mut self, t: &Tag) {
        match (t.name.as_str(), t.close) {
            ("br", _) => {
                if !self.pre {
                    self.lines(0);
                }
                self.out.push('\n');
            }
            ("div" | "tr" | "table", _) => self.lines(1),
            ("p" | "blockquote", _) => self.lines(2),
            ("td" | "th", true) => self.text(" "),
            ("hr", _) => {
                self.lines(2);
                self.out.push_str("---");
                self.lines(2);
            }
            ("b" | "strong", _) if !self.pre => self.out.push_str("**"),
            ("code", _) if !self.pre => self.out.push('`'),
            ("pre", false) => {
                self.lines(2);
                self.out.push_str("```\n");
                self.pre = true;
            }
            ("pre", true) if self.pre => {
                self.lines(1);
                self.pre = false;
                self.out.push_str("```");
                self.lines(2);
            }
            ("ul" | "ol", false) => {
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
                self.lists.push((t.name == "ol").then_some(1));
            }
            ("ul" | "ol", true) => {
                self.lists.pop();
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
            }
            ("li", false) => {
                self.lines(1);
                let depth = self.lists.len().saturating_sub(1).min(6);
                self.out.push_str(&"  ".repeat(depth));
                match self.lists.last_mut() {
                    Some(Some(n)) => {
                        self.out.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => self.out.push_str("- "),
                }
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", close) => {
                self.lines(2);
                if !close {
                    self.out.push_str("### ");
                }
            }
            ("a", false) => {
                let href = attr(t.attrs, "href").unwrap_or_default();
                let web = ["https://", "http://"].iter().any(|p| href.starts_with(p));
                let plain = !href.contains(['(', ')', ' ', '<', '>', '\n']);
                if web && plain && self.link.is_none() && !self.pre {
                    self.link = Some((self.out.len(), href));
                }
            }
            ("a", true) => {
                if let Some((at, href)) = self.link.take()
                    && at <= self.out.len()
                {
                    let said = self.out.split_off(at);
                    let words = said.trim().replace(['[', ']', '\n'], " ");
                    if words.is_empty() || words == href {
                        self.out.push_str(&href);
                    } else {
                        self.out.push_str(&format!("[{words}]({href})"));
                    }
                }
            }
            _ => {}
        }
    }

    fn done(mut self) -> String {
        if self.pre {
            self.lines(1);
            self.out.push_str("```");
        }
        // Many editors make an empty bold text, and lines of nothing.
        let mut out = self.out.replace("****", "");
        while out.contains("\n\n\n") {
            out = out.replace("\n\n\n", "\n\n");
        }
        out.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_becomes_markdown() {
        let html = "<div>The total is <b>wrong</b>&nbsp;for &lt;5 items.<br></div><div><ul><li>Open \
                    the cart</li><li>Add one<ol><li>big</li><li>small</li></ol></li></ul></div>\
                    <p>See <a href=\"https://example.com/a?b=1&amp;c=2\">the note</a>.</p>";
        assert_eq!(
            to_markdown(html),
            "The total is **wrong** for <5 items.\n\n- Open the cart\n- Add one\n  1. big\n  2. small\n\nSee [the note](https://example.com/a?b=1&c=2)."
        );
    }

    #[test]
    fn code_keeps_its_lines() {
        assert_eq!(
            to_markdown("<p>Run</p><pre><code>a  b\n  c</code></pre><p>then <code>d</code></p>"),
            "Run\n\n```\na  b\n  c\n```\n\nthen `d`"
        );
    }

    #[test]
    fn nothing_active_stays() {
        let html = "<p onclick=\"x('>')\">a</p><script>alert(1)</script><style>p{}</style>\
                    <a href=\"javascript:alert(1)\">b</a><img src=x onerror=alert(1)><!-- c -->";
        assert_eq!(to_markdown(html), "a\n\nb");
    }

    #[test]
    fn a_plain_or_markdown_text_stays() {
        for s in [
            "# Title\n\n- a `Vec<String>` & b",
            "a < b and c > d",
            "",
            "<",
        ] {
            assert_eq!(to_markdown(s), s);
        }
        // Text that is not complete, and characters of more than one byte.
        assert_eq!(to_markdown("<p>é &#233; &bad; & <b"), "é é &bad; & <b");
        assert_eq!(to_markdown("<script>ß"), "<script>ß");
        assert_eq!(to_markdown("<p>x</p><script>ß"), "x");
    }

    #[test]
    fn an_escaped_text_comes_back() {
        let s = "Use Vec<String> & more\nnext line";
        assert_eq!(escape(s), "Use Vec&lt;String&gt; &amp; more<br>next line");
        assert_eq!(to_markdown(&escape(s)), s);
    }
}
