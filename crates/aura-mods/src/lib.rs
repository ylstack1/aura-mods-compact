//! AURA multi-profile mod loader: configuration, path resolution and add-on
//! logic. Everything here is pure host Rust with no Windows API calls, so the
//! same code is used by the engine and by the unit tests.

pub mod addons;
pub mod config;
pub mod layout;
pub mod path;

pub use config::Profile;
