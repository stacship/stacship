//! Why a run failed, in words its developer may see, and whether trying again can help.

use laravel::ai::{Overloaded, ProviderError, RateLimited};
use laravel::http::client::ConnectionError;
use laravel::workflow::StepFailed;
use stacship_runtime::protocol::Failure;

use crate::errors::{ApiError, ErrorCode};

/// Longer texts are cut off. An agent decides what its errors say.
const MAX_MESSAGE: usize = 5_000;

/// Something in an agent that would go wrong again. It's the developer's to correct, so StacShip doesn't report it.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Mistake(String);

pub fn mistake(message: impl AsRef<str>) -> laravel::Error {
    Mistake(clean(message.as_ref())).into()
}

/// Something outside StacShip that may work later.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Temporary(String);

pub fn temporary(message: impl AsRef<str>) -> laravel::Error {
    Temporary(clean(message.as_ref())).into()
}

/// Trying this again would fail in the same way.
pub fn final_failure(message: impl Into<String>) -> Failure {
    Failure {
        message: message.into(),
        retry: false,
    }
}

/// What the agent learns about an error. Only temporary problems are worth another try.
pub fn describe(error: laravel::Error) -> Failure {
    let retry = if error.is::<Mistake>() || error.is::<stacship_runtime::Error>() || error.is::<StepFailed>() {
        false
    } else if let Some(problem) = error.downcast_ref::<ApiError>() {
        matches!(
            problem.code,
            ErrorCode::ProjectBusy
                | ErrorCode::TableLocked
                | ErrorCode::WriteConflict
                | ErrorCode::QueryTimeout
                | ErrorCode::RateLimited
                | ErrorCode::StorageUnreachable
                | ErrorCode::ServerError
        )
    } else if error.is::<Temporary>()
        || error.is::<RateLimited>()
        || error.is::<Overloaded>()
        || error.is::<ConnectionError>()
    {
        true
    } else if let Some(problem) = error.downcast_ref::<ProviderError>() {
        problem
            .status
            .is_none_or(|status| matches!(status, 408 | 409 | 429 | 500..))
    } else if is_from_ai(&error) {
        false
    } else {
        // Something inside StacShip. What it says can name servers and tables that customers shouldn't see...
        laravel::report(error);
        return Failure {
            message: "StacShip had a problem of its own.".into(),
            retry: true,
        };
    };

    Failure {
        message: clean(&error.to_string()),
        retry,
    }
}

fn is_from_ai(error: &laravel::Error) -> bool {
    use laravel::ai::{InsufficientCredits, InvalidOutput, NoSuchTool, TooManySteps, UnsupportedAttachment};

    error.is::<InsufficientCredits>()
        || error.is::<InvalidOutput>()
        || error.is::<NoSuchTool>()
        || error.is::<TooManySteps>()
        || error.is::<UnsupportedAttachment>()
}

/// Postgres can't store this character in a text.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|letter| *letter != '\0')
        .take(MAX_MESSAGE)
        .collect()
}

/// The first `most` letters, with a sign that there is more.
pub(super) fn shorten(text: &str, most: usize) -> String {
    let mut short: String = text.chars().take(most).collect();
    if short.len() < text.len() {
        short.push('…');
    }

    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_temporary_problems_are_worth_another_try() {
        let problem = |code| describe(ApiError::build(code, "No.", "Do this.")).retry;
        assert!(problem(ErrorCode::ProjectBusy) && problem(ErrorCode::WriteConflict));
        assert!(!problem(ErrorCode::ColumnNotFound) && !problem(ErrorCode::PermissionDenied));

        let provider = |status| describe(ProviderError::new("anthropic", status, "no", false).into()).retry;
        assert!(provider(Some(529)) && provider(Some(429)) && provider(None));
        assert!(!provider(Some(400)) && !provider(Some(401)));

        assert!(!describe(stacship_runtime::Error::OutOfFuel.into()).retry);
    }

    #[test]
    fn a_message_can_always_be_saved() {
        let failure = describe(mistake(format!("a\0b{}", "c".repeat(10_000))));
        assert!(failure.message.starts_with("abc"));
        assert_eq!(failure.message.len(), MAX_MESSAGE);
    }
}
