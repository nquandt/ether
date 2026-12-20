use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "ether1";

/// A join ticket: the address of a member node. It holds no secret: the
/// owner-signed certificate proves membership, not the ticket.
///
/// As text it is `ether1` and the base32 form of the content, so it can be
/// copied, typed or shown as a QR code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub addr: EndpointAddr,
}

impl fmt::Display for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let raw = serde_json::to_vec(self).map_err(|_| fmt::Error)?;
        write!(f, "{PREFIX}{}", BASE32_NOPAD.encode(&raw).to_lowercase())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("not a valid ether join ticket")]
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
