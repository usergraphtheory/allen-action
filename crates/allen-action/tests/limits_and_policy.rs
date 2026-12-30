//! Routing policy, limits, structured output and approvals, end to end.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod common;

use common::Job;

#[test]
fn routing_inputs_become_the_openrouter_provider_object() {
    let done = Job::new()
        .input("provider-order", "anthropic, amazon-bedrock")
        .input("provider-sort", "throughput")
        .input("allow-fallbacks", "false")
        .input("zero-data-retention", "true")
        .input("thinking", "high")
        .input("max-output-tokens", "2048")
        .scenario(
            r"
turns:
  - expect:
      body:
        model: vendor/model-1
        max_tokens: 2048
        reasoning: { effort: high }
        provider:
          order: [anthropic, amazon-bedrock]
          sort: throughput
          allow_fallbacks: false
          zdr: true
          data_collection: deny
    text: ok
",
        )
        .run();
    done.assert_success();
    assert!(done.stdout.contains(
        "routing:         zero data retention; order anthropic > amazon-bedrock; \
         sorted by throughput; no fallbacks"
    ));

    // Fallbacks stay on by default once routing preferences are sent.
    let defaults = Job::new()
        .input("provider-order", "anthropic")
        .scenario(
            r"
turns:
  - expect:
      body: { provider: { order: [anthropic], allow_fallbacks: true } }
    text: ok
",
        )
        .run();
    defaults.assert_success();
}

#[test]
fn residency_refuses_answers_from_outside_the_region() {
    let refused = Job::new()
        .input("residency", "us")
        .scenario("provider: DeepSeek\nturns: [{ text: THIS-MUST-NOT-LEAK }]")
        .run();
    refused.assert_failure(1);
    assert_eq!(refused.output("stop-reason"), "provider_fatal_error");
    assert_eq!(refused.output("result"), "");
    assert!(!refused.stdout.contains("THIS-MUST-NOT-LEAK"));
    assert!(!refused.summary.contains("THIS-MUST-NOT-LEAK"));
    assert!(
        refused
            .stdout
            .contains("answering provider \"DeepSeek\" is outside US residency allowlist")
    );

    let served = Job::new()
        .input("residency", "us")
        .scenario(
            r"
provider: Anthropic
turns:
  - expect:
      body: { provider: { allow_fallbacks: false, data_collection: deny } }
    text: Served from an allowed region.
",
        )
        .run();
    served.assert_success();
    assert_eq!(served.output("result"), "Served from an allowed region.");
}

#[test]
fn allowed_providers_restrict_who_may_answer() {
    let scenario = |provider: &str| {
        format!(
            r"
provider: {provider}
turns:
  - expect:
      body: {{ provider: {{ only: [anthropic, google-vertex], allow_fallbacks: false }} }}
    text: answered
"
        )
    };
    let allowed = Job::new()
        .input("allowed-providers", "anthropic\ngoogle-vertex")
        .scenario(&scenario("Google Vertex"))
        .run();
    allowed.assert_success();

    let other = Job::new()
        .input("allowed-providers", "anthropic\ngoogle-vertex")
        .scenario(&scenario("Together"))
        .run();
    other.assert_failure(1);
    assert!(other.stdout.contains("is outside allowlist"));

    // An allowlist entry outside the residency region is a configuration error.
    let conflicting = Job::new()
        .input("residency", "eu")
        .input("allowed-providers", "anthropic")
        .scenario("turns: [{ text: unreachable }]")
        .run();
    conflicting.assert_failure(2);
    assert!(conflicting.stdout.contains("::error title=allen-action::"));
}

#[test]
fn transient_provider_errors_are_retried_unless_retries_are_off() {
    let scenario = r"
turns:
  - error: { status: 429, message: Rate limit exceeded, retry_after_secs: 0 }
  - error: { status: 503, message: Upstream overloaded, retry_after_secs: 0 }
  - text: Recovered after two retries.
";
    let retried = Job::new().scenario(scenario).run();
    retried.assert_success();
    assert_eq!(retried.output("result"), "Recovered after two retries.");
    assert_eq!(retried.output("turns"), "1");
    assert!(retried.summary.contains("(3 of 3 turns)"));
    assert_eq!(
        retried.trajectory()["final_metrics"]["extra"]["provider_retry_count"],
        2
    );

    let failing = Job::new()
        .input("retries", "false")
        .scenario(scenario)
        .run();
    failing.assert_failure(1);
    assert_eq!(failing.output("stop-reason"), "provider_fatal_error");
    assert!(failing.stdout.contains("Rate limit exceeded"));
    assert!(
        failing
            .summary
            .contains("the agent could not get an answer from the model provider")
    );
}

