//! What loom's window shares with the core: its one way to loomd (`conn`: follow a resource,
//! do a command, start loomd) and the sidebar's feed built on it.
//!
//! The transport is loomd's Unix socket ([`crate::api::remote::Remote`]).

pub mod conn;
pub mod feed;
pub mod status;
