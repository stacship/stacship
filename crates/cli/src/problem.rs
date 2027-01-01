use std::fmt::{self, Display};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What went wrong and what to do about it. The same shape as the errors of StacShip's API.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct Problem {
    pub code: String,
    pub message: String,
    pub fix: String,
}

impl Problem {
    pub fn new(code: &str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new("usage", message, "`stacship --help` shows how to use it.")
    }

    pub fn file(path: &std::path::Path, error: impl Display) -> Self {
        Self::new(
            "file_failed",
            format!("Couldn't use {}: {error}.", path.display()),
            "Check that the file is valid and that you may read and change it.",
        )
    }

    pub fn json(&self) -> Value {
        json!({ "error": self })
    }
}

impl Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n  fix: {}\n  code: {}", self.message, self.fix, self.code)
    }
}
