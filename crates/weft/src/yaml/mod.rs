//! YAML read and written the way weft's TypeScript did with the `yaml` package.

mod emit;
mod parse;

pub use emit::stringify;
pub use parse::{YamlError, parse, prettify};
