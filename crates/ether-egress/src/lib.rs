//! The egress layer: which hosts a sandbox may reach.

mod private;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use private::{AdoIdentity, Feed, Found, PrivatePackages, Reader, closed, refuse};