#[test]
fn a_dropped_stream_is_retried_and_its_partial_text_discarded() {
    let done = Job::new()
        .scenario(
            r"
turns:
  - text: PARTIAL-TEXT-FROM-THE-DROPPED-STREAM
    truncate_stream: true
  - text: The complete answer.
",
        )
        .run();
    done.assert_success();
    assert_eq!(done.output("result"), "The complete answer.");
    assert!(
        done.stdout
            .contains("[the model call failed and is being retried]")
    );
    assert!(!done.summary.contains("PARTIAL-TEXT"));
}

#[test]
fn non_retryable_errors_fail_fast_with_the_provider_message() {
    let rejected = Job::new()
        .scenario(
            "turns: [{ error: { status: 400, message: vendor/model-1 is not a valid model ID } }, { text: unreachable }]",
        )
        .run();
    rejected.assert_failure(1);
    assert_eq!(rejected.output("stop-reason"), "provider_fatal_error");
    assert_eq!(rejected.output("turns"), "0");
    assert!(rejected.stdout.contains("is not a valid model ID"));
    assert!(rejected.summary.contains("is not a valid model ID"));
    assert!(
        rejected.summary.contains("(1 of 2 turns)"),
        "no retry was attempted"
    );

    // Allen maps HTTP 402 from the provider to its budget stop reason.
    let unpaid = Job::new()
        .scenario("turns: [{ error: { status: 402, message: Insufficient credits } }]")
        .run();
    unpaid.assert_failure(1);
    assert_eq!(unpaid.output("stop-reason"), "hard_budget_limit");
    assert!(
        unpaid
            .summary
            .contains("the provider account is out of credit")
    );
    assert!(unpaid.summary.contains("HTTP 402"));
}

#[test]
fn json_answers_are_validated_retried_and_exposed() {
    let corrected = Job::new()
        .input("json-required-keys", "verdict, comments")
        .scenario(
            r#"
turns:
  - expect:
      system_contains: ["single JSON object", "`verdict`, `comments`"]
    text: The verdict is approve.
  - expect:
      last_message_role: user
      last_message_contains: ["failed JSON validation", "verdict, comments"]
    text: |
      ```json
      {"verdict": "approve", "comments": ["nit: rename x"]}
      ```
"#,
        )
        .run();
    corrected.assert_success();
    assert_eq!(
        corrected.output("json"),
        r#"{"comments":["nit: rename x"],"verdict":"approve"}"#
    );
    assert_eq!(corrected.output("turns"), "2");
    assert!(corrected.summary.contains("\"verdict\": \"approve\""));

    let never = Job::new()
        .input("json-output", "true")
        .scenario("when_exhausted: repeat_last\nturns: [{ text: Still not JSON. }]")
        .run();
    never.assert_failure(1);
    assert_eq!(never.output("stop-reason"), "completed");
    assert_eq!(never.output("json"), "");
    assert!(
        never
            .stdout
            .contains("the final answer is not a JSON object")
    );

    let missing_key = Job::new()
        .input("json-required-keys", "verdict")
        .scenario("when_exhausted: repeat_last\nturns: [{ text: '{\"summary\": \"fine\"}' }]")
        .run();
    missing_key.assert_failure(1);
    assert!(
        missing_key
            .stdout
            .contains("lacks the required key(s): verdict")
    );
}

#[test]
fn the_turn_limit_ends_with_a_tool_free_wrap_up() {
    let scenario = r#"
turns:
  - tool_calls: [{ name: ls, arguments: { path: "." } }]
  - tool_calls: [{ name: read, arguments: { path: README.md } }]
  - expect:
      last_message_role: user
      last_message_contains: ["reached the limit for this run"]
      body_absent: [tools]
    text: Final answer from what I have.
"#;
    let wrapped = Job::new().input("max-turns", "2").scenario(scenario).run();
    wrapped.assert_success();
    assert_eq!(wrapped.output("stop-reason"), "max_turns");
    assert_eq!(wrapped.output("result"), "Final answer from what I have.");
    assert_eq!(
        wrapped.output("tool-calls"),
        "1",
        "the second call is skipped"
    );
    assert!(
        wrapped.stdout.contains(
            "::warning title=Allen agent::the agent reached the turn limit (`max_turns`)"
        )
    );

    let strict = Job::new()
        .input("max-turns", "2")
        .input("allowed-stop-reasons", "completed")
        .scenario(scenario)
        .run();
    strict.assert_failure(1);
    assert_eq!(strict.output("result"), "Final answer from what I have.");
    assert!(strict.summary.starts_with("## Allen agent run failed"));
}

