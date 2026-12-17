//! VEX text DSL front end: lexer, recursive-descent parser and canonical formatter.

mod format;
mod lexer;
mod parser;

pub use format::format_scene;
pub use parser::parse;
