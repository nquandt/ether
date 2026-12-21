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
/// seconds before it expires.
pub struct CachedToken {
    source: Box<dyn TokenSource>,
    clock: Clock,
    current: Mutex<Option<Token>>,
}

impl CachedToken {
    pub fn new(source: impl TokenSource + 'static, clock: Clock) -> Self {
        CachedToken {
            source: Box::new(source),
            clock,
            current: Mutex::new(None),
        }
    }

    /// The token to send now.
    pub async fn get(&self) -> Result<String, String> {
        let now = (self.clock)();
        if let Some(t) = self.current.lock().expect("lock").as_ref()
            && now + REFRESH_BEFORE < t.expires
        {
            return Ok(t.value.clone());
        }
        let t = self.source.fetch().await?;
        let value = t.value.clone();
        *self.current.lock().expect("lock") = Some(t);
        Ok(value)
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
