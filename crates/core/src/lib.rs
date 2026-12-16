//! Mister Download Manager's UI-independent core.
//!
//! The egui app (`mdm-app`) and Fucha's Tauri backend both depend on this crate; nothing here
//! may depend on egui or on a window.

pub mod countries;
mod credential_startup;
pub mod debrid;
pub mod errors;
pub mod i18n;
pub mod layout;
pub mod model;
pub mod pacfetch;
pub mod paths;
pub mod queue;
pub mod quota;
pub mod regional;
pub mod rss;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod store;
pub mod torrent;
pub mod torrent_spec;
pub mod ui;
pub mod wake;
pub mod whereis;
