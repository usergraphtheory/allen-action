//! Builds the Allen agent from a [`Config`] and runs it to the end.

use crate::config::{ApprovalPolicy, Config, ToolPreset};
use crate::console::{Console, Level};
use crate::error::ActionError;
use crate::outcome::StopKind;
use crate::prompt;
use crate::track::{ApprovalRecord, ToolCallSummary, Tracker, lock};
use allen_agent::fs::WorkspaceFs;
use allen_agent::prelude::{
    Agent, AgentOutput, ApprovalAction, BudgetLimits, InMemoryStore, JsonOutputCheck, MicroUsd,
    RetryPolicy, SecretString, SessionId, TenantId, Tool, WireProtocol, extract_json_object,
};
use allen_agent::tools::{EditTool, FindTool, GrepTool, LsTool, ReadTool, WriteTool};
use allen_harness::git_read::{GitReadTool, GithubReadTool};
use allen_harness::process::{BashTool, BashToolConfig, LocalProcessManager, ProcessManagerConfig};
use allen_runtime::atif::{AtifExportOptions, export_entries_to_atif_json};
use allen_runtime::web_tools::WebFetchTool;
use allen_store::SessionStore;
use allen_types::money::TokenUsage;
use openrouter_mock::{MockConfig, MockServer, Scenario};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Time the agent gets past its wall-clock limit before it is cut off.
///
/// Allen checks the limit between steps, so a long tool call can overrun it.
const HARD_STOP_GRACE: Duration = Duration::from_secs(60);
/// Time allowed for a finished session to shut down.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause after cancelling a session that was cut short.
const CANCEL_SETTLE: Duration = Duration::from_millis(200);
/// API key sent to the built-in mock, which does not check it.
const MOCK_API_KEY: &str = "mock-key";

/// What the built-in mock saw during a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockReport {
    /// Scenario file that was replayed.
    pub scenario: PathBuf,
    /// Turns the agent consumed.
    pub turns_served: usize,
    /// Turns in the scenario.
    pub turns_total: usize,
    /// Failed expectations and requests beyond the last turn.
    pub failures: Vec<String>,
}

/// Paths of the files a run leaves behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFiles {
    /// Directory that holds the files below.
    pub dir: PathBuf,
    /// The final answer.
    pub result: PathBuf,
    /// One JSON line per agent event.
    pub events: PathBuf,
    /// The session as an ATIF trajectory.
    pub trajectory: PathBuf,
}

/// Everything known about a finished run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    /// Why the agent stopped.
    pub stop: StopKind,
    /// The final answer, or the last text the model produced.
    pub text: String,
    /// The final answer parsed as a JSON object, when one was required.
    pub json: Option<Value>,
    /// Why the final answer is not the required JSON object.
    pub json_error: Option<String>,
    /// Completed model turns.
    pub turns: u32,
    /// Finished tool calls, in order.
    pub tool_calls: Vec<ToolCallSummary>,
    /// Token usage of the run.
    pub usage: TokenUsage,
    /// Cost of the run.
    pub cost: MicroUsd,
    /// Model slug the run used.
    pub model: String,
    /// Allen session identifier.
    pub session_id: String,
    /// Last provider error message.
    pub provider_error: Option<String>,
    /// Guarded actions and the decisions taken.
    pub approvals: Vec<ApprovalRecord>,
    /// Final state of the `todo` checklist, as `(label, status)`.
    pub todos: Vec<(String, String)>,
    /// Wall-clock duration of the run.
    pub elapsed: Duration,
    /// Report from the built-in mock, when a scenario was replayed.
    pub mock: Option<MockReport>,
    /// Files written for later steps.
    pub files: OutputFiles,
}

impl RunResult {
    /// `true` when the run met the workflow's success criteria.
    #[must_use]
    pub fn succeeded(&self, config: &Config) -> bool {
        config.allowed_stop_reasons.contains(&self.stop)
            && self.json_error.is_none()
            && self
                .mock
                .as_ref()
                .is_none_or(|mock| mock.failures.is_empty())
    }
}

