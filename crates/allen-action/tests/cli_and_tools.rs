//! The command line, the optional tools and the ways a run can go wrong.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod common;

use common::{BINARY, Job};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn cli(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(BINARY)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn informational_commands_print_and_exit_zero() {
    let (status, stdout, _) = cli(&["version"]);
    assert_eq!(status, 0);
    assert_eq!(
        stdout.lines().next(),
        Some(concat!("allen-action ", env!("CARGO_PKG_VERSION")))
    );
    // A second line names the sources, but only in builds that recorded them.
    assert!(
        stdout
            .lines()
            .skip(1)
            .all(|line| line.starts_with("source: "))
    );

    let (status, stdout, _) = cli(&["help"]);
    assert_eq!(status, 0);
    assert!(stdout.contains("Usage: allen-action <command>"));
    let (status, no_args, _) = cli(&[]);
    assert_eq!(status, 0);
    assert_eq!(no_args, stdout);

    let (status, stdout, _) = cli(&["inputs"]);
    assert_eq!(status, 0);
    assert!(stdout.lines().any(|line| line.starts_with("mock-scenario")));

    let (status, stdout, _) = cli(&["inputs", "--json"]);
    assert_eq!(status, 0);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(parsed.as_array().unwrap().len() > 30);

    let (status, stdout, stderr) = cli(&["frobnicate"]);
    assert_eq!(status, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("unknown command `frobnicate`"));
}

#[test]
fn invalid_inputs_exit_with_status_two_and_report_failure() {
    let done = Job::new()
        .input("prompt", "")
        .scenario("turns: [{ text: x }]")
        .run();
    done.assert_failure(2);
    assert!(
        done.stdout
            .contains("::error title=allen-action::give the agent a task")
    );
    assert_eq!(done.outputs.len(), 1, "only `success` is written");
    assert!(done.summary.is_empty());

    let bad_choice = Job::new()
        .input("tools", "everything")
        .scenario("turns: [{ text: x }]")
        .run();
    bad_choice.assert_failure(2);
    assert!(bad_choice.stdout.contains("input `tools` must be one of"));

    let bad_scenario = Job::new().scenario("turns: [{ txet: typo }]").run();
    bad_scenario.assert_failure(2);
    assert!(bad_scenario.stdout.contains("scenario does not match"));

    let unknown_override = Job::new()
        .scenario("turns: [{ text: x }]")
        .arg("--input")
        .arg("modle=x")
        .run();
    unknown_override.assert_failure(2);
    assert!(unknown_override.stdout.contains("unknown input `modle`"));
}

#[test]
fn runs_outside_github_actions_with_plain_output() {
    let done = Job::new()
        .local()
        .arg("--input")
        .arg("prompt=What is in here?")
        .arg("--input=max-turns=3")
        .scenario(
            r#"
turns:
  - expect:
      last_message_contains: ["What is in here?"]
      no_message_contains: ["<github_context>"]
    tool_calls: [{ name: ls, arguments: { path: "." } }]
  - text: A README and a src directory.
"#,
        )
        .run();
    assert_eq!(done.status, 0, "{}", done.describe());
    assert!(done.outputs.is_empty(), "no GITHUB_OUTPUT outside Actions");
    assert!(done.summary.is_empty());
    assert!(
        !done.stdout.lines().any(|line| line.starts_with("::")),
        "{}",
        done.stdout
    );
    assert!(done.stdout.contains("--- Allen agent configuration"));
    assert!(done.stdout.contains("limits:          3 turns"));
    assert!(done.stdout.contains("--- ls {\"path\":\".\"} [ok,"));
    assert!(done.stdout.contains("A README and a src directory."));
    assert!(done.stdout.contains("result file: "));
    assert!(
        done.stdout
            .contains("notice: Allen agent: succeeded: completed after 2 turn(s)")
    );
}

#[test]
fn failed_mock_expectations_fail_the_step() {
    let done = Job::new()
        .scenario(
            r"
turns:
  - expect:
      tools_include: [bash]
    text: never sent
",
        )
        .run();
    done.assert_failure(1);
    assert!(
        done.stdout.contains(
            "mock expectation failed at turn 1: the request does not declare tool `bash`"
        )
    );
    assert!(done.summary.contains("mock expectation failed at turn 1"));
}

#[test]
fn unused_scenario_turns_are_flagged() {
    let done = Job::new()
        .scenario("turns: [{ text: done early }, { text: never asked for }]")
        .run();
    done.assert_success();
    assert!(
        done.stdout
            .contains("the mock scenario has 1 turn(s) the agent never asked for")
    );
}

#[test]
fn the_prompt_can_come_from_a_file_and_the_system_prompt_can_be_shaped() {
    let job = Job::new().input("prompt", "");
    std::fs::write(job.root().join("task.md"), "Review the change in src/.\n").unwrap();
    let done = job
        .input("prompt-file", "../task.md")
        .input("system-prompt", "You are a terse release-notes writer.")
        .input(
            "append-system-prompt",
            "## House rules\nNever use exclamation marks.",
        )
        .scenario(
            r###"
turns:
  - expect:
      last_message_contains: ["Review the change in src/."]
      system_contains:
        - "You are a terse release-notes writer."
        - "## House rules"
        - "## Untrusted content"
        - "Working directory:"
      no_message_contains: ["You are Allen, a focused software engineering agent"]
    text: ok
"###,
        )
        .run();
    done.assert_success();
}

#[test]
fn the_agent_can_be_confined_to_a_subdirectory() {
    let done = Job::new()
        .file("packages/api/handler.rs", "pub fn handle() {}\n")
        .input("working-directory", "packages/api")
        .scenario(
            r##"
turns:
  - tool_calls:
      - name: ls
        arguments: { path: "." }
      - name: read
        arguments: { path: "../../README.md" }
  - expect:
      any_message_contains: ["handler.rs"]
      no_message_contains: ["# Demo project"]
    text: Only the api package is visible.
"##,
        )
        .run();
    done.assert_success();
    assert!(done.stdout.contains("packages/api"));
}

#[test]
fn tools_can_be_switched_off_entirely() {
    let done = Job::new()
        .input("tools", "none")
        .scenario(
            r"
turns:
  - expect:
      body_absent: [tools]
      system_contains: [No tools are enabled]
    text: I can only talk.
",
        )
        .run();
    done.assert_success();
    assert!(done.stdout.contains("tools:           none"));
}

#[test]
fn line_numbers_follow_the_preset_and_can_be_overridden() {
    let numbered = Job::new()
        .scenario(
            r#"
turns:
  - tool_calls: [{ name: read, arguments: { path: src/main.rs } }]
  - expect: { last_message_contains: ["1 │ fn main() {"] }
    text: ok
"#,
        )
        .run();
    numbered.assert_success();

    let plain = Job::new()
        .input("line-numbers", "false")
        .scenario(
            r#"
turns:
  - tool_calls: [{ name: read, arguments: { path: src/main.rs } }]
  - expect:
      last_message_contains: ["fn main() {"]
      no_message_contains: ["1 │"]
    text: ok
"#,
        )
        .run();
    plain.assert_success();
}

#[test]
fn git_read_shows_history_and_diffs_without_a_shell() {
    let done = Job::new()
        .git_init()
        .file(
            "src/main.rs",
            "fn main() {\n    println!(\"hello, world\");\n}\n",
        )
        .git(&["commit", "-q", "-am", "Greet the world"])
        .input("git-read", "true")
        .scenario(
            r#"
turns:
  - expect:
      tools_include: [git_read]
      tools_exclude: [bash]
    tool_calls:
      - name: git_read
        arguments: { action: log, limit: 5 }
      - name: git_read
        arguments: { action: diff, base: "HEAD~1", head: HEAD }
      - name: git_read
        arguments: { action: show, rev: "--output=/tmp/pwned" }
  - expect:
      any_message_contains:
        - "Greet the world"
        - "+    println!(\"hello, world\");"
        - "-    println!(\"hello\");"
    text: The last commit changes the greeting.
"#,
        )
        .run();
    done.assert_success();
    // The three calls run concurrently, so look them up by call id.
    let mut outcomes: Vec<(String, bool)> = done
        .events()
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| {
            (
                event["call_id"].as_str().unwrap().to_owned(),
                event["is_error"].as_bool().unwrap(),
            )
        })
        .collect();
    outcomes.sort();
    assert_eq!(
        outcomes,
        [
            ("call_1_1".to_owned(), false),
            ("call_1_2".to_owned(), false),
            ("call_1_3".to_owned(), true)
        ],
        "option injection is refused"
    );
    assert!(!std::path::Path::new("/tmp/pwned").exists());
}

