//! YAML read and written the way weft's TypeScript did with the `yaml` package.

mod cst;
mod doc;
mod emit;
mod parse;

pub use doc::{Document, Unsupported, parse_document};
pub use emit::{stringify, stringify_document};
pub use parse::{YamlError, parse, prettify};
