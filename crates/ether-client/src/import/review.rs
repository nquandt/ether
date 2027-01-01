//! The review of a bundle: what it holds and what the cleaner found, on the
//! terminal and as a page with every text. Only a bundle that a person
//! reviewed, and that did not change after that, can be applied.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::clean::{self, Finding};
use super::{Bundle, Done, content_hash};
use ether_data::types::AuthorKind;
use ether_data::util::cut;

pub const FILE: &str = "review.json";
pub const PAGE: &str = "review.html";

/// `review.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Review {
    /// The hash of the content that the person reviewed. None: nobody did.
    #[serde(default)]
    pub content: Option<String>,
    pub findings: Vec<Finding>,
}

/// Writes the findings of a converter. The bundle is not reviewed yet.
pub fn begin(dir: &Path, findings: Vec<Finding>) -> Done {
    let r = Review {
        content: None,
        findings,
    };
    super::write_json(&dir.join(FILE), &r)
}

/// Scans the bundle again, writes the page, and marks the bundle as
/// reviewed. Returns the report. A secret of a known shape that is still in
/// it goes now; with `all`, everything that the scan finds.
pub fn review(dir: &Path, all: bool) -> Done<String> {
    let mut b = Bundle::load(dir)?;
    let before: Review = super::read_json(&dir.join(FILE)).unwrap_or_default();
    let mut findings: Vec<Finding> = before.findings.into_iter().filter(|f| f.removed).collect();
    let now = clean::bundle(&mut b, all);
    if now.iter().any(|f| f.removed) {
        b.save(dir)?;
    }
    findings.extend(now);
    super::write(&dir.join(PAGE), page(&b, &findings))?;
    let text = report(&b, &findings);
    let r = Review {
        content: Some(content_hash(dir)?),
        findings,
    };
    super::write_json(&dir.join(FILE), &r)?;
    Ok(text)
}

/// The bundle, if a person reviewed what is in it now.
pub fn reviewed(dir: &Path) -> Done<Bundle> {
    let mut b = Bundle::load(dir)?;
    let r: Review = super::read_json(&dir.join(FILE)).unwrap_or_default();
    let run = format!(
        "run `ether import review {}` and read the report",
        dir.display()
    );
    match r.content {
        None => return Err(format!("nobody reviewed this bundle yet: {run}")),
        Some(h) if h != content_hash(dir)? => {
            return Err(format!("this bundle changed after its review: {run}"));
        }
        Some(_) => {}
    }
    if clean::bundle(&mut b, false).iter().any(|f| f.removed) {
        return Err(format!("this bundle has a secret in it: {run}"));
    }
    Ok(b)
}

/// How often each kind was found.
fn kinds(findings: &[Finding], removed: bool) -> BTreeMap<&str, usize> {
    let mut out = BTreeMap::new();
    for f in findings.iter().filter(|f| f.removed == removed) {
        *out.entry(f.kind.as_str()).or_default() += 1;
    }
    out
}

