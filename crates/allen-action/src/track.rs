//! Follows the agent's event stream: prints it to the job log, appends it to
//! the events file and keeps the running totals a report is built from.

use crate::console::{Console, Level};
use allen_agent::prelude::MicroUsd;
use allen_agent::{AgentEvent, PendingApproval};
use allen_runtime::atif::{redact_json_secrets, redact_secret_tokens};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// Characters of tool output shown in the job log per call.
const LOG_OUTPUT_CHARS: usize = 4_000;
/// Characters of tool arguments shown in a log group title or summary row.
const TITLE_ARG_CHARS: usize = 160;

/// One finished tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallSummary {
    /// Tool name.
    pub tool: String,
    /// Arguments, as compact JSON cut to a displayable length.
    pub arguments: String,
    /// `true` when the tool failed or was denied.
    pub is_error: bool,
    /// Size of the tool output in bytes.
    pub output_bytes: usize,
}

/// One guarded action and what the runner decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRecord {
    /// Tool that asked.
    pub tool: String,
    /// Why Allen's guard flagged the call.
    pub summary: String,
    /// `true` when the action was allowed to run.
    pub approved: bool,
}

/// Running totals for one run.
#[derive(Debug, Default)]
pub struct Totals {
    /// Text of the turn being streamed.
    pub current_text: String,
    /// Text of the last completed turn.
    pub last_text: String,
    /// Completed model turns.
    pub turns: u32,
    /// Cost so far.
    pub cost: MicroUsd,
    /// Tokens so far, input plus output.
    pub tokens: u64,
    /// Finished tool calls, in order.
    pub tool_calls: Vec<ToolCallSummary>,
    /// Guarded actions, in order.
    pub approvals: Vec<ApprovalRecord>,
    /// Last provider error message.
    pub provider_error: Option<String>,
}

struct Inner {
    totals: Totals,
    pending: HashMap<String, Value>,
    events: Option<Box<dyn Write + Send>>,
    started: Instant,
    log_tool_output: bool,
    debug: bool,
}

/// Shared handle to the event tracker.
#[derive(Clone)]
pub struct Tracker {
    inner: Arc<Mutex<Inner>>,
    console: Arc<Mutex<Console>>,
}

impl std::fmt::Debug for Tracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracker").finish_non_exhaustive()
    }
}

/// Locks a mutex, recovering the data if another thread panicked while holding it.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cuts `text` to at most `limit` characters, marking the cut.
#[must_use]
pub fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        None => text.to_owned(),
        Some((index, _)) => format!("{}…", &text[..index]),
    }
}

fn compact_arguments(input: &Value) -> String {
    let text = if input.is_null() {
        String::new()
    } else {
        input.to_string()
    };
    clip(&text, TITLE_ARG_CHARS)
}

