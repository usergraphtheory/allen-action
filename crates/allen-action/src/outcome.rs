//! How a run ended.

use allen_agent::StopReason;
use std::fmt;

/// Why the agent stopped, as reported in the `stop-reason` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StopKind {
    /// The agent gave a final answer.
    Completed,
    /// A limit was reached and the agent gave a final answer without tools.
    CompletedAfterFinalTurn,
    /// The turn limit was reached without a final answer.
    MaxTurns,
    /// The spend or token cap was reached.
    HardBudgetLimit,
    /// The wall-clock limit was reached.
    WallClockLimit,
    /// The model provider failed and retries did not help.
    ProviderFatalError,
    /// The run was cancelled, for example because the job was cancelled.
    Cancelled,
    /// A guarded action was requested while `approvals` is `fail`.
    ApprovalDenied,
}

impl StopKind {
    /// Every stop reason, in documentation order.
    pub const ALL: [Self; 8] = [
        Self::Completed,
        Self::CompletedAfterFinalTurn,
        Self::MaxTurns,
        Self::HardBudgetLimit,
        Self::WallClockLimit,
        Self::ProviderFatalError,
        Self::Cancelled,
        Self::ApprovalDenied,
    ];

    /// The name used in inputs, outputs and the events file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::CompletedAfterFinalTurn => "completed_after_final_turn",
            Self::MaxTurns => "max_turns",
            Self::HardBudgetLimit => "hard_budget_limit",
            Self::WallClockLimit => "wall_clock_limit",
            Self::ProviderFatalError => "provider_fatal_error",
            Self::Cancelled => "cancelled",
            Self::ApprovalDenied => "approval_denied",
        }
    }

    /// Parses a stop reason name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let wanted = text.trim().to_ascii_lowercase().replace('-', "_");
        Self::ALL.into_iter().find(|kind| kind.as_str() == wanted)
    }

    /// What happened, as the end of a sentence that starts "the agent".
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Completed => "finished",
            Self::CompletedAfterFinalTurn => {
                "ran low on budget or time and gave its final answer without further tool use"
            }
            Self::MaxTurns => "reached the turn limit",
            Self::HardBudgetLimit => {
                "reached the spend or token cap, or the provider account is out of credit"
            }
            Self::WallClockLimit => "reached the time limit",
            Self::ProviderFatalError => "could not get an answer from the model provider",
            Self::Cancelled => "was cancelled",
            Self::ApprovalDenied => {
                "asked for a guarded action, which this workflow treats as fatal"
            }
        }
    }

    /// `true` when the agent produced a final answer.
    #[must_use]
    pub const fn has_answer(self) -> bool {
        matches!(self, Self::Completed | Self::CompletedAfterFinalTurn)
    }
}

impl fmt::Display for StopKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&StopReason> for StopKind {
    fn from(reason: &StopReason) -> Self {
        match reason {
            StopReason::Completed => Self::Completed,
            StopReason::CompletedAfterFinalTurn => Self::CompletedAfterFinalTurn,
            StopReason::MaxTurns => Self::MaxTurns,
            StopReason::HardBudgetLimit => Self::HardBudgetLimit,
            StopReason::WallClockLimit => Self::WallClockLimit,
            StopReason::ProviderFatalError { .. } => Self::ProviderFatalError,
            // Only `approvals: fail` lets a pause through, and it ends the
            // run there: the guarded action never runs.
            StopReason::AwaitingApproval(_) => Self::ApprovalDenied,
            StopReason::Cancelled => Self::Cancelled,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_accept_hyphens() {
        for kind in StopKind::ALL {
            assert_eq!(StopKind::parse(kind.as_str()), Some(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(
            StopKind::parse(" Completed-After-Final-Turn "),
            Some(StopKind::CompletedAfterFinalTurn)
        );
        assert_eq!(StopKind::parse("done"), None);
    }

    #[test]
    fn maps_every_allen_stop_reason() {
        assert_eq!(StopKind::from(&StopReason::Completed), StopKind::Completed);
        assert_eq!(
            StopKind::from(&StopReason::ProviderFatalError { message: None }),
            StopKind::ProviderFatalError
        );
        assert_eq!(StopKind::from(&StopReason::Cancelled), StopKind::Cancelled);
        assert!(StopKind::Completed.has_answer());
        assert!(StopKind::CompletedAfterFinalTurn.has_answer());
        assert!(!StopKind::MaxTurns.has_answer());
    }
}