fn setup(context: &str, error: impl std::fmt::Display) -> ActionError {
    ActionError::Setup(format!("{context}: {error}"))
}

/// Assembles the tools the configuration asks for.
fn build_tools(config: &Config) -> Result<Vec<Arc<dyn Tool>>, ActionError> {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    if config.tools.preset != ToolPreset::None {
        let fs = WorkspaceFs::open(&config.workspace).map_err(|e| setup("workspace", e))?;
        tools.push(Arc::new(
            ReadTool::with_fs(fs.clone()).with_line_numbers(config.tools.line_numbers),
        ));
        tools.push(Arc::new(LsTool::with_fs(fs.clone())));
        tools.push(Arc::new(FindTool::with_fs(fs.clone())));
        tools.push(Arc::new(GrepTool::with_fs(fs.clone())));
        if config.tools.preset == ToolPreset::Coding {
            tools.push(Arc::new(WriteTool::with_fs(fs.clone())));
            tools.push(Arc::new(EditTool::with_fs(fs.clone())));
            // Allen starts shell commands with an empty environment plus
            // PATH, HOME and TMPDIR. Only variables named in `shell-env` are
            // added, so job secrets stay out of reach of the commands.
            let manager = LocalProcessManager::open(
                fs.root(),
                ProcessManagerConfig::default()
                    .with_allowlisted_env(config.tools.shell_env.clone()),
            )
            .map_err(|e| setup("shell", e))?;
            tools.push(Arc::new(BashTool::new_with_manager(
                Arc::new(manager),
                BashToolConfig::production(),
            )));
        }
    }
    let repositories = || BTreeMap::from([(".".to_owned(), config.workspace.clone())]);
    if config.tools.git_read {
        tools.push(Arc::new(GitReadTool::new(repositories())));
    }
    if config.tools.github_read {
        tools.push(Arc::new(GithubReadTool::new(repositories())));
    }
    if config.tools.web_fetch {
        tools.push(Arc::new(WebFetchTool::default()));
    }
    Ok(tools)
}

struct Wiring {
    tracker: Tracker,
    store: Arc<InMemoryStore>,
}

fn build_agent(
    config: &Config,
    api_key: Option<SecretString>,
    base_url: &str,
    wiring: &Wiring,
) -> Result<Agent<InMemoryStore>, ActionError> {
    let limits = BudgetLimits {
        hard_cost_cap: Some(config.limits.max_spend),
        hard_token_cap: config.limits.max_total_tokens,
        max_wall_clock: Some(config.limits.timeout),
        ..BudgetLimits::default()
    };
    let policy = config.tools.approvals;
    let approval_tracker = wiring.tracker.clone();
    let event_tracker = wiring.tracker.clone();

    let mut builder = Agent::builder()
        .with_store(Arc::clone(&wiring.store))
        .in_dir(&config.workspace)
        // Every OpenRouter slug, `openrouter/auto` included, is addressed
        // through Allen's `openrouter/` provider prefix.
        .with_model(format!("openrouter/{}", config.model.slug))
        .with_base_url(base_url)
        .with_wire_protocol(WireProtocol::OpenAiCompletions)
        .with_project_context(config.project_context)
        .with_max_turns(config.limits.max_turns)
        .with_limits(limits)
        .with_soft_stop_ratio(0.9)
        .with_final_turn_prompt(prompt::FINAL_TURN_PROMPT)
        .with_thinking(config.model.thinking)
        .with_residency(config.model.residency.clone())
        .with_provider_policy(config.model.provider_policy.clone())
        .on_event(move |event| event_tracker.observe(event));

    // With `approvals: fail` no handler is installed. Allen then pauses the
    // session at the first guarded action and hands control back, and the
    // run ends there: the action does not run and the model is not called
    // again.
    if policy != ApprovalPolicy::Fail {
        builder = builder.on_approval(move |pending| {
            let approved = policy == ApprovalPolicy::Allow;
            approval_tracker.approval(pending, approved);
            if approved {
                ApprovalAction::approve()
            } else {
                ApprovalAction::deny(prompt::DENIAL_REASON)
            }
        });
    }

    if !config.model.retries {
        // Without an explicit policy Allen's runtime retries rate limits,
        // upstream errors and dropped streams up to four times per turn.
        builder = builder.with_retry_policy(RetryPolicy::disabled());
    }
    if let Some(key) = api_key {
        builder = builder.with_api_key(key);
    }
    if let Some(custom) = &config.system_prompt {
        builder = builder.with_system_prompt(custom);
    }
    for section in prompt::system_sections(config) {
        builder = builder.with_prompt_addon(section);
    }
    if let Some(temperature) = config.model.temperature {
        builder = builder.with_temperature(temperature);
    }
    if let Some(max_tokens) = config.model.max_output_tokens {
        builder = builder.with_max_output_tokens(max_tokens);
    }
    if let Some(dir) = &config.skills_dir {
        builder = builder.with_skills(dir);
    }
    if config.tools.todo {
        builder = builder.with_todo_tool();
    }
    if let Some(keys) = &config.json_required_keys {
        builder =
            builder.with_json_output_check(JsonOutputCheck::new().with_required_keys(keys.clone()));
    }
    for tool in build_tools(config)? {
        builder = builder.with_tool(tool);
    }
    builder
        .build()
        .map_err(|e| ActionError::Setup(e.to_string()))
}