#[test]
fn the_todo_tool_shows_up_as_a_checklist() {
    let done = Job::new()
        .input("todo", "true")
        .scenario(
            r"
turns:
  - expect:
      tools_include: [todo]
    tool_calls:
      - name: todo
        arguments:
          items:
            - { label: Read the diff, status: completed }
            - { label: Write the review, status: in_progress }
            - { label: Double-check line numbers, status: pending }
  - text: Review written.
",
        )
        .run();
    done.assert_success();
    assert!(done.summary.contains("### Checklist"));
    assert!(done.summary.contains("- [x] Read the diff\n"));
    assert!(
        done.summary
            .contains("- [ ] Write the review _(in progress)_\n")
    );
    assert!(done.summary.contains("- [ ] Double-check line numbers\n"));
}

#[test]
fn log_and_summary_can_be_reduced() {
    let done = Job::new()
        .input("log-tool-output", "false")
        .input("summary", "false")
        .scenario(
            r"
turns:
  - tool_calls: [{ name: read, arguments: { path: README.md } }]
  - text: Read it.
",
        )
        .run();
    done.assert_success();
    assert!(
        done.stdout
            .contains("::group::read {\"path\":\"README.md\"} [ok,")
    );
    assert!(
        !done
            .stdout
            .contains("A tiny project used to test the agent.")
    );
    assert!(done.summary.is_empty());
}

