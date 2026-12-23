//! Problems found while loading and compiling, accumulated so every one is reported.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Where: `components[1].mcp`, `owner.namespace`, or a file path.
    pub location: String,
    pub message: String,
}

impl Diagnostic {
    pub fn error(location: impl Into<String>, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            location: location.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    pub items: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn error(&mut self, location: &str, message: impl Into<String>) {
        self.items.push(Diagnostic::error(location, message));
    }

    pub fn warn(&mut self, location: &str, message: impl Into<String>) {
        self.items.push(Diagnostic {
            severity: Severity::Warning,
            location: location.to_string(),
            message: message.into(),
        });
    }

    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|d| d.severity == Severity::Error)
    }

    /// Fail with `message` and every error, if there are any.
    pub fn fail_on_errors(&self, message: impl Into<String>) -> Result<()> {
        if !self.has_errors() {
            return Ok(());
        }
        let errors = self
            .items
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .cloned()
            .collect();
        Err(Error::compile(message, errors))
    }
}

/// A failure with a headline and the diagnostics behind it. Anything else that goes
/// wrong is a plain message.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Compile {
        message: String,
        diagnostics: Vec<Diagnostic>,
    },
    Message(String),
}

impl Error {
    pub fn compile(message: impl Into<String>, diagnostics: Vec<Diagnostic>) -> Self {
        Error::Compile {
            message: message.into(),
            diagnostics,
        }
    }

    pub fn msg(message: impl Into<String>) -> Self {
        Error::Message(message.into())
    }

    /// The message with each diagnostic's message after it, on one line.
    pub fn detailed(&self) -> String {
        match self {
            Error::Compile {
                message,
                diagnostics,
            } if !diagnostics.is_empty() => {
                let details: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
                format!("{message}: {}", details.join("; ").replace('\n', " "))
            }
            other => other.to_string(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Compile { message, .. } | Error::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// The error's own text. It doesn't say which file, so where that isn't obvious, map
/// the error to a message with the path instead.
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Message(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
