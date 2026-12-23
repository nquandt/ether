//! Tokens for a store with no stored secret: a managed identity of the
//! cloud the node runs in, or workload identity federation, where the node
//! signs a short client assertion as its deployment's OpenID Connect issuer
//! and trades it for a token.
//!
//! The parts are generic: an [`AssertionSigner`] signs for any audience and
//! subject, a [`TokenSource`] fetches one token, and [`CachedToken`] keeps
//! it until shortly before it expires. Entra is the first provider
//! ([`crate::entra`]); others can trade the same assertion.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// A future that a trait object returns.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Unix seconds, from the system clock or a test clock.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    })
}

/// The life of a client assertion, in seconds.
pub const ASSERTION_LIFE: u64 = 300;

/// A token is fetched again this many seconds before it expires.
pub const REFRESH_BEFORE: u64 = 300;

/// After a failed refresh of a token that is still good, the next try comes
/// this many seconds later.
const RETRY_AFTER: u64 = 30;

/// Signs client assertions as the deployment's OpenID Connect issuer.
pub trait AssertionSigner: Send + Sync {
    /// The issuer URL, the `iss` of every assertion.
    fn issuer(&self) -> String;
    /// The default subject: one stable value for the deployment's storage.
    fn subject(&self) -> String;
    /// A signed JWT with `iss`, `sub`, `aud`, `iat`, `nbf`, `exp` (`now +
    /// life`) and a random `jti`.
    fn sign(&self, sub: &str, aud: &str, now: u64, life: u64) -> Result<String, String>;
}

/// A token and when it expires (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub value: String,
    pub expires: u64,
}

/// Fetches a new token.
pub trait TokenSource: Send + Sync {
    fn fetch(&self) -> BoxFut<'_, Result<Token, String>>;
}

/// A token source with a cache: the token is used until [`REFRESH_BEFORE`]
/// seconds before it expires. When a refresh fails, the old token serves
/// until it expires.
pub struct CachedToken {
    source: Box<dyn TokenSource>,
    clock: Clock,
    current: Mutex<Current>,
}

#[derive(Default)]
struct Current {
    token: Option<Token>,
    /// Until then, a token that is still good is not fetched again: another
    /// call fetches it now, or the last fetch failed.
    hold: u64,
}

impl CachedToken {
    pub fn new(source: impl TokenSource + 'static, clock: Clock) -> Self {
        CachedToken {
            source: Box::new(source),
            clock,
            current: Mutex::new(Current::default()),
        }
    }

    /// The token to send now.
    pub async fn get(&self) -> Result<String, String> {
        let now = (self.clock)();
        let old = {
            let mut c = self.current.lock().expect("lock");
            let old = c.token.clone().filter(|t| now < t.expires);
            if let Some(t) = &old {
                if now + REFRESH_BEFORE < t.expires || now < c.hold {
                    return Ok(t.value.clone());
                }
                c.hold = now + RETRY_AFTER;
            }
            old
        };
        match (self.source.fetch().await, old) {
            (Ok(t), _) => {
                let value = t.value.clone();
                *self.current.lock().expect("lock") = Current {
                    token: Some(t),
                    hold: 0,
                };
                Ok(value)
            }
            (Err(_), Some(old)) => Ok(old.value),
            (Err(e), None) => Err(e),
        }
    }

    /// The service refused this token: the next call fetches a new one.
    pub fn forget(&self, value: &str) {
        let mut c = self.current.lock().expect("lock");
        if c.token.as_ref().is_some_and(|t| t.value == value) {
            *c = Current::default();
        }
    }
}

/// The value of a JSON field that is a number or a string of digits (IMDS
/// gives `expires_on` as a string).
pub(crate) fn json_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Counting(Arc<AtomicU64>);

    impl TokenSource for Counting {
        fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
            Box::pin(async move {
                let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(Token {
                    value: format!("t{n}"),
                    expires: 10_000 + n * 3600,
                })
            })
        }
    }

    #[tokio::test]
    async fn a_token_is_kept_until_shortly_before_it_expires() {
        let fetched = Arc::new(AtomicU64::new(0));
        let now = Arc::new(AtomicU64::new(10_000));
        let n = now.clone();
        let clock: Clock = Arc::new(move || n.load(Ordering::SeqCst));
        let c = CachedToken::new(Counting(fetched.clone()), clock);
        assert_eq!(c.get().await.unwrap(), "t1");
        // The first token expires at 13_600: kept until 13_300.
        now.store(13_299, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap(), "t1");
        assert_eq!(fetched.load(Ordering::SeqCst), 1);
        now.store(13_300, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap(), "t2");
        assert_eq!(c.get().await.unwrap(), "t2");
        assert_eq!(fetched.load(Ordering::SeqCst), 2);
    }

    /// Fails while `down` is set.
    struct Shaky(Counting, Arc<std::sync::atomic::AtomicBool>);

    impl TokenSource for Shaky {
        fn fetch(&self) -> BoxFut<'_, Result<Token, String>> {
            if self.1.load(Ordering::SeqCst) {
                self.0.0.fetch_add(1, Ordering::SeqCst);
                return Box::pin(async { Err("down".into()) });
            }
            self.0.fetch()
        }
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_token_until_it_expires() {
        let fetched = Arc::new(AtomicU64::new(0));
        let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let now = Arc::new(AtomicU64::new(10_000));
        let n = now.clone();
        let clock: Clock = Arc::new(move || n.load(Ordering::SeqCst));
        let c = CachedToken::new(Shaky(Counting(fetched.clone()), down.clone()), clock);
        assert_eq!(c.get().await.unwrap(), "t1");
        down.store(true, Ordering::SeqCst);
        now.store(13_300, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap(), "t1");
        assert_eq!(fetched.load(Ordering::SeqCst), 2);
        // Not at each call, but again after a short time.
        assert_eq!(c.get().await.unwrap(), "t1");
        assert_eq!(fetched.load(Ordering::SeqCst), 2);
        now.store(13_300 + RETRY_AFTER, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap(), "t1");
        assert_eq!(fetched.load(Ordering::SeqCst), 3);
        // An expired token never goes out.
        now.store(13_600, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap_err(), "down");
        down.store(false, Ordering::SeqCst);
        assert_eq!(c.get().await.unwrap(), "t5");
    }

    #[tokio::test]
    async fn a_refused_token_is_fetched_again() {
        let clock: Clock = Arc::new(|| 10_000);
        let c = CachedToken::new(Counting(Arc::new(AtomicU64::new(0))), clock);
        assert_eq!(c.get().await.unwrap(), "t1");
        c.forget("another");
        assert_eq!(c.get().await.unwrap(), "t1");
        c.forget("t1");
        assert_eq!(c.get().await.unwrap(), "t2");
    }

    #[test]
    fn numbers_come_as_numbers_or_strings() {
        assert_eq!(json_u64(&serde_json::json!(5)), Some(5));
        assert_eq!(
            json_u64(&serde_json::json!("1700000000")),
            Some(1_700_000_000)
        );
        assert_eq!(json_u64(&serde_json::json!("x")), None);
    }
}
