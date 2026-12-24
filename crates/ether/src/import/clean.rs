//! The cleaner: finds secrets and personal data in the texts of a bundle.
//!
//! A secret of a known shape is replaced by `[removed: <kind>]`. What only
//! may be one (an email address, a GUID, a value after "password") stays and
//! is listed, so that the person decides; with `all` it is replaced too.

use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use super::{Bundle, Place};

/// Something that the cleaner found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub kind: String,
    pub place: Place,
    /// The start of it, never the whole secret.
    pub preview: String,
    pub removed: bool,
}

struct Rule {
    kind: &'static str,
    /// The shape says that it is a secret.
    sure: bool,
    re: Regex,
}

/// The kind, if the shape is sure, and the shape. With a group `v`, only
/// that part is the secret.
const RULES: &[(&str, bool, &str)] = &[
    (
        "private key",
        true,
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?:[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|[\s\S]*)",
    ),
    (
        "token",
        true,
        r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]*",
    ),
    (
        "GitHub token",
        true,
        r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
    ),
    ("GitLab token", true, r"\bglpat-[A-Za-z0-9_-]{16,}"),
    (
        "Azure DevOps token",
        true,
        r"\b[A-Za-z0-9]{70,80}AZDO[A-Za-z0-9]{4}\b",
    ),
    (
        "Azure client secret",
        true,
        r"\b[A-Za-z0-9_~.-]{3}[78]Q~[A-Za-z0-9_~.-]{31,34}",
    ),
    ("API key", true, r"\bsk-[A-Za-z0-9_-]{20,}"),
    ("API key", true, r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}"),
    ("API key", true, r"\bAIza[A-Za-z0-9_-]{35}"),
    (
        "API key",
        true,
        r"\b(?:hf_|npm_|dop_v1_|pypi-|SG\.)[A-Za-z0-9_.-]{24,}",
    ),
    ("AWS key", true, r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
    ("Slack token", true, r"\bxox[abeoprs]-[A-Za-z0-9-]{10,}"),
    (
        "account key",
        true,
        r"(?i)\b(?:AccountKey|SharedAccessKey|SharedSecret|InstrumentationKey|primaryKey|secondaryKey)\\?[\x22']?\s*[=:]\s*\\?[\x22']?(?P<v>[A-Za-z0-9+/_-]{20,}={0,2})",
    ),
    (
        "signed URL",
        true,
        r"(?i)[?&;](?:sig|X-Amz-Signature|X-Goog-Signature|X-Amz-Credential)=(?P<v>[A-Za-z0-9%+/=_-]{16,})",
    ),
    (
        "password in a URL",
        true,
        r"\b[a-zA-Z][a-zA-Z0-9+.-]*://[^\s/:@\x22'<>]*:(?P<v>[^\s/@\x22'<>\[$]{3,})@",
    ),
    (
        "bearer token",
        true,
        r"(?i)\bbearer\s+(?P<v>[A-Za-z0-9._~+/-]{20,}=*)",
    ),
    (
        "possible secret",
        false,
        r"(?i)\b[A-Za-z0-9_-]*(?:passw(?:or)?d|pwd|secret|token|api[_-]?key|access[_-]?key|credential)\\?[\x22']?\s*[=:]\s*\\?[\x22']?(?P<v>[A-Za-z0-9+/_.~!@#%^&*-]{12,}=*)",
    ),
    (
        "email address",
        false,
        r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b",
    ),
    (
        "GUID",
        false,
        r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
    ),
];

fn rules() -> &'static [Rule] {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| {
        RULES
            .iter()
            .map(|&(kind, sure, re)| Rule {
                kind,
                sure,
                re: Regex::new(re).expect("a shape of the cleaner"),
            })
            .collect()
    })
}

/// Enough of a value to find it again, not enough to use it.
fn preview(sure: bool, v: &str) -> String {
    let n = v.chars().count();
    let shown = if sure || n < 16 { 4.min(n / 4) } else { 8 };
    let start: String = v.chars().take(shown).collect();
    match v.rsplit_once('@') {
        Some((_, host)) if !sure => {
            format!("{}…@{host}", start.chars().take(3).collect::<String>())
        }
        _ => format!("{start}… ({n} characters)"),
    }
}

