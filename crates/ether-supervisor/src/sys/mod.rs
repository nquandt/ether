//! The OS calls that have no safe wrapper. Only this module may use
//! `unsafe`; each block says why it holds.

#[cfg(unix)]
#[allow(unsafe_code)]
pub mod unix;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;