fn size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} bytes"),
        1024..1_048_576 => format!("{} KB", n / 1024),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn report(b: &Bundle, findings: &[Finding]) -> String {
    let mut s = String::new();
    let mut line = |t: String| {
        s.push_str(&t);
        s.push('\n');
    };
    line(format!("{} from {}", b.project.name, b.head.source));
    if let Some(r) = &b.project.repo {
        line(format!("repository: {r}"));
    }
    line(String::new());
    let (main, sub): (Vec<_>, Vec<_>) = b.threads.iter().partition(|t| t.head.parent.is_none());
    line(format!(
        "Threads ({}, and {} of subagents):",
        main.len(),
        sub.len()
    ));
    for t in &main {
        let tools: usize = t.messages.iter().map(|m| m.tools.len()).sum();
        let files = b.files.iter().filter(|f| f.thread == t.head.id).count();
        line(format!(
            "  {}  ({} messages, {tools} tool calls, {files} files)",
            cut(&t.head.title, 70),
            t.messages.len()
        ));
    }
    let bytes: u64 = b.files.iter().map(|f| f.size).sum();
    line(format!("Files: {}, {}", b.files.len(), size(bytes)));
    line(format!("Notes: {}", b.notes.len()));
    line(format!("Work items: {}", b.items.len()));
    if !b.head.left_out.is_empty() {
        line(format!("Left out: {}", b.head.left_out.join(", ")));
    }
    line(String::new());
    for (removed, what) in [(true, "Removed"), (false, "Found, and still in the bundle")] {
        let k = kinds(findings, removed);
        if k.is_empty() {
            line(format!("{what}: nothing"));
            continue;
        }
        line(format!("{what}:"));
        for (kind, n) in k {
            line(format!("  {kind}: {n}"));
        }
    }
    s
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Every text of the bundle, for the person to read. Nothing in it runs or
/// loads from the network.
fn page(b: &Bundle, findings: &[Finding]) -> String {
    let mut h = String::from(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src file: 'self'; style-src 'unsafe-inline'\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>Review of the import</title><style>\
         :root{color-scheme:light dark}body{font:15px/1.5 system-ui,sans-serif;max-width:860px;margin:32px auto;padding:0 16px}\
         pre{white-space:pre-wrap;overflow-wrap:anywhere;font:inherit;margin:4px 0}summary{cursor:pointer;padding:6px 0}\
         .m{border-top:1px solid #8884;padding:8px 0}.t{font:13px/1.4 ui-monospace,monospace;opacity:.75;margin-left:16px}\
         table{border-collapse:collapse;width:100%}td,th{text-align:left;border-top:1px solid #8884;padding:4px 8px 4px 0;overflow-wrap:anywhere}\
         img{max-width:100%}</style>",
    );
    let _ = write!(
        h,
        "<h1>Review of the import</h1><pre>{}</pre><h2>What the scan found</h2>",
        esc(&report(b, findings))
    );
    if !findings.is_empty() {
        h.push_str("<table><tr><th>Kind<th>Start<th>Place<th>State");
        for f in findings {
            let state = if f.removed {
                "removed"
            } else {
                "still in the bundle"
            };
            let _ = write!(
                h,
                "<tr><td>{}<td>{}<td>{}<td>{state}",
                esc(&f.kind),
                esc(&f.preview),
                esc(&f.place)
            );
        }
        h.push_str("</table>");
    }
    h.push_str("<h2>Threads</h2>");
    for t in &b.threads {
        let helper = if t.head.parent.is_some() {
            "Subagent: "
        } else {
            ""
        };
        let _ = write!(
            h,
            "<details><summary>{helper}{} ({} messages)</summary>",
            esc(&t.head.title),
            t.messages.len()
        );
        for m in &t.messages {
            let who = match m.author {
                AuthorKind::Person => "You",
                AuthorKind::Agent => &m.name,
                AuthorKind::System => "Ether",
            };
            let _ = write!(
                h,
                "<div class=m><b>{}</b><pre>{}</pre>",
                esc(who),
                esc(&m.text)
            );
            for l in &m.tools {
                let _ = write!(
                    h,
                    "<pre class=t>{}{}</pre>",
                    esc(l.command.as_deref().unwrap_or(&l.title)),
                    if l.failed { " (failed)" } else { "" }
                );
                if let Some(o) = &l.output {
                    let _ = write!(h, "<pre class=t>{}</pre>", esc(o));
                }
            }
            h.push_str("</div>");
        }
        h.push_str("</details>");
    }
    h.push_str("<h2>Notes</h2>");
    for n in &b.notes {
        let _ = write!(
            h,
            "<details><summary>{}</summary><pre>{}</pre></details>",
            esc(&n.name),
            esc(&n.text)
        );
    }
    h.push_str("<h2>Work items</h2>");
    for i in &b.items {
        let _ = write!(
            h,
            "<details><summary>{}</summary><pre>{}</pre></details>",
            esc(&i.title),
            esc(&super::apply::item_body(i))
        );
    }
    h.push_str("<h2>Files</h2>");
    for f in &b.files {
        let _ = write!(
            h,
            "<details><summary>{} ({})</summary>",
            esc(&f.name),
            size(f.size)
        );
        let picture = f.media_type.starts_with("image/") && f.media_type != "image/svg+xml";
        if picture {
            let _ = write!(h, "<img alt=\"\" src=\"files/{}\">", esc(&f.sha256));
        } else if let Some(Ok(t)) = b.bytes.get(&f.sha256).map(|d| std::str::from_utf8(d)) {
            let _ = write!(h, "<pre class=t>{}</pre>", esc(t));
        }
        h.push_str("</details>");
    }
    h.push_str("</html>\n");
    h
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn bundle(text: &str) -> Bundle {
        Bundle {
            head: Head {
                format: FORMAT,
                source: "Claude Code".into(),
                ..Head::default()
            },
            threads: vec![BundleThread {
                head: ThreadHead {
                    id: "a".into(),
                    title: "One <b>".into(),
                    created: 1,
                    updated: 2,
                    parent: None,
                },
                messages: vec![ImportMessage {
                    id: "a/1".into(),
                    author: AuthorKind::Person,
                    name: String::new(),
                    text: text.into(),
                    at: 1,
                    tools: Vec::new(),
                }],
            }],
            ..Bundle::default()
        }
    }

    #[test]
    fn only_what_a_person_reviewed_can_be_applied() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("b");
        bundle("<script>x</script> ana@example.com")
            .save(&dir)
            .unwrap();
        begin(&dir, Vec::new()).unwrap();
        assert!(reviewed(&dir).unwrap_err().contains("nobody reviewed"));
        let text = review(&dir, false).unwrap();
        assert!(text.contains("email address: 1"), "{text}");
        assert!(reviewed(&dir).is_ok());
        let page = std::fs::read_to_string(dir.join(PAGE)).unwrap();
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script>"));

        // A change after the review needs a new one.
        let note = dir.join("notes/a.md");
        std::fs::write(&note, format!("ghp_{}", "a1B2c3D4".repeat(5))).unwrap();
        assert!(reviewed(&dir).unwrap_err().contains("changed after"));
        // That review takes the secret out, and with `all` the address too.
        review(&dir, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&note).unwrap(),
            "[removed: GitHub token]"
        );
        let text = review(&dir, true).unwrap();
        assert!(text.contains("still in the bundle: nothing"), "{text}");
        let b = reviewed(&dir).unwrap();
        assert!(
            b.threads[0].messages[0]
                .text
                .ends_with("[removed: email address]")
        );
    }
}
