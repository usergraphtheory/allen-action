//! The error type shared across the runner, and the exit status each error maps to.

use thiserror::Error;

/// Exit status for a run that finished but did not meet the success criteria.
pub const EXIT_RUN_FAILED: u8 = 1;
/// Exit status for invalid inputs or an environment the runner cannot work in.
pub const EXIT_USAGE: u8 = 2;

/// Everything that can stop the runner before or after the agent runs.
#[derive(Debug, Error)]
pub enum ActionError {
    /// An input is missing, malformed or contradicts another input.
    #[error("{0}")]
    Config(String),
    /// The agent could not be built from an otherwise well-formed configuration.
    #[error("cannot set up the agent: {0}")]
    Setup(String),
    /// Reading or writing a file the runner owns failed.
    #[error("{context}: {source}")]
    Io {
        /// What the runner was doing.
        context: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The agent session failed in a way that left no result to report.
    #[error("the agent session failed: {0}")]
    Session(String),
}

impl ActionError {
    /// Builds a [`ActionError::Config`] from any message.
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config(message.into())
    }

    /// Wraps an I/O error with a description of the failed operation.
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Process exit status for this error.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Config(_) | Self::Setup(_) => EXIT_USAGE,
            Self::Io { .. } | Self::Session(_) => EXIT_RUN_FAILED,
        }
    }
}
