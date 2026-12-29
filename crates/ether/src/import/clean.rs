//! The cleaner: finds secrets and personal data in the texts of a bundle
//! ([`ether_api::secrets`]), and lists what stays, so that the person decides.

pub use ether_api::secrets::text;
use regex::Regex;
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