#[test]
fn the_spend_cap_wraps_up_early_and_stops_hard_when_exceeded() {
    let soft = Job::new()
        .input("max-usd", "0.01")
        .scenario(
            r#"
turns:
  - tool_calls: [{ name: ls, arguments: { path: "." } }]
    usage: { prompt_tokens: 1000, completion_tokens: 10, cost: 0.0086 }
  - expect:
      body_absent: [tools]
      last_message_contains: ["reached the limit for this run"]
    text: Wrapping up within budget.
    usage: { prompt_tokens: 1000, completion_tokens: 10, cost: 0.0005 }
"#,
        )
        .run();
    soft.assert_success();
    assert_eq!(soft.output("stop-reason"), "completed_after_final_turn");
    assert_eq!(soft.output("cost-usd"), "0.009100");
    assert!(soft.summary.contains("| Cost | $0.0091 of $0.01 |"));

    let hard = Job::new()
        .input("max-usd", "0.01")
        .scenario(
            r#"
turns:
  - tool_calls: [{ name: ls, arguments: { path: "." } }]
    usage: { prompt_tokens: 1000, completion_tokens: 10, cost: 0.02 }
  - text: never reached
"#,
        )
        .run();
    hard.assert_failure(1);
    assert_eq!(hard.output("stop-reason"), "hard_budget_limit");
    assert_eq!(hard.output("cost-usd"), "0.020000");
    assert!(hard.summary.contains("(1 of 2 turns)"));
    assert!(
        hard.summary
            .contains("the agent reached the spend or token cap")
    );
    assert!(!hard.summary.contains("HTTP 402"));
}

#[test]
fn the_token_cap_stops_the_run() {
    let done = Job::new()
        .input("max-total-tokens", "1500")
        .scenario(
            r#"
turns:
  - tool_calls: [{ name: ls, arguments: { path: "." } }]
    usage: { prompt_tokens: 2000, completion_tokens: 100, cost: 0.001 }
  - text: never reached
"#,
        )
        .run();
    done.assert_failure(1);
    assert_eq!(done.output("stop-reason"), "hard_budget_limit");
}

fn guard_job(approvals: &str) -> Job {
    let job = Job::new()
        .input("tools", "coding")
        .input("approvals", approvals)
        .file("build/artifact.o", "object code");
    job.scenario(
        r#"
when_exhausted: repeat_last
turns:
  - tool_calls:
      - name: bash
        arguments: { command: "rm -rf build" }
  - tool_calls:
      - name: write
        arguments: { path: ".env", content: "TOKEN=1" }
  - text: Finished the clean-up attempt.
"#,
    )
}

#[test]
fn guarded_actions_are_denied_by_default() {
    let done = guard_job("deny").run();
    done.assert_success();
    assert!(done.workspace_path("build/artifact.o").exists());
    assert!(!done.workspace_path(".env").exists());
    assert_eq!(
        done.stdout
            .matches("::warning title=Guarded action denied::")
            .count(),
        2
    );
    assert!(done.summary.contains("### Guarded actions"));
    assert!(done.summary.contains("- **denied** <code>bash</code>:"));
    assert!(done.summary.contains("- **denied** <code>write</code>:"));
    let denied: Vec<String> = done
        .events()
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| event["output_text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        denied,
        ["approval denied by human", "approval denied by human"]
    );
}

#[test]
fn guarded_actions_run_when_the_workflow_allows_them() {
    let done = guard_job("allow").run();
    done.assert_success();
    assert!(!done.workspace_path("build").exists());
    assert_eq!(done.workspace_file(".env").unwrap(), "TOKEN=1");
    assert_eq!(
        done.stdout
            .matches("::warning title=Guarded action allowed::")
            .count(),
        2
    );
    assert!(done.summary.contains("- **allowed** <code>bash</code>:"));
}

#[test]
fn guarded_actions_can_stop_the_run() {
    let done = guard_job("fail").run();
    done.assert_failure(1);
    assert_eq!(done.output("stop-reason"), "approval_denied");
    assert!(done.workspace_path("build/artifact.o").exists());
    assert!(!done.workspace_path(".env").exists());
    assert_eq!(
        done.stdout
            .matches("::warning title=Guarded action denied::")
            .count(),
        1,
        "the run stops at the first guarded action"
    );
    assert!(
        done.stdout
            .contains("asked for a guarded action, which this workflow treats as fatal")
    );
    // The model is not asked again once the guarded action has been refused.
    assert!(done.summary.contains("(1 of 3 turns)"), "{}", done.summary);
    assert_eq!(done.output("turns"), "1");
    // A run that is cut short still leaves its files behind.
    assert!(std::path::Path::new(done.output("trajectory-file")).exists());
    assert_eq!(
        done.events().last().unwrap()["stop_reason"],
        "approval_denied"
    );
}
