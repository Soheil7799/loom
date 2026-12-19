//! What every loom window shares, with no toolkit, async runtime or OS in it (so a browser
//! build could use it too): loom's markdown, the blocks a window draws it as, and the
//! messages loomd's API sends.

pub mod blocks;
pub mod diff;
pub mod markdown;
pub mod palette;
pub mod shortcuts;
pub mod wire;

#[cfg(test)]
mod fuzz;