impl Tracker {
    /// Creates a tracker that logs to `console` and, when given, appends one
    /// JSON line per event to `events`.
    pub fn new(
        console: Arc<Mutex<Console>>,
        events: Option<Box<dyn Write + Send>>,
        log_tool_output: bool,
        debug: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                totals: Totals::default(),
                pending: HashMap::new(),
                events,
                started: Instant::now(),
                log_tool_output,
                debug,
            })),
            console,
        }
    }

    /// Runs `read` against the current totals.
    pub fn with_totals<T>(&self, read: impl FnOnce(&Totals) -> T) -> T {
        read(&lock(&self.inner).totals)
    }

    /// Appends one record to the events file.
    pub fn record(&self, mut value: Value) {
        let mut inner = lock(&self.inner);
        let elapsed = u64::try_from(inner.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some(map) = value.as_object_mut() {
            map.insert("t_ms".to_owned(), json!(elapsed));
        }
        redact_json_secrets(&mut value);
        if let Some(file) = inner.events.as_mut() {
            let _ = writeln!(file, "{value}");
        }
    }

    /// Flushes the events file.
    pub fn flush(&self) {
        if let Some(file) = lock(&self.inner).events.as_mut() {
            let _ = file.flush();
        }
    }

    /// Records a guarded action and the decision taken on it.
    pub fn approval(&self, pending: &PendingApproval, approved: bool) {
        lock(&self.inner).totals.approvals.push(ApprovalRecord {
            tool: pending.tool_name.clone(),
            summary: pending.summary.clone(),
            approved,
        });
        self.record(json!({
            "event": "approval_decided",
            "tool_name": pending.tool_name,
            "summary": pending.summary,
            "approved": approved,
        }));
        let verdict = if approved { "allowed" } else { "denied" };
        lock(&self.console).annotate(
            Level::Warning,
            &format!("Guarded action {verdict}"),
            &format!("{}: {}", pending.tool_name, pending.summary),
        );
    }

    /// Handles one event from the agent.
    pub fn observe(&self, event: AgentEvent) {
        match &event {
            AgentEvent::TextDelta { delta } => {
                lock(&self.inner).totals.current_text.push_str(delta);
                lock(&self.console).untrusted(delta);
                return;
            }
            AgentEvent::ThinkingDelta { .. } => return,
            AgentEvent::StreamReset => {
                lock(&self.inner).totals.current_text.clear();
                lock(&self.console).line("[the model call failed and is being retried]");
            }
            AgentEvent::ToolStarted { call_id, input, .. } => {
                lock(&self.inner)
                    .pending
                    .insert(call_id.clone(), input.clone());
            }
            AgentEvent::ToolFinished {
                call_id,
                tool_name,
                is_error,
                output_text,
            } => {
                let (arguments, show_output) = {
                    let mut inner = lock(&self.inner);
                    let input = inner.pending.remove(call_id).unwrap_or(Value::Null);
                    let arguments = compact_arguments(&input);
                    inner.totals.tool_calls.push(ToolCallSummary {
                        tool: tool_name.clone(),
                        arguments: arguments.clone(),
                        is_error: *is_error,
                        output_bytes: output_text.len(),
                    });
                    (arguments, inner.log_tool_output)
                };
                let status = if *is_error { "failed" } else { "ok" };
                let mut console = lock(&self.console);
                // Files in a checkout can hold credentials; keep the common
                // token shapes out of the job log.
                console.group(&redact_secret_tokens(&format!(
                    "{tool_name} {arguments} [{status}, {} bytes]",
                    output_text.len()
                )));
                if show_output {
                    console.untrusted(&redact_secret_tokens(&clip(output_text, LOG_OUTPUT_CHARS)));
                }
                console.end_group();
            }
            AgentEvent::ApprovalRequested(_) | AgentEvent::RunCompleted { .. } => {}
            AgentEvent::TurnCompleted { turn, cost, tokens } => {
                let text = {
                    let mut inner = lock(&self.inner);
                    let totals = &mut inner.totals;
                    totals.last_text = std::mem::take(&mut totals.current_text);
                    totals.turns = *turn;
                    totals.cost = *cost;
                    totals.tokens = *tokens;
                    totals.last_text.clone()
                };
                lock(&self.console).fresh_line();
                if lock(&self.inner).debug {
                    lock(&self.console).annotate(
                        Level::Debug,
                        "",
                        &format!(
                            "turn {turn} settled: {} spent, {tokens} tokens so far",
                            cost.format_usd_4()
                        ),
                    );
                }
                self.record(json!({
                    "event": "turn_completed",
                    "turn": turn,
                    "cost_micro_usd": cost.as_micros(),
                    "tokens": tokens,
                    "text": text,
                }));
                return;
            }
            AgentEvent::ProviderError { message } => {
                lock(&self.inner).totals.provider_error = Some(message.clone());
                lock(&self.console).annotate(Level::Warning, "Model provider error", message);
            }
        }
        if let Ok(value) = serde_json::to_value(&event) {
            self.record(value);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::console::testing::Capture;
    use allen_agent::StopReason;

    fn tracker(log_tool_output: bool) -> (Tracker, Capture, Capture) {
        let log = Capture::default();
        let events = Capture::default();
        let console = Arc::new(Mutex::new(Console::new(Box::new(log.clone()), false)));
        (
            Tracker::new(
                console,
                Some(Box::new(events.clone())),
                log_tool_output,
                false,
            ),
            log,
            events,
        )
    }

    fn event_lines(events: &Capture) -> Vec<Value> {
        events
            .text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn clip_marks_the_cut_and_respects_character_boundaries() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("exactly10!", 10), "exactly10!");
        assert_eq!(clip("héllo wörld", 4), "héll…");
        assert_eq!(clip("", 0), "");
    }

    #[test]
    fn follows_text_tools_and_turns() {
        let (tracker, log, events) = tracker(true);
        tracker.observe(AgentEvent::TextDelta {
            delta: "Reading ".to_owned(),
        });
        tracker.observe(AgentEvent::TextDelta {
            delta: "the file.".to_owned(),
        });
        tracker.observe(AgentEvent::TurnCompleted {
            turn: 1,
            cost: MicroUsd::from_micros_clamped(1_200),
            tokens: 950,
        });
        tracker.observe(AgentEvent::ToolStarted {
            call_id: "c1".to_owned(),
            tool_name: "read".to_owned(),
            input: json!({ "path": "README.md" }),
        });
        tracker.observe(AgentEvent::ToolFinished {
            call_id: "c1".to_owned(),
            tool_name: "read".to_owned(),
            is_error: false,
            output_text: "# Demo".to_owned(),
        });
        tracker.observe(AgentEvent::TextDelta {
            delta: "It is a demo.".to_owned(),
        });
        tracker.observe(AgentEvent::TurnCompleted {
            turn: 2,
            cost: MicroUsd::from_micros_clamped(2_500),
            tokens: 2_000,
        });
        tracker.observe(AgentEvent::RunCompleted {
            stop_reason: StopReason::Completed,
            turns: 2,
            cost: MicroUsd::from_micros_clamped(2_500),
        });

        tracker.with_totals(|totals| {
            assert_eq!(totals.last_text, "It is a demo.");
            assert_eq!(totals.current_text, "");
            assert_eq!(totals.turns, 2);
            assert_eq!(totals.cost.as_micros(), 2_500);
            assert_eq!(totals.tokens, 2_000);
            assert_eq!(
                totals.tool_calls,
                [ToolCallSummary {
                    tool: "read".to_owned(),
                    arguments: r#"{"path":"README.md"}"#.to_owned(),
                    is_error: false,
                    output_bytes: 6,
                }]
            );
        });

        assert_eq!(
            log.text(),
            "Reading the file.\n--- read {\"path\":\"README.md\"} [ok, 6 bytes]\n# Demo\nIt is a demo.\n"
        );

        let lines = event_lines(&events);
        let kinds: Vec<&str> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "turn_completed",
                "tool_started",
                "tool_finished",
                "turn_completed",
                "run_completed"
            ]
        );
        assert_eq!(lines[0]["text"], "Reading the file.");
        assert_eq!(lines[0]["cost_micro_usd"], 1_200);
        assert_eq!(lines[2]["output_text"], "# Demo");
        assert_eq!(lines[4]["stop_reason"]["kind"], "completed");
        assert!(lines.iter().all(|line| line["t_ms"].is_u64()));
    }

    #[test]
    fn stream_resets_discard_partial_text() {
        let (tracker, _log, _events) = tracker(true);
        tracker.observe(AgentEvent::TextDelta {
            delta: "half an ans".to_owned(),
        });
        tracker.observe(AgentEvent::StreamReset);
        tracker.observe(AgentEvent::TextDelta {
            delta: "Full answer.".to_owned(),
        });
        tracker.observe(AgentEvent::TurnCompleted {
            turn: 1,
            cost: MicroUsd::ZERO,
            tokens: 10,
        });
        tracker.with_totals(|totals| assert_eq!(totals.last_text, "Full answer."));
    }

    #[test]
    fn tool_output_can_be_kept_out_of_the_log_and_secrets_out_of_the_file() {
        let (tracker, log, events) = tracker(false);
        tracker.observe(AgentEvent::ToolStarted {
            call_id: "c9".to_owned(),
            tool_name: "bash".to_owned(),
            input: json!({ "command": "cat .env" }),
        });
        tracker.observe(AgentEvent::ToolFinished {
            call_id: "c9".to_owned(),
            tool_name: "bash".to_owned(),
            is_error: true,
            // Shaped like a token, and put together here so that no scanner
            // takes this file for a leak.
            output_text: format!("TOKEN={}_{}", "ghp", "0123456789abcdefghijklmnopqrstuvwxyz"),
        });
        assert_eq!(
            log.text(),
            "--- bash {\"command\":\"cat .env\"} [failed, 46 bytes]\n"
        );
        let written = events.text();
        assert!(!written.contains("0123456789abcdef"), "{written}");
        assert!(written.contains("[REDACTED]"));
        tracker.with_totals(|totals| assert!(totals.tool_calls[0].is_error));
    }

    #[test]
    fn provider_errors_are_kept_and_announced() {
        let (tracker, log, events) = tracker(true);
        tracker.observe(AgentEvent::ProviderError {
            message: "HTTP 401: No auth credentials found".to_owned(),
        });
        tracker.with_totals(|totals| {
            assert_eq!(
                totals.provider_error.as_deref(),
                Some("HTTP 401: No auth credentials found")
            );
        });
        assert!(
            log.text()
                .contains("warning: Model provider error: HTTP 401")
        );
        assert_eq!(event_lines(&events)[0]["event"], "provider_error");
    }

    #[test]
    fn long_arguments_are_clipped_in_titles() {
        let (tracker, log, _events) = tracker(true);
        let long = "x".repeat(500);
        tracker.observe(AgentEvent::ToolStarted {
            call_id: "c".to_owned(),
            tool_name: "write".to_owned(),
            input: json!({ "content": long }),
        });
        tracker.observe(AgentEvent::ToolFinished {
            call_id: "c".to_owned(),
            tool_name: "write".to_owned(),
            is_error: false,
            output_text: "y".repeat(10_000),
        });
        let text = log.text();
        let title = text.lines().next().unwrap();
        assert!(title.chars().count() < 220, "{}", title.chars().count());
        assert!(title.contains('…'));
        assert!(text.len() < 4_400);
    }
}
