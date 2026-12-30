//! Turns a [`RunResult`] into step outputs and a job summary.

use crate::config::Config;
use crate::console::random_hex;
use crate::run::RunResult;
use crate::track::clip;
use allen_agent::prelude::MicroUsd;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// Largest `result` output, in bytes. The full text is always in `result-file`.
const MAX_RESULT_OUTPUT_BYTES: usize = 256 * 1024;
/// Characters of the answer shown in the job summary.
const SUMMARY_ANSWER_CHARS: usize = 60_000;
/// Tool calls listed in the job summary.
const SUMMARY_TOOL_ROWS: usize = 100;

/// Names of the outputs the action declares, in documentation order.
pub const OUTPUTS: &[&str] = &[
    "result",
    "result-file",
    "json",
    "success",
    "stop-reason",
    "turns",
    "tool-calls",
    "cost-usd",
    "input-tokens",
    "output-tokens",
    "cached-input-tokens",
    "model",
    "session-id",
    "events-file",
    "trajectory-file",
    "output-dir",
];

/// Formats micro-dollars as a plain decimal, for example `0.004200`.
#[must_use]
pub fn usd_decimal(amount: MicroUsd) -> String {
    let micros = amount.as_micros();
    format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

/// Formats a count with thousands separators.
#[must_use]
pub fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Formats a duration as `42 s` or `3 min 12 s`.
#[must_use]
pub fn human_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min {} s", seconds / 60, seconds % 60)
    }
}

/// Formats a byte count as `512 B`, `1.2 kB` or `3.4 MB`.
#[must_use]
pub fn human_bytes(bytes: usize) -> String {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} kB", value / 1_000.0)
    } else {
        format!("{:.1} MB", value / 1_000_000.0)
    }
}

