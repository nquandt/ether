use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "ether1";

/// A pairing ticket: the address of a member node and a one-time secret.
///
/// As text it is `ether1` and the base32 form of the content, so it can be
/// copied, typed or shown as a QR code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub addr: EndpointAddr,
    pub secret: [u8; 32],
}

impl fmt::Display for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let raw = serde_json::to_vec(self).map_err(|_| fmt::Error)?;
        write!(f, "{PREFIX}{}", BASE32_NOPAD.encode(&raw).to_lowercase())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("not a valid ether pairing ticket")]
pub struct BadTicket;

impl FromStr for Ticket {
    type Err = BadTicket;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let body = s.trim().strip_prefix(PREFIX).ok_or(BadTicket)?;
        let raw = BASE32_NOPAD
            .decode(body.to_uppercase().as_bytes())
            .map_err(|_| BadTicket)?;
        serde_json::from_slice(&raw).map_err(|_| BadTicket)
    }
}

/// 32 random bytes from the operating system.
pub(crate) fn random_secret() -> [u8; 32] {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source works");
    b
}

/// Compares two secrets in constant time.
pub(crate) fn same_secret(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