/// Cleans one text. `found` gets the kind, the preview, and if it was
/// removed.
pub fn text(s: &mut String, all: bool, found: &mut dyn FnMut(&str, String, bool)) {
    for r in rules() {
        if !r.re.is_match(s) {
            continue;
        }
        let out = r.re.replace_all(s, |c: &Captures<'_>| {
            let whole = c.get(0).expect("the match");
            let v = c.name("v").unwrap_or(whole);
            // An email address in a sure place, or a name such as
            // `icon@2x.png`, is no address.
            let file = r.kind == "email address"
                && [".png", ".jpg", ".svg", ".webp", ".gif"]
                    .iter()
                    .any(|e| v.as_str().to_ascii_lowercase().ends_with(e));
            // Code that reads a value holds none.
            let code = r.kind == "possible secret"
                && !(v.as_str().bytes().any(|b| b.is_ascii_digit())
                    && v.as_str().bytes().any(|b| b.is_ascii_alphabetic()));
            if file || code {
                return whole.as_str().to_string();
            }
            let gone = r.sure || all;
            found(r.kind, preview(r.sure, v.as_str()), gone);
            if !gone {
                return whole.as_str().to_string();
            }
            let (a, b) = (v.start() - whole.start(), v.end() - whole.start());
            let w = whole.as_str();
            format!("{}[removed: {}]{}", &w[..a], r.kind, &w[b..])
        });
        *s = out.into_owned();
    }
}

/// Cleans every text of a bundle.
pub fn bundle(b: &mut Bundle, all: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    b.each_text(&mut |place, s| {
        text(s, all, &mut |kind, preview, removed| {
            out.push(Finding {
                kind: kind.into(),
                place: place.clone(),
                preview,
                removed,
            });
        });
    });
    out
}