/// Set once the process has been told to stop, by [`listen_for_cancellation`].
static CANCELLATION: OnceLock<watch::Sender<bool>> = OnceLock::new();

/// Starts listening for SIGINT and SIGTERM, which is how a runner cancels a
/// step.
///
/// Call it once, from inside the async runtime, before the run is set up. The
/// signal handlers are in place when it returns, so a cancellation that
/// arrives while the inputs are still being read neither kills the process
/// nor gets lost: the run sees it as soon as it starts, stops, and still
/// writes its outputs.
pub fn listen_for_cancellation() {
    let (sender, _) = watch::channel(false);
    if CANCELLATION.set(sender.clone()).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let interrupt = signal(SignalKind::interrupt());
        let terminate = signal(SignalKind::terminate());
        tokio::spawn(async move {
            match (interrupt, terminate) {
                (Ok(mut interrupt), Ok(mut terminate)) => {
                    tokio::select! {
                        _ = interrupt.recv() => {}
                        _ = terminate.recv() => {}
                    }
                }
                (Ok(mut only), Err(_)) | (Err(_), Ok(mut only)) => {
                    only.recv().await;
                }
                (Err(_), Err(_)) => return,
            }
            // `send` would drop the news if nobody is subscribed yet, and
            // nobody is until the run starts.
            sender.send_replace(true);
        });
    }
    #[cfg(not(unix))]
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            sender.send_replace(true);
        }
    });
}

/// Resolves when the process has been told to stop. Never resolves if
/// [`listen_for_cancellation`] was not called.
async fn cancellation_signal() {
    let Some(sender) = CANCELLATION.get() else {
        return std::future::pending().await;
    };
    let mut receiver = sender.subscribe();
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

fn parse_json_answer(text: &str, required: &[String]) -> Result<Value, String> {
    let value = extract_json_object(text)
        .ok_or_else(|| "the final answer is not a JSON object".to_owned())?;
    let missing: Vec<&str> = required
        .iter()
        .filter(|key| value.get(key.as_str()).is_none())
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Ok(value)
    } else {
        Err(format!(
            "the final JSON object lacks the required key(s): {}",
            missing.join(", ")
        ))
    }
}

fn prepare_output_files(dir: &Path) -> Result<OutputFiles, ActionError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| ActionError::io(format!("cannot create {}", dir.display()), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // The files can quote anything the agent read; keep them private to the runner user.
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(OutputFiles {
        dir: dir.to_path_buf(),
        result: dir.join("result.md"),
        events: dir.join("events.jsonl"),
        trajectory: dir.join("trajectory.json"),
    })
}

