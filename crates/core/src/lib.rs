//! The half of the Freefall app that knows nothing about Linux desktops, so
//! every rule in it can be tested with fakes.

pub mod abort;
pub mod conversation;
pub mod desktop;
pub mod fakes;
pub mod lines;
pub mod media;
pub mod plan;
pub mod privacy;
pub mod protocol;
pub mod risk;
pub mod session;
pub mod takeover;
pub mod transport;
pub mod words;
pub mod workspaces;
