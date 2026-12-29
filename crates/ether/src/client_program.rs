//! What this program does for the terminal chat ([`ether_client::program`]).

use ether_client::program::{Program, Registered};

use crate::client_update;
use crate::install::{self, Env};

pub const PROGRAM: Program = Program {
    at_sign_in,
    newer: client_update::notice,
};

fn at_sign_in(on: bool) -> Registered {
    Box::pin(async move {
        let env = Env::current().map_err(|e| e.to_string())?;
        let plan = match on {
            true => install::startup::register(&env)?,
            false => install::startup::unregister(&env),
        };
        let done = install::apply::apply_quietly(&plan).await;
        done.map_err(|e| e.to_string())
    })
}
