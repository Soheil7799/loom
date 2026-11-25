//! What a loom window shares, whatever its toolkit: its one way to loomd (`conn`: follow a
//! resource, do a command, start loomd) and the sidebar's feed built on it.
//!
//! The transport is loomd's Unix socket ([`crate::api::remote::Remote`]). A window in a browser
//! would reach loomd over the API's WebSocket (`api::web`) instead; `conn` is where that choice
//! would go, and nothing above it would change.

pub mod conn;
pub mod feed;
