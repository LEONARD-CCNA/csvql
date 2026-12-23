//! SQL queries on CSV files.

pub mod csv;
pub mod eval;
pub mod lexer;
pub mod output;
pub mod parser;
pub mod query;
pub mod value;

use std::fmt;

/// A mistake in a query, with where it is, or trouble reading a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    /// Byte range in the query.
    pub at: Option<(usize, usize)>,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Error {
        Error { message: message.into(), at: None }
    }
    pub fn at(message: impl Into<String>, span: (usize, usize)) -> Error {
        Error { message: message.into(), at: Some(span) }
    }
    /// The message with the query under it and the mistake underlined.
    pub fn show(&self, sql: &str) -> String {
        let Some((from, to)) = self.at.filter(|(from, _)| *from <= sql.len()) else { return self.message.clone() };
        let start = sql[..from].rfind('\n').map_or(0, |i| i + 1);
        let line = sql[start..].lines().next().unwrap_or("");
        let before = sql[start..from].chars().count();
        let len = sql.get(from..to.min(start + line.len())).map_or(1, |s| s.chars().count().max(1));
        format!("{}\n  {line}\n  {}{}", self.message, " ".repeat(before), "^".repeat(len))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
