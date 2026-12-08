//! Problems found while loading and compiling, accumulated so every one is reported.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Where: `components[1].mcp`, `owner.namespace`, or a file path.
    pub location: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    pub items: Vec<Diagnostic>,
}

impl Diagnostics {
    fn push(&mut self, severity: Severity, location: &str, message: impl Into<String>) {
        self.items.push(Diagnostic {
            severity,
            location: location.to_string(),
            message: message.into(),
        });
    }

    pub fn error(&mut self, location: &str, message: impl Into<String>) {
        self.push(Severity::Error, location, message);
    }

    pub fn warn(&mut self, location: &str, message: impl Into<String>) {
        self.push(Severity::Warning, location, message);
    }

    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|d| d.severity == Severity::Error)
    }

    pub fn errors(&self) -> Vec<Diagnostic> {
        self.items
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .cloned()
            .collect()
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

pub type Result<T> = std::result::Result<T, Error>;