/// Cuts local paths: a path in the project folder becomes relative to it,
/// and the home folder becomes `~`.
pub struct Paths(Vec<(Regex, &'static str)>);

/// The end of a folder name: `my-app` is not in `my-app-2`.
const END: &str = r"(?P<e>[^A-Za-z0-9_-]|$)";

impl Paths {
    pub fn new(project: Option<&str>, home: Option<&str>) -> Paths {
        // Each form of a path: `C:\a`, `C:/a`, `C:\\a` (in JSON) and `/c/a`.
        let shape = |p: &str| {
            let parts: Vec<&str> = p.split(['/', '\\']).filter(|x| !x.is_empty()).collect();
            let (first, rest) = parts.split_first()?;
            if rest.is_empty() {
                return None;
            }
            let sep = r"(?:/|\\{1,2})";
            let drive = first.strip_suffix(':').filter(|d| d.len() == 1);
            let (flags, start) = match drive {
                Some(d) => ("(?i)", format!(r"(?:\b{d}:|/mnt/{d}|/{d}){sep}")),
                None => ("", format!("/{}/", regex::escape(first))),
            };
            let rest: Vec<String> = rest.iter().map(|x| regex::escape(x)).collect();
            Some((flags, format!("{start}{}", rest.join(sep)), sep))
        };
        let re = |s: String| Regex::new(&s).expect("an escaped path");
        let mut out = Vec::new();
        if let Some((flags, p, sep)) = project.and_then(shape) {
            out.push((re(format!(r"{flags}{p}{sep}")), ""));
            out.push((re(format!(r"{flags}{p}{END}")), ".${e}"));
        }
        if let Some((flags, p, _)) = home.and_then(shape) {
            out.push((re(format!(r"{flags}{p}{END}")), "~${e}"));
        }
        Paths(out)
    }

    pub fn cut(&self, s: &mut String) {
        for (re, to) in &self.0 {
            if re.is_match(s) {
                *s = re.replace_all(s, *to).into_owned();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str, all: bool) -> (String, Vec<(String, bool)>) {
        let mut t = s.to_string();
        let mut found = Vec::new();
        text(&mut t, all, &mut |k, p, r| {
            assert!(p.chars().count() < 60, "{p}");
            found.push((k.to_string(), r));
        });
        (t, found)
    }

    /// Made of parts, so that no scanner takes this file for a leak.
    fn fake(start: &str, n: usize) -> String {
        format!("{start}{}", "a1B2c3D4e5".repeat(n / 10 + 1))
    }

    #[test]
    fn a_secret_of_a_known_shape_goes() {
        let key = format!(
            "-----BEGIN RSA {k}-----\nMIIabc\n-----END RSA {k}-----",
            k = "PRIVATE KEY"
        );
        for (kind, secret) in [
            ("private key", key),
            (
                "token",
                format!("{}.{}.sig", fake("eyJ", 20), fake("eyJ", 20)),
            ),
            ("GitHub token", fake("ghp_", 36)),
            ("GitHub token", fake("github_pat_", 36)),
            (
                "Azure DevOps token",
                format!("{}AZDO1a2B", "a1B2c3D4e5f6".repeat(6)),
            ),
            (
                "Azure client secret",
                format!("abc8Q~{}", "a1B2c3D4".repeat(4)),
            ),
            ("API key", fake("sk-ant-api03-", 40)),
            ("AWS key", "AKIAABCDEFGHIJKLMNOP".into()),
            ("Slack token", fake("xoxb-", 20)),
        ] {
            let (t, f) = run(&format!("before {secret} after"), false);
            assert_eq!(t, format!("before [removed: {kind}] after"));
            assert_eq!(f, [(kind.to_string(), true)]);
        }
    }

    #[test]
    fn only_the_secret_part_goes() {
        let v = "a1B2c3D4e5f6g7H8a1B2c3D4";
        for (text, want) in [
            (
                format!("AccountName=x;AccountKey={v}==;End=y"),
                "AccountName=x;AccountKey=[removed: account key];End=y",
            ),
            (
                format!("https://x.blob/c?sv=1&sig={v}%3D&se=2"),
                "https://x.blob/c?sv=1&sig=[removed: signed URL]&se=2",
            ),
            (
                "postgres://bob:hunter22@db/x".into(),
                "postgres://bob:[removed: password in a URL]@db/x",
            ),
            (
                format!("Authorization: Bearer {v}"),
                "Authorization: Bearer [removed: bearer token]",
            ),
        ] {
            let (t, f) = run(&text, false);
            assert_eq!(t, want);
            assert!(f.iter().all(|x| x.1), "{f:?}");
        }
    }

    #[test]
    fn what_may_be_personal_is_listed_and_stays() {
        let s = "ana@example.com 11111111-2222-3333-4444-555555555555 DB_PASSWORD=correct4horse8";
        let (t, f) = run(s, false);
        assert_eq!(t, s);
        assert_eq!(f.len(), 3);
        assert!(f.iter().all(|x| !x.1));
        let (t, f) = run(s, true);
        assert_eq!(
            t,
            "[removed: email address] [removed: GUID] DB_PASSWORD=[removed: possible secret]"
        );
        assert!(f.iter().all(|x| x.1));
        // Cleaned text has nothing more to find.
        assert!(run(&t, true).1.is_empty());
        // Code and picture names are no findings.
        assert!(
            run("let token = read_the_token_file(); icon@2x.png", false)
                .1
                .is_empty()
        );
    }

    #[test]
    fn local_paths_are_cut() {
        let p = Paths::new(Some(r"C:\repos\my-app"), Some(r"C:\Users\ana"));
        let cut = |s: &str| {
            let mut s = s.to_string();
            p.cut(&mut s);
            s
        };
        assert_eq!(cut(r"C:\repos\my-app\src\a.rs"), r"src\a.rs");
        assert_eq!(cut("cd /c/repos/my-app && ls"), "cd . && ls");
        assert_eq!(cut("c:/repos/my-app/src"), "src");
        assert_eq!(cut(r#""C:\\Users\\ana\\x""#), r#""~\\x""#);
        assert_eq!(cut("/c/repos/other"), "/c/repos/other");
        let unix = Paths::new(Some("/home/ana/app"), Some("/home/ana"));
        let mut s = "/home/ana/app/src /home/ana/.x /home/anabel".to_string();
        unix.cut(&mut s);
        assert_eq!(s, "src ~/.x /home/anabel");
    }
}
