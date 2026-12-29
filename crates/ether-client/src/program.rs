//! What the terminal chat needs from the program that it is a part of: how the
//! program installs and updates itself is not known here.

use std::pin::Pin;

/// The end of a registration: an error in words.
pub type Registered = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

#[derive(Clone, Copy)]
pub struct Program {
    /// Starts the starter ([`crate::chat_starter`]) at each sign-in of the
    /// person to this computer, or no more.
    pub at_sign_in: fn(bool) -> Registered,
    /// The line for the person, if the server at this address with this
    /// version has a newer program.
    pub newer: fn(&str, Option<&str>) -> Option<String>,
}