async fn export_trajectory(
    store: &InMemoryStore,
    session_id: &str,
    model: &str,
    stop: StopKind,
    path: &Path,
) -> Result<(), String> {
    let tenant = TenantId::try_new("local").map_err(|e| e.to_string())?;
    let session = SessionId::try_new(session_id).map_err(|e| e.to_string())?;
    let branch = store
        .load_branch(&tenant, &session, None)
        .await
        .map_err(|e| e.to_string())?;
    let document = export_entries_to_atif_json(
        &branch.entries,
        &AtifExportOptions {
            session_id,
            agent_name: "allen-action",
            agent_version: env!("CARGO_PKG_VERSION"),
            model_name: Some(model),
            tool_definitions: None,
            status: stop.as_str(),
        },
    );
    let text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Runs the agent described by `config` and reports how it went.
///
/// `api_key` is the OpenRouter key; it may be `None` when a mock scenario is
/// replayed or when Allen is to read `OPENROUTER_API_KEY` itself.
/// `context_block` is appended to the prompt when present.
///
/// # Errors
///
/// Returns [`ActionError`] when the agent cannot be set up, the output files
/// cannot be written, or the session fails without leaving a result.
pub async fn execute(
    config: &Config,
    api_key: Option<SecretString>,
    context_block: Option<&str>,
    console: Arc<Mutex<Console>>,
    debug: bool,
) -> Result<RunResult, ActionError> {
    let files = prepare_output_files(&config.output_dir)?;
    let events = std::fs::File::create(&files.events)
        .map_err(|e| ActionError::io(format!("cannot create {}", files.events.display()), e))?;
    let tracker = Tracker::new(
        Arc::clone(&console),
        Some(Box::new(std::io::BufWriter::new(events))),
        config.log_tool_output,
        debug,
    );

    let (mock, base_url, api_key) = match &config.mock_scenario {
        Some(path) => {
            let scenario = Scenario::load(path).map_err(|e| ActionError::config(e.to_string()))?;
            let server = MockServer::start(scenario, MockConfig::default())
                .await
                .map_err(|e| setup("cannot start the mock server", e))?;
            let url = server.base_url();
            let key = match api_key {
                Some(key) => key,
                None => SecretString::try_new(MOCK_API_KEY).map_err(|e| setup("mock key", e))?,
            };
            (Some((server, path.clone())), url, Some(key))
        }
        None => (None, config.model.base_url.clone(), api_key),
    };

    let wiring = Wiring {
        tracker: tracker.clone(),
        store: Arc::new(InMemoryStore::new()),
    };
    let agent = build_agent(config, api_key, &base_url, &wiring)?;
    let user_prompt = prompt::user_prompt(&config.prompt, context_block);

    let started = Instant::now();
    let mut session = agent
        .start()
        .await
        .map_err(|e| ActionError::Setup(e.to_string()))?;
    let session_id = session.session_id().as_str().to_owned();
    tracker.record(json!({
        "event": "run_started",
        "session_id": session_id,
        "model": config.model.slug,
        "tools": config.tools.preset.as_str(),
    }));

    // Cancellation is looked at first, so a job that was cancelled while
    // the run was being set up never reaches the model.
    let finished: Result<Result<AgentOutput, _>, StopKind> = tokio::select! {
        biased;
        () = cancellation_signal() => Err(StopKind::Cancelled),
        output = session.send(user_prompt) => Ok(output),
        () = tokio::time::sleep(config.limits.timeout + HARD_STOP_GRACE) => {
            Err(StopKind::WallClockLimit)
        }
    };
    let paused = match &finished {
        Ok(Ok(output)) => match &output.stop_reason {
            allen_agent::StopReason::AwaitingApproval(pending) => {
                tracker.approval(pending, false);
                true
            }
            _ => false,
        },
        _ => false,
    };
    if finished.is_ok() && !paused {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
    } else {
        // Dropping the session cancels the turn in progress, where closing it
        // would wait for that turn. Give the runtime a moment to record the
        // cancellation before the session is exported.
        drop(session);
        tokio::time::sleep(CANCEL_SETTLE).await;
    }
    let elapsed = started.elapsed();

    let (stop, text, turns, usage, cost, provider_error) = match finished {
        Ok(Ok(output)) => {
            let stop = StopKind::from(&output.stop_reason);
            let provider_error = match output.stop_reason {
                allen_agent::StopReason::ProviderFatalError { message } => message,
                _ => None,
            };
            (
                stop,
                output.text,
                output.turns,
                output.usage,
                output.cost,
                provider_error,
            )
        }
        Ok(Err(error)) => return Err(ActionError::Session(error.to_string())),
        // The run was cut short: report what the event stream showed so far.
        Err(kind) => tracker.with_totals(|totals| {
            (
                kind,
                totals.last_text.clone(),
                totals.turns,
                TokenUsage::default(),
                totals.cost,
                None,
            )
        }),
    };
    let (tool_calls, approvals, seen_error, seen_tokens) = tracker.with_totals(|totals| {
        (
            totals.tool_calls.clone(),
            totals.approvals.clone(),
            totals.provider_error.clone(),
            totals.tokens,
        )
    });
    // A cancelled run has no per-kind token split; keep the running total.
    let usage = if usage == TokenUsage::default() && seen_tokens > 0 {
        TokenUsage {
            input_tokens: seen_tokens,
            ..TokenUsage::default()
        }
    } else {
        usage
    };
    // Allen reports a provider error only once it has given up on the call.
    let provider_error = provider_error.or(seen_error);

    let (json, json_error) = match &config.json_required_keys {
        Some(keys) if stop.has_answer() => match parse_json_answer(&text, keys) {
            Ok(value) => (Some(value), None),
            Err(reason) => (None, Some(reason)),
        },
        _ => (None, None),
    };

    let mock = match mock {
        Some((server, scenario)) => {
            let report = MockReport {
                scenario,
                turns_served: server.turns_served(),
                turns_total: server.turns_total(),
                failures: server.failures(),
            };
            server.shutdown().await;
            Some(report)
        }
        None => None,
    };

    tracker.record(json!({
        "event": "run_finished",
        "stop_reason": stop.as_str(),
        "turns": turns,
        "cost_micro_usd": cost.as_micros(),
    }));
    tracker.flush();
    let todos = agent
        .todos()
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            let status = serde_json::to_value(item.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            (item.label, status)
        })
        .collect();
    drop(agent);

    std::fs::write(&files.result, &text)
        .map_err(|e| ActionError::io(format!("cannot write {}", files.result.display()), e))?;
    if let Err(reason) = export_trajectory(
        &wiring.store,
        &session_id,
        &config.model.slug,
        stop,
        &files.trajectory,
    )
    .await
    {
        lock(&console).annotate(
            Level::Warning,
            "Trajectory not written",
            &format!("the session could not be exported: {reason}"),
        );
    }

    Ok(RunResult {
        stop,
        text,
        json,
        json_error,
        turns,
        tool_calls,
        usage,
        cost,
        model: config.model.slug.clone(),
        session_id,
        provider_error,
        approvals,
        todos,
        elapsed,
        mock,
        files,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn json_answers_are_extracted_and_checked_for_required_keys() {
        let keys = vec!["verdict".to_owned(), "comments".to_owned()];
        let fenced = "Here you go:\n```json\n{\"verdict\":\"approve\",\"comments\":[]}\n```";
        assert_eq!(
            parse_json_answer(fenced, &keys).unwrap(),
            json!({ "verdict": "approve", "comments": [] })
        );
        assert_eq!(
            parse_json_answer("{\"verdict\":\"approve\"}", &keys).unwrap_err(),
            "the final JSON object lacks the required key(s): comments"
        );
        assert_eq!(
            parse_json_answer("no json here", &[]).unwrap_err(),
            "the final answer is not a JSON object"
        );
        assert_eq!(parse_json_answer("{}", &[]).unwrap(), json!({}));
    }
}
