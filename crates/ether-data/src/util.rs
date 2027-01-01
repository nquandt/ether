//! Small helpers that every part uses: the time, IDs, codes, hashes and
//! short texts.

use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// Milliseconds since 1970. App objects use it for times.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new object ID: a prefix, the time and a random part, so IDs sort by
/// time.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{:011x}{}", now_ms(), random_hex(5))
}

/// The ID of an object that one step makes once: the same `parts` give the
/// same ID, so a step that runs again (after a restart, a retry or a new
/// leader) finds the object of its first run instead of making a second.
pub fn key_id(prefix: &str, parts: &[&str]) -> String {
    format!("{prefix}_k{}", &sha256_hex(&parts.join("\u{1f}"))[..20])
}

/// The stable Inbox item ID for reviewing one pull request in one space.
pub fn review_pr_inbox_id(space: &str, url: &str) -> String {
    key_id("ib", &[space, "review", url])
}

pub fn sha256_hex(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn sha(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// At most `max` bytes of `s`, cut between two characters.
pub fn clip(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// The start of the IDs of the demo data (`--allow-seed`).
pub const SEED_PREFIX: &str = "seed-";

/// An object of the demo data: display only, nothing acts on it.
pub fn is_seed(id: &str) -> bool {
    id.starts_with(SEED_PREFIX)
}

/// `s` with at most `max` characters.
pub fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}

pub fn title_of(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New thread")
        .trim();
    let mut t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        t.push('…');
    }
    t
}

/// A one-time code that is easy to type: 8 characters from an alphabet
/// without 0, O, 1 and I.
pub fn new_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the OS random source works");
    let s: String = b
        .iter()
        .map(|x| A[(*x as usize) % A.len()] as char)
        .collect();
    format!("{}-{}", &s[..4], &s[4..])
}

/// A short code to compare on two screens: 6 characters from the same
/// alphabet, `K7F-29Q`. It is not a secret.
pub fn new_pair_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).expect("the OS random source works");
    let s: String = b
        .iter()
        .map(|x| A[(*x as usize) % A.len()] as char)
        .collect();
    format!("{}-{}", &s[..3], &s[3..])
}

/// `YYYY-MM` of a time in ms.
pub fn month_of(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}")
}

/// A color as `#rrggbb` in small letters; none if it is not one. The colors go
/// into SVG text, so nothing else may pass.
pub fn hex_color(color: &str) -> Option<String> {
    let c = color.trim().to_ascii_lowercase();
    let digits = c.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(c)
}

/// The name of a repository as Ether keeps it.
pub fn repo_name(name: &str) -> String {
    let n = name.trim();
    n.strip_suffix(".git").unwrap_or(n).to_string()
}

/// A time in ms as RFC 3339 in UTC, for example `2026-12-20T10:00:00Z`.
pub fn iso_of(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The day of `ms`, for people: `2027-01-15`.
pub fn day_of(ms: u64) -> String {
    let day = iso_of(ms);
    day.split('T').next().unwrap_or_default().to_string()
}

/// Parses an RFC 3339 time (`Z` or an offset, any fraction) into ms.
pub fn ms_of_iso(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        let digits = &frac[..n];
        let first3: String = digits.chars().chain("000".chars()).take(3).collect();
        ms = first3.parse().ok()?;
        rest = &frac[n..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 => {
            let sign = match &o[..1] {
                "+" => 1,
                "-" => -1,
                _ => return None,
            };
            sign * (o[1..3].parse::<i64>().ok()? * 60 + o[4..6].parse::<i64>().ok()?)
        }
        _ => return None,
    };
    let t =
        ((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) - offset * 60) * 1000 + ms;
    u64::try_from(t).ok()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `127.0.0.1:4747/` → `http://127.0.0.1:4747`.
pub fn normalize_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.contains("://") {
        u.to_string()
    } else {
        format!("http://{u}")
    }
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_of_known_dates() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_798_675_200_000), "2026-12");
        assert_eq!(month_of(1_709_164_800_000), "2024-02");
    }

    #[test]
    fn a_day_reads_as_a_date() {
        assert_eq!(day_of(1_800_000_000_000), "2027-01-15");
    }

    #[test]
    fn pair_codes_have_the_short_shape() {
        for _ in 0..50 {
            let c = new_pair_code();
            assert_eq!(c.len(), 7);
            assert_eq!(&c[3..4], "-");
            assert!(
                c.chars()
                    .filter(|x| *x != '-')
                    .all(|x| "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(x))
            );
        }
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        assert_eq!(clip("abc", 10), "abc");
        assert_eq!(clip("a\u{e9}", 2), "a");
        assert_eq!(clip("a\u{e9}", 3), "a\u{e9}");
    }

    #[test]
    fn only_seed_ids_are_seeded() {
        assert!(is_seed("seed-run-1"));
        assert!(!is_seed("run_0123"));
        assert!(!is_seed("th_sseed-1"));
    }

    #[test]
    fn review_inbox_id_is_scoped_to_space_and_pull_request_url() {
        let id = review_pr_inbox_id("default", "https://example.test/o/r/pull/42");
        assert_eq!(
            id,
            key_id(
                "ib",
                &["default", "review", "https://example.test/o/r/pull/42"]
            )
        );
        assert_ne!(
            id,
            review_pr_inbox_id("personal", "https://example.test/o/r/pull/42")
        );
        assert_ne!(
            id,
            review_pr_inbox_id("default", "https://example.test/o/r/pull/43")
        );
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            data_encoding::HEXLOWER.encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }
}
