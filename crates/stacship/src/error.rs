use std::fmt;

use stacship_protocol::Failure;

/// Why something in an agent failed.
///
/// Every error that `?` meets turns into one. It ends the step or the run, unless the agent handles it.
#[derive(Clone, Debug, PartialEq)]
pub struct Error(pub(crate) Failure);

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// Something that would go wrong again, so the step fails at once.
    pub fn new(message: impl fmt::Display) -> Self {
        Self(Failure {
            message: message.to_string(),
            retry: false,
        })
    }

    /// Something that may work later. The step is tried up to three times, after 10 seconds and after a minute.
    pub fn temporary(message: impl fmt::Display) -> Self {
        Self(Failure {
            message: message.to_string(),
            retry: true,
        })
    }

    pub fn is_temporary(&self) -> bool {
        self.0.retry
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0.message)
    }
}

// `Error` isn't a `std::error::Error` itself, because this would then collide with `From<Error> for Error`...
impl<E: std::error::Error> From<E> for Error {
    fn from(error: E) -> Self {
        Self::new(error)
    }
}
