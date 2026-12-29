//! The clients of the Git hosts of Ether: GitHub and Azure DevOps, with the
//! work items of Azure DevOps and the device sign-in.
//!
//! A client gets a token and an address, and knows no node and no space. Who
//! acts, and which connection a repository uses: `ether::connections` and
//! `ether::identity`.

pub mod ado;
pub mod ado_feeds;
pub mod device_flow;
pub mod events;
pub mod github;
pub mod github_app;
pub mod hosts;
pub mod html_text;
pub mod work;