#[test]
fn step_debug_logging_adds_turn_accounting() {
    let scenario =
        "turns: [{ text: ok, usage: { prompt_tokens: 10, completion_tokens: 2, cost: 0.0004 } }]";
    let quiet = Job::new().scenario(scenario).run();
    assert!(!quiet.stdout.contains("::debug::"));
    let verbose = Job::new().env("RUNNER_DEBUG", "1").scenario(scenario).run();
    verbose.assert_success();
    assert!(
        verbose
            .stdout
            .contains("::debug::turn 1 settled: $0.0004 spent, 12 tokens so far")
    );
}

#[test]
fn a_cancelled_job_stops_promptly_and_still_reports() {
    let job = Job::new().scenario(
        r"
turns:
  - text: This answer arrives far too late.
    delay_ms: 60000
",
    );
    let root = job.root();
    let child = job
        .command()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Let the run reach the model call, then cancel as a runner does.
    std::thread::sleep(Duration::from_millis(1500));
    let cancelled_at = Instant::now();
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let output = child.wait_with_output().unwrap();
    let took = cancelled_at.elapsed();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(took < Duration::from_secs(5), "took {took:?}");
    let outputs = common::parse_outputs(&std::fs::read_to_string(root.join("output.txt")).unwrap());
    assert_eq!(outputs["success"], "false");
    assert_eq!(outputs["stop-reason"], "cancelled");
    assert!(stdout.contains("the agent was cancelled"));
    let summary = std::fs::read_to_string(root.join("summary.md")).unwrap();
    assert!(summary.contains("<code>cancelled</code>"));
}

/// A runner can cancel a step at any moment, also before the agent has
/// started. Here the runner process is held at reading the key, cancelled,
/// and only then given the key: it must still stop as cancelled and report.
#[test]
fn a_cancellation_during_set_up_is_not_lost() {
    use std::io::Write;

    let job = Job::new()
        .scenario("turns: [{ text: This answer should never be asked for. }]")
        .arg("--api-key-stdin");
    let root = job.root();
    let mut child = job
        .command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The process is now waiting for the key on standard input.
    std::thread::sleep(Duration::from_millis(1000));
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    std::thread::sleep(Duration::from_millis(300));
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"sk-or-v1-made-up-for-this-test").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(1), "{stdout}");
    let outputs = common::parse_outputs(&std::fs::read_to_string(root.join("output.txt")).unwrap());
    assert_eq!(outputs["success"], "false");
    assert_eq!(outputs["stop-reason"], "cancelled");
    assert_eq!(outputs["turns"], "0");
}