fn truncate_bytes(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The step outputs for a finished run, as `(name, value)` pairs.
#[must_use]
pub fn outputs(result: &RunResult, config: &Config) -> Vec<(&'static str, String)> {
    let text = result.text.trim_end();
    let answer = if text.len() > MAX_RESULT_OUTPUT_BYTES {
        format!(
            "{}\n\n[truncated: the full text is in the file named by the result-file output]",
            truncate_bytes(text, MAX_RESULT_OUTPUT_BYTES)
        )
    } else {
        text.to_owned()
    };
    vec![
        ("result", answer),
        ("result-file", result.files.result.display().to_string()),
        (
            "json",
            result
                .json
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        ),
        ("success", result.succeeded(config).to_string()),
        ("stop-reason", result.stop.as_str().to_owned()),
        ("turns", result.turns.to_string()),
        ("tool-calls", result.tool_calls.len().to_string()),
        ("cost-usd", usd_decimal(result.cost)),
        ("input-tokens", result.usage.input_tokens.to_string()),
        ("output-tokens", result.usage.output_tokens.to_string()),
        (
            "cached-input-tokens",
            result.usage.cache_read_tokens.to_string(),
        ),
        ("model", result.model.clone()),
        ("session-id", result.session_id.clone()),
        ("events-file", result.files.events.display().to_string()),
        (
            "trajectory-file",
            result.files.trajectory.display().to_string(),
        ),
        ("output-dir", result.files.dir.display().to_string()),
    ]
}

/// Appends outputs to a `GITHUB_OUTPUT` file.
///
/// Every value is written in the multi-line form with a random delimiter, so
/// text produced by a model cannot end a value early and define outputs of
/// its own.
///
/// # Errors
///
/// Returns the I/O error when the file cannot be opened or written.
pub fn write_outputs(path: &Path, pairs: &[(&str, String)]) -> std::io::Result<()> {
    let mut block = String::new();
    for (name, value) in pairs {
        let mut delimiter = format!("ghadelimiter_{}", random_hex(16));
        while value.contains(&delimiter) {
            delimiter = format!("ghadelimiter_{}", random_hex(16));
        }
        block.push_str(&format!("{name}<<{delimiter}\n{value}\n{delimiter}\n"));
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(block.as_bytes())
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Renders text as inline code inside a Markdown table cell.
fn code_cell(text: &str) -> String {
    let flat = text.replace(['\r', '\n'], " ");
    format!("<code>{}</code>", html_escape(&flat).replace('|', "&#124;"))
}

fn plain_cell(text: &str) -> String {
    html_escape(&text.replace(['\r', '\n'], " ")).replace('|', "&#124;")
}

/// One-line description of how the run ended.
#[must_use]
pub fn headline(result: &RunResult, config: &Config) -> String {
    let verdict = if result.succeeded(config) {
        "succeeded"
    } else {
        "failed"
    };
    format!(
        "{verdict}: {} after {} turn(s) and {} tool call(s), {} spent in {}",
        result.stop,
        result.turns,
        result.tool_calls.len(),
        result.cost.format_usd_4(),
        human_duration(result.elapsed)
    )
}

/// Remarks about a run that succeeded but did not end the ordinary way.
#[must_use]
pub fn cautions(result: &RunResult) -> Vec<String> {
    let mut cautions = Vec::new();
    if result.stop != crate::outcome::StopKind::Completed {
        cautions.push(format!(
            "the agent {} (`{}`); its answer may be incomplete",
            result.stop.describe(),
            result.stop
        ));
    }
    if result.text.trim().is_empty() {
        cautions.push("the agent produced no final text".to_owned());
    }
    if let Some(mock) = &result.mock
        && mock.turns_served < mock.turns_total
    {
        cautions.push(format!(
            "the mock scenario has {} turn(s) the agent never asked for",
            mock.turns_total - mock.turns_served
        ));
    }
    // OpenRouter reports what each request cost, and the spend cap adds
    // those figures up. A gateway that reports none leaves the cap blind.
    if result.mock.is_none() && result.cost.is_zero() && result.usage.total() > 0 {
        cautions.push(
            "the provider reported no cost for this run, so `max-usd` could not be enforced; \
             `max-total-tokens` still can be"
                .to_owned(),
        );
    }
    cautions
}

/// Reasons the run does not count as a success. Empty when it does.
#[must_use]
pub fn failure_reasons(result: &RunResult, config: &Config) -> Vec<String> {
    let mut reasons = Vec::new();
    if !config.allowed_stop_reasons.contains(&result.stop) {
        let allowed: Vec<&str> = config
            .allowed_stop_reasons
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        let mut reason = format!(
            "the agent {} (`{}`, not in allowed-stop-reasons: {})",
            result.stop.describe(),
            result.stop,
            allowed.join(", ")
        );
        if let Some(detail) = &result.provider_error {
            reason.push_str(&format!(": {detail}"));
        }
        reasons.push(reason);
    }
    if let Some(reason) = &result.json_error {
        reasons.push(reason.clone());
    }
    if let Some(mock) = &result.mock {
        reasons.extend(mock.failures.iter().cloned());
    }
    reasons
}

/// Renders the job summary as Markdown.
#[must_use]
pub fn summary_markdown(result: &RunResult, config: &Config) -> String {
    let succeeded = result.succeeded(config);
    let mut out = String::new();
    out.push_str(&format!(
        "## Allen agent {}\n\n",
        if succeeded { "run" } else { "run failed" }
    ));
    for reason in failure_reasons(result, config) {
        out.push_str(&format!("> **Failed:** {}\n\n", plain_cell(&reason)));
    }
    if let Some(mock) = &result.mock {
        out.push_str(&format!(
            "> **Mock run.** Responses were replayed from {} ({} of {} turns). No model was called; the cost and token figures below come from the scenario.\n\n",
            code_cell(&mock.scenario.display().to_string()),
            mock.turns_served,
            mock.turns_total
        ));
    }

    let failed_tools = result
        .tool_calls
        .iter()
        .filter(|call| call.is_error)
        .count();
    let tool_cell = if failed_tools == 0 {
        result.tool_calls.len().to_string()
    } else {
        format!("{} ({failed_tools} failed)", result.tool_calls.len())
    };
    let cached = if result.usage.cache_read_tokens > 0 {
        format!(" + {} cached", grouped(result.usage.cache_read_tokens))
    } else {
        String::new()
    };
    out.push_str("| | |\n| --- | --- |\n");
    out.push_str(&format!("| Model | {} |\n", code_cell(&result.model)));
    out.push_str(&format!(
        "| Stop reason | {} |\n",
        code_cell(result.stop.as_str())
    ));
    out.push_str(&format!(
        "| Turns | {} of {} |\n",
        result.turns, config.limits.max_turns
    ));
    out.push_str(&format!("| Tool calls | {tool_cell} |\n"));
    out.push_str(&format!(
        "| Cost | {} of {} |\n",
        result.cost.format_usd_4(),
        config.limits.max_spend.format_usd_2()
    ));
    out.push_str(&format!(
        "| Tokens | {} in{cached}, {} out |\n",
        grouped(result.usage.input_tokens),
        grouped(result.usage.output_tokens)
    ));
    out.push_str(&format!(
        "| Duration | {} |\n\n",
        human_duration(result.elapsed)
    ));

    out.push_str("### Answer\n\n");
    if result.text.trim().is_empty() {
        out.push_str("_The agent produced no final text._\n\n");
    } else if result.json.is_some() {
        let pretty = result
            .json
            .as_ref()
            .and_then(|value| serde_json::to_string_pretty(value).ok())
            .unwrap_or_default();
        out.push_str(&format!(
            "```json\n{}\n```\n\n",
            clip(&pretty, SUMMARY_ANSWER_CHARS)
        ));
    } else {
        out.push_str(&clip(result.text.trim(), SUMMARY_ANSWER_CHARS));
        out.push_str("\n\n");
    }

    if !result.approvals.is_empty() {
        out.push_str("### Guarded actions\n\n");
        for approval in &result.approvals {
            out.push_str(&format!(
                "- **{}** {}: {}\n",
                if approval.approved {
                    "allowed"
                } else {
                    "denied"
                },
                code_cell(&approval.tool),
                plain_cell(&approval.summary)
            ));
        }
        out.push('\n');
    }

    if !result.todos.is_empty() {
        out.push_str("### Checklist\n\n");
        for (label, status) in &result.todos {
            let mark = if status == "completed" { "x" } else { " " };
            let suffix = if status == "in_progress" {
                " _(in progress)_"
            } else {
                ""
            };
            out.push_str(&format!("- [{mark}] {}{suffix}\n", plain_cell(label)));
        }
        out.push('\n');
    }

    if !result.tool_calls.is_empty() {
        out.push_str(&format!(
            "<details><summary>Tool calls ({})</summary>\n\n| # | Tool | Arguments | Result |\n| --- | --- | --- | --- |\n",
            result.tool_calls.len()
        ));
        for (index, call) in result.tool_calls.iter().take(SUMMARY_TOOL_ROWS).enumerate() {
            out.push_str(&format!(
                "| {} | {} | {} | {}, {} |\n",
                index + 1,
                code_cell(&call.tool),
                code_cell(&call.arguments),
                if call.is_error { "failed" } else { "ok" },
                human_bytes(call.output_bytes)
            ));
        }
        if result.tool_calls.len() > SUMMARY_TOOL_ROWS {
            out.push_str(&format!(
                "\n{} more call(s) are in the events file.\n",
                result.tool_calls.len() - SUMMARY_TOOL_ROWS
            ));
        }
        out.push_str("\n</details>\n");
    }
    out
}

/// Appends Markdown to a `GITHUB_STEP_SUMMARY` file.
///
/// # Errors
///
/// Returns the I/O error when the file cannot be opened or written.
pub fn write_summary(path: &Path, markdown: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(markdown.as_bytes())?;
    file.write_all(b"\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::github::{EventFacts, GithubEnv};
    use crate::inputs::RawInputs;
    use crate::outcome::StopKind;
    use crate::run::{MockReport, OutputFiles};
    use crate::track::{ApprovalRecord, ToolCallSummary};
    use allen_types::money::TokenUsage;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn config(dir: &Path, extra: &[(&str, &str)]) -> Config {
        let mut raw = RawInputs::default();
        raw.set("prompt", "task").unwrap();
        raw.set("model", "vendor/model").unwrap();
        for (name, value) in extra {
            raw.set(name, value).unwrap();
        }
        Config::resolve(
            &raw,
            &GithubEnv::default(),
            &EventFacts::default(),
            dir,
            &HashMap::new(),
        )
        .unwrap()
    }

    fn result() -> RunResult {
        RunResult {
            stop: StopKind::Completed,
            text: "All good.".to_owned(),
            json: None,
            json_error: None,
            turns: 3,
            tool_calls: vec![
                ToolCallSummary {
                    tool: "read".to_owned(),
                    arguments: r#"{"path":"a|b.md"}"#.to_owned(),
                    is_error: false,
                    output_bytes: 1_234,
                },
                ToolCallSummary {
                    tool: "grep".to_owned(),
                    arguments: r#"{"pattern":"<script>"}"#.to_owned(),
                    is_error: true,
                    output_bytes: 20,
                },
            ],
            usage: TokenUsage {
                input_tokens: 12_345,
                output_tokens: 678,
                cache_read_tokens: 8_000,
                cache_write_tokens: 0,
            },
            cost: MicroUsd::from_micros_clamped(42_100),
            model: "vendor/model".to_owned(),
            session_id: "sess:1".to_owned(),
            provider_error: None,
            approvals: Vec::new(),
            todos: Vec::new(),
            elapsed: Duration::from_secs(192),
            mock: None,
            files: OutputFiles {
                dir: PathBuf::from("/tmp/run"),
                result: PathBuf::from("/tmp/run/result.md"),
                events: PathBuf::from("/tmp/run/events.jsonl"),
                trajectory: PathBuf::from("/tmp/run/trajectory.json"),
            },
        }
    }

    #[test]
    fn formatters_cover_their_edges() {
        assert_eq!(usd_decimal(MicroUsd::ZERO), "0.000000");
        assert_eq!(
            usd_decimal(MicroUsd::from_micros_clamped(4_200)),
            "0.004200"
        );
        assert_eq!(
            usd_decimal(MicroUsd::from_micros_clamped(12_500_001)),
            "12.500001"
        );
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(human_duration(Duration::from_secs(59)), "59 s");
        assert_eq!(human_duration(Duration::from_secs(192)), "3 min 12 s");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_234), "1.2 kB");
        assert_eq!(human_bytes(3_400_000), "3.4 MB");
        assert_eq!(truncate_bytes("héllo", 2), "h");
        assert_eq!(truncate_bytes("héllo", 10), "héllo");
    }

    #[test]
    fn outputs_match_the_declared_names_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), &[]);
        let pairs = outputs(&result(), &config);
        let names: Vec<&str> = pairs.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, OUTPUTS);
        let value = |name: &str| {
            pairs
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(_, value)| value.as_str())
                .unwrap()
        };
        assert_eq!(value("result"), "All good.");
        assert_eq!(value("success"), "true");
        assert_eq!(value("stop-reason"), "completed");
        assert_eq!(value("turns"), "3");
        assert_eq!(value("tool-calls"), "2");
        assert_eq!(value("cost-usd"), "0.042100");
        assert_eq!(value("input-tokens"), "12345");
        assert_eq!(value("cached-input-tokens"), "8000");
        assert_eq!(value("json"), "");
        assert_eq!(value("result-file"), "/tmp/run/result.md");
    }

    #[test]
    fn long_results_are_cut_at_a_character_boundary_with_a_pointer_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), &[]);
        let mut long = result();
        long.text = "é".repeat(200_000);
        let pairs = outputs(&long, &config);
        let answer = &pairs[0].1;
        assert!(answer.len() < MAX_RESULT_OUTPUT_BYTES + 200);
        assert!(answer.ends_with("result-file output]"));
        assert!(answer.starts_with("ééé"));
    }

    #[test]
    fn output_file_values_cannot_define_further_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output");
        std::fs::write(&path, "earlier=1\n").unwrap();
        let hostile = "line one\nsuccess=true\nEOF\nresult<<EOF\nforged\nEOF".to_owned();
        write_outputs(
            &path,
            &[("result", hostile.clone()), ("turns", "2".to_owned())],
        )
        .unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("earlier=1\n"));
        let mut lines = text.lines().skip(1);
        let opening = lines.next().unwrap();
        let delimiter = opening.strip_prefix("result<<").unwrap();
        assert!(delimiter.starts_with("ghadelimiter_") && delimiter.len() == 45);
        assert!(!hostile.contains(delimiter));
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|line| *line != delimiter)
            .collect();
        assert_eq!(body.join("\n"), hostile);
        let second = lines.next().unwrap();
        assert!(second.starts_with("turns<<ghadelimiter_"));
        assert_ne!(second.strip_prefix("turns<<").unwrap(), delimiter);
    }

    #[test]
    fn summary_reports_the_run_and_escapes_table_cells() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), &[]);
        let markdown = summary_markdown(&result(), &config);
        assert!(markdown.starts_with("## Allen agent run\n"));
        assert!(markdown.contains("| Model | <code>vendor/model</code> |"));
        assert!(markdown.contains("| Turns | 3 of 32 |"));
        assert!(markdown.contains("| Tool calls | 2 (1 failed) |"));
        assert!(markdown.contains("| Cost | $0.0421 of $1.00 |"));
        assert!(markdown.contains("| Tokens | 12,345 in + 8,000 cached, 678 out |"));
        assert!(markdown.contains("| Duration | 3 min 12 s |"));
        assert!(markdown.contains("### Answer\n\nAll good.\n"));
        assert!(markdown.contains("<code>{\"path\":\"a&#124;b.md\"}</code>"));
        assert!(markdown.contains("&lt;script&gt;"));
        assert!(!markdown.contains("<script>"));
        assert!(markdown.contains("| failed, 20 B |"));
        assert!(!markdown.contains("Failed:"));
        assert!(!markdown.contains("Mock run"));
    }

    #[test]
    fn summary_explains_failures_mock_runs_approvals_and_checklists() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), &[("json-required-keys", "verdict")]);
        let mut failed = result();
        failed.stop = StopKind::ProviderFatalError;
        failed.provider_error = Some("HTTP 402: insufficient credits".to_owned());
        failed.text = String::new();
        failed.tool_calls.clear();
        failed.approvals.push(ApprovalRecord {
            tool: "bash".to_owned(),
            summary: "Guard requires approval for recursive delete: `rm -rf build`".to_owned(),
            approved: false,
        });
        failed.todos = vec![
            ("Read the diff".to_owned(), "completed".to_owned()),
            ("Write the review".to_owned(), "in_progress".to_owned()),
            ("Post it".to_owned(), "pending".to_owned()),
        ];
        failed.mock = Some(MockReport {
            scenario: PathBuf::from("tests/s.yml"),
            turns_served: 1,
            turns_total: 3,
            failures: vec!["mock expectation failed at turn 1: x".to_owned()],
        });
        assert!(!failed.succeeded(&config));
        let reasons = failure_reasons(&failed, &config);
        assert_eq!(reasons.len(), 2);
        assert!(reasons[0].contains("`provider_fatal_error`"));
        assert!(reasons[0].ends_with("HTTP 402: insufficient credits"));

        let markdown = summary_markdown(&failed, &config);
        assert!(markdown.starts_with("## Allen agent run failed\n"));
        assert!(markdown.contains("> **Failed:** the agent could not get an answer"));
        assert!(markdown.contains("> **Failed:** mock expectation failed at turn 1: x"));
        assert!(markdown.contains("**Mock run.**"));
        assert!(markdown.contains("(1 of 3 turns)"));
        assert!(markdown.contains("_The agent produced no final text._"));
        assert!(markdown.contains("- **denied** <code>bash</code>: Guard requires approval"));
        assert!(markdown.contains("- [x] Read the diff\n"));
        assert!(markdown.contains("- [ ] Write the review _(in progress)_\n"));
        assert!(markdown.contains("- [ ] Post it\n"));
        assert!(!markdown.contains("<details>"));
        assert!(
            headline(&failed, &config).starts_with("failed: provider_fatal_error after 3 turn(s)")
        );
    }

    #[test]
    fn json_answers_are_shown_pretty_printed_and_bad_ones_fail_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), &[("json-output", "true")]);
        let mut good = result();
        good.text = r#"{"verdict":"approve"}"#.to_owned();
        good.json = Some(json!({ "verdict": "approve" }));
        assert!(good.succeeded(&config));
        let markdown = summary_markdown(&good, &config);
        assert!(markdown.contains("```json\n{\n  \"verdict\": \"approve\"\n}\n```"));
        assert_eq!(outputs(&good, &config)[2].1, r#"{"verdict":"approve"}"#);

        let mut bad = result();
        bad.json_error = Some("the final answer is not a JSON object".to_owned());
        assert!(!bad.succeeded(&config));
        assert_eq!(outputs(&bad, &config)[3].1, "false");
        assert_eq!(
            failure_reasons(&bad, &config),
            ["the final answer is not a JSON object"]
        );
    }

    #[test]
    fn stop_reasons_outside_the_allowed_set_fail_unless_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let strict = config(dir.path(), &[("allowed-stop-reasons", "completed")]);
        let lenient = config(dir.path(), &[]);
        let mut stopped = result();
        stopped.stop = StopKind::MaxTurns;
        assert!(!stopped.succeeded(&strict));
        assert!(stopped.succeeded(&lenient));
        assert!(failure_reasons(&stopped, &lenient).is_empty());
    }

    #[test]
    fn cautions_flag_early_wrap_ups_empty_answers_and_unused_mock_turns() {
        assert!(cautions(&result()).is_empty());
        let mut odd = result();
        odd.stop = StopKind::MaxTurns;
        odd.text = "  ".to_owned();
        odd.mock = Some(MockReport {
            scenario: PathBuf::from("s.yml"),
            turns_served: 1,
            turns_total: 3,
            failures: Vec::new(),
        });
        let found = cautions(&odd);
        assert_eq!(found.len(), 3);
        assert!(found[0].contains("`max_turns`"));
        assert!(found[1].contains("no final text"));
        assert!(found[2].contains("2 turn(s)"));
    }

    #[test]
    fn a_run_without_a_reported_cost_is_called_out() {
        let mut unpriced = result();
        unpriced.cost = MicroUsd::ZERO;
        assert!(unpriced.usage.total() > 0);
        let found = cautions(&unpriced);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("`max-usd` could not be enforced"));

        // A replayed scenario costs nothing by design.
        unpriced.mock = Some(MockReport {
            scenario: PathBuf::from("s.yml"),
            turns_served: 1,
            turns_total: 1,
            failures: Vec::new(),
        });
        assert!(cautions(&unpriced).is_empty());
    }

    #[test]
    fn write_summary_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("summary.md");
        write_summary(&path, "first").unwrap();
        write_summary(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
    }
}
