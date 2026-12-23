//! Google Antigravity: plugins for its CLI (`agy`), and its config for `weft apply`.

pub mod config;
mod plugin;
mod translate;

pub use plugin::Antigravity;

use crate::kit::HarnessCompat;

/// The agy versions weft's Antigravity plugins were verified against: 1.5.27, with
/// `agy plugin validate --strict` and `agy plugin list`. Bump when re-verified.
pub static COMPAT: HarnessCompat = HarnessCompat {
    name: "Antigravity CLI",
    version_command: Some("agy --version"),
    range: ">=1.5.27 <1.6.0",
    marketplace: None,
};
