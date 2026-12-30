//! Command line entry points.

use crate::config::{ApprovalPolicy, Config, ModelConfig, ToolPreset};
use crate::console::{Console, Level};
use crate::error::{ActionError, EXIT_RUN_FAILED, EXIT_USAGE};
use crate::github::{EventFacts, GithubEnv, context_block};
use crate::inputs::{INPUTS, RawInputs, env_name};
use crate::report;
use crate::run::{RunResult, execute, listen_for_cancellation};
use crate::track::lock;
use allen_agent::prelude::{ResidencyPolicy, SecretString};
use allen_model::provider::RestrictedRegion;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// Largest API key read from standard input.
const MAX_KEY_BYTES: u64 = 16 * 1024;

/// Help text printed by `allen-action help`.
pub const USAGE: &str = "\
Runs the Allen agent harness on a GitHub Actions runner, with OpenRouter as
the model provider.

Usage: allen-action <command> [options]

Commands:
  run        Run the agent. Inputs are read from INPUT_* environment variables.
  inputs     List the inputs, their environment variables and defaults.
  version    Print the version and, if known, the digest of the sources.
  help       Print this help.

Options for `run`:
  --input <name>=<value>   Set an input, overriding its environment variable.
                           May be given several times.
  --api-key-stdin          Read the OpenRouter API key from standard input
                           instead of the environment.

Options for `inputs`:
  --json                   Print the list as JSON.

The API key is taken from standard input with --api-key-stdin, else from the
openrouter-api-key input, else from OPENROUTER_API_KEY.

Exit status: 0 when the run met its success criteria, 1 when it did not,
2 when the inputs or the environment are invalid.
";

/// Digest of the sources this binary was built from, when the build recorded
/// one (`scripts/source-digest.sh`). The action's install script uses it to
/// tell whether a binary belongs to the copy of the action that is running.
pub const SOURCE_DIGEST: Option<&str> = option_env!("ALLEN_ACTION_SOURCE_DIGEST");

/// What `allen-action version` prints: the version, and on a second line the
/// source digest when one was recorded.
#[must_use]
pub fn version_text() -> String {
    let version = concat!("allen-action ", env!("CARGO_PKG_VERSION"));
    match SOURCE_DIGEST
        .map(str::trim)
        .filter(|digest| !digest.is_empty())
    {
        Some(digest) => format!("{version}\nsource: {digest}"),
        None => version.to_owned(),
    }
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the agent.
    Run {
        /// Read the API key from standard input.
        api_key_stdin: bool,
        /// `--input name=value` pairs, in order.
        overrides: Vec<(String, String)>,
    },
    /// List the inputs.
    Inputs {
        /// Print JSON instead of a table.
        json: bool,
    },
    /// Print the version.
    Version,
    /// Print the usage text.
    Help,
}

/// Parses the arguments that follow the program name.
///
/// # Errors
///
/// Returns a message describing the first argument that is not understood.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        return Ok(Command::Help);
    };
    match command.as_str() {
        "help" | "--help" | "-h" => Ok(Command::Help),
        "version" | "--version" | "-V" => Ok(Command::Version),
        "inputs" => {
            let mut json = false;
            for arg in args {
                match arg.as_str() {
                    "--json" => json = true,
                    other => return Err(format!("unknown option `{other}` for `inputs`")),
                }
            }
            Ok(Command::Inputs { json })
        }
        "run" => {
            let mut api_key_stdin = false;
            let mut overrides = Vec::new();
            while let Some(arg) = args.next() {
                if arg == "--api-key-stdin" {
                    api_key_stdin = true;
                    continue;
                }
                let pair = if arg == "--input" {
                    args.next()
                        .ok_or_else(|| "--input needs <name>=<value>".to_owned())?
                } else if let Some(pair) = arg.strip_prefix("--input=") {
                    pair.to_owned()
                } else {
                    return Err(format!("unknown option `{arg}` for `run`"));
                };
                let (name, value) = pair
                    .split_once('=')
                    .ok_or_else(|| format!("--input needs <name>=<value>, got `{pair}`"))?;
                overrides.push((name.trim().to_owned(), value.to_owned()));
            }
            Ok(Command::Run {
                api_key_stdin,
                overrides,
            })
        }
        other => Err(format!("unknown command `{other}`")),
    }
}

/// Renders the input list for `allen-action inputs`.
#[must_use]
pub fn inputs_listing(json: bool) -> String {
    if json {
        let items: Vec<serde_json::Value> = INPUTS
            .iter()
            .map(|spec| {
                serde_json::json!({
                    "name": spec.name,
                    "env": env_name(spec.name),
                    "default": spec.default,
                    "summary": spec.summary,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&items).unwrap_or_default();
    }
    let width = INPUTS.iter().map(|spec| spec.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for spec in INPUTS {
        let default = if spec.default.is_empty() {
            String::new()
        } else {
            format!(" [default: {}]", spec.default)
        };
        out.push_str(&format!(
            "{:width$}  {}{default}\n",
            spec.name, spec.summary
        ));
    }
    out
}

fn read_key_from(stdin: &mut dyn Read) -> Result<Option<String>, ActionError> {
    let mut text = String::new();
    stdin
        .take(MAX_KEY_BYTES)
        .read_to_string(&mut text)
        .map_err(|e| ActionError::io("cannot read the API key from standard input", e))?;
    let trimmed = text.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

/// The routing policy in the words of the inputs that set it.
fn describe_routing(model: &ModelConfig) -> String {
    let policy = &model.provider_policy;
    let mut parts: Vec<String> = Vec::new();
    let region = match &model.residency {
        ResidencyPolicy::Global => None,
        ResidencyPolicy::Enforced { region, .. } => Some(*region),
    };
    let allowlist = policy.residency.allowlist().unwrap_or_default();
    if let Some(region) = region {
        parts.push(format!(
            "{} providers only",
            match region {
                RestrictedRegion::Us => "US",
                RestrictedRegion::Eu => "EU",
            }
        ));
    }
    if !allowlist.is_empty() {
        parts.push(format!("only {}", allowlist.join(", ")));
    }
    if policy.zero_data_retention {
        parts.push("zero data retention".to_owned());
    }
    if !policy.provider_order.is_empty() {
        parts.push(format!("order {}", policy.provider_order.join(" > ")));
    }
    if let Some(sort) = policy.provider_sort {
        parts.push(format!("sorted by {}", sort.as_str()));
    }
    if !model.has_routing() {
        return "OpenRouter's defaults".to_owned();
    }
    if policy.residency.is_enforced() || !policy.allow_fallbacks {
        parts.push("no fallbacks".to_owned());
    }
    parts.join("; ")
}

fn describe(config: &Config, console: &mut Console) {
    let tools = &config.tools;
    let mut names: Vec<&str> = match tools.preset {
        ToolPreset::None => Vec::new(),
        ToolPreset::ReadOnly => vec!["read", "ls", "find", "grep"],
        ToolPreset::Coding => vec!["read", "ls", "find", "grep", "write", "edit", "bash"],
    };
    for (enabled, name) in [
        (tools.git_read, "git_read"),
        (tools.github_read, "github_read"),
        (tools.web_fetch, "web_fetch"),
        (tools.todo, "todo"),
    ] {
        if enabled {
            names.push(name);
        }
    }
    let shell_env: Vec<&str> = tools
        .shell_env
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    console.group("Allen agent configuration");
    console.line(&format!("  version:         {}", env!("CARGO_PKG_VERSION")));
    console.line(&format!("  model:           {}", config.model.slug));
    match &config.mock_scenario {
        Some(path) => console.line(&format!(
            "  endpoint:        built-in mock replaying {}",
            path.display()
        )),
        None => console.line(&format!("  endpoint:        {}", config.model.base_url)),
    }
    console.line(&format!(
        "  workspace:       {}",
        config.workspace.display()
    ));
    console.line(&format!(
        "  tools:           {}",
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    ));
    if !shell_env.is_empty() {
        console.line(&format!("  shell-env:       {}", shell_env.join(", ")));
    }
    console.line(&format!(
        "  limits:          {} turns, {}, {} min",
        config.limits.max_turns,
        config.limits.max_spend.format_usd_2(),
        config.limits.timeout.as_secs() / 60
    ));
    console.line(&format!(
        "  routing:         {}",
        describe_routing(&config.model)
    ));
    console.line(&format!(
        "  project-context: {}",
        if config.project_context { "on" } else { "off" }
    ));
    console.line(&format!(
        "  approvals:       {}",
        match tools.approvals {
            ApprovalPolicy::Deny => "deny (guarded actions are refused)",
            ApprovalPolicy::Allow => "allow (guarded actions run)",
            ApprovalPolicy::Fail => "fail (a guarded action stops the run)",
        }
    ));
    console.end_group();
}

struct Session<'a> {
    env: &'a HashMap<String, String>,
    github: &'a GithubEnv,
    console: &'a Arc<Mutex<Console>>,
}

async fn run_inner(
    session: &Session<'_>,
    api_key_stdin: bool,
    overrides: &[(String, String)],
    stdin: &mut dyn Read,
) -> Result<(Config, RunResult), ActionError> {
    let Session {
        env,
        github,
        console,
    } = *session;

    let mut raw = RawInputs::from_env(env.iter().map(|(k, v)| (k.clone(), v.clone())));
    for (name, value) in overrides {
        raw.set(name, value)?;
    }

    let stdin_key = if api_key_stdin {
        read_key_from(stdin)?
    } else {
        None
    };
    let key_text = stdin_key
        .or_else(|| raw.supplied("openrouter-api-key").map(str::to_owned))
        .or_else(|| {
            env.get("OPENROUTER_API_KEY")
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        });
    let api_key = match key_text {
        Some(text) => {
            lock(console).mask(&text);
            Some(SecretString::try_new(text).map_err(|e| {
                ActionError::config(format!("the OpenRouter API key is not usable: {e}"))
            })?)
        }
        None => None,
    };

    let facts = github
        .load_event()
        .map(|event| EventFacts::from_event(&event))
        .unwrap_or_default();
    let base_dir = match &github.workspace {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()
            .map_err(|e| ActionError::io("cannot determine the working directory", e))?,
    };
    let config = Config::resolve(&raw, github, &facts, &base_dir, env)?;
    if api_key.is_none() && config.mock_scenario.is_none() {
        return Err(ActionError::config(
            "input `openrouter-api-key` is empty. Pass it from a secret, for example \
             `openrouter-api-key: ${{ secrets.OPENROUTER_API_KEY }}`. Workflows triggered by \
             pull requests from forks do not receive secrets.",
        ));
    }

    {
        let mut console = lock(console);
        for (level, note) in &config.notes {
            console.annotate(*level, "allen-action", note);
        }
        describe(&config, &mut console);
        console.flush();
    }

    let block = config
        .github_context
        .then(|| context_block(github, &facts))
        .flatten();
    let result = execute(
        &config,
        api_key,
        block.as_deref(),
        Arc::clone(console),
        github.debug,
    )
    .await?;
    Ok((config, result))
}

/// Runs the agent and reports the result to the job.
///
/// `env` is the process environment, `stdin` supplies the API key when
/// `api_key_stdin` is set, and `out` receives the job log. Returns the
/// process exit status.
pub async fn run_action(
    api_key_stdin: bool,
    overrides: &[(String, String)],
    env: &HashMap<String, String>,
    stdin: &mut dyn Read,
    out: Box<dyn Write + Send>,
) -> u8 {
    let github = GithubEnv::from_vars(env);
    let console = Arc::new(Mutex::new(Console::new(out, github.actions)));
    let session = Session {
        env,
        github: &github,
        console: &console,
    };

    let outcome = run_inner(&session, api_key_stdin, overrides, stdin).await;
    let mut console = lock(&console);
    let code = match outcome {
        Ok((config, result)) => {
            let succeeded = result.succeeded(&config);
            if let Some(path) = &github.output_file
                && let Err(error) = report::write_outputs(path, &report::outputs(&result, &config))
            {
                console.annotate(
                    Level::Error,
                    "allen-action",
                    &format!("cannot write step outputs to {}: {error}", path.display()),
                );
            }
            if config.summary
                && let Some(path) = &github.summary_file
                && let Err(error) =
                    report::write_summary(path, &report::summary_markdown(&result, &config))
            {
                console.annotate(
                    Level::Warning,
                    "allen-action",
                    &format!("cannot write the job summary: {error}"),
                );
            }
            if !github.actions {
                // Outside GitHub Actions nothing else carries the file paths.
                console.line(&format!("result file: {}", result.files.result.display()));
                console.line(&format!("events file: {}", result.files.events.display()));
            }
            let headline = report::headline(&result, &config);
            if succeeded {
                console.annotate(Level::Notice, "Allen agent", &headline);
                for caution in report::cautions(&result) {
                    console.annotate(Level::Warning, "Allen agent", &caution);
                }
                0
            } else {
                console.annotate(Level::Error, "Allen agent", &headline);
                for reason in report::failure_reasons(&result, &config) {
                    console.annotate(Level::Error, "Allen agent", &reason);
                }
                EXIT_RUN_FAILED
            }
        }
        Err(error) => {
            console.annotate(Level::Error, "allen-action", &error.to_string());
            if let Some(path) = &github.output_file {
                let _ = report::write_outputs(path, &[("success", "false".to_owned())]);
            }
            error.exit_code()
        }
    };
    console.finish();
    code
}

/// Dispatches a parsed command. Returns the process exit status.
pub async fn dispatch(command: Command) -> u8 {
    match command {
        Command::Help => {
            print!("{USAGE}");
            0
        }
        Command::Version => {
            println!("{}", version_text());
            0
        }
        Command::Inputs { json } => {
            println!("{}", inputs_listing(json).trim_end());
            0
        }
        Command::Run {
            api_key_stdin,
            overrides,
        } => {
            // First, so that a cancellation during set-up is not lost.
            listen_for_cancellation();
            let env: HashMap<String, String> = std::env::vars_os()
                .filter_map(|(key, value)| {
                    Some((key.into_string().ok()?, value.into_string().ok()?))
                })
                .collect();
            let mut stdin = std::io::stdin();
            run_action(
                api_key_stdin,
                &overrides,
                &env,
                &mut stdin,
                Box::new(std::io::stdout()),
            )
            .await
        }
    }
}

/// Parses `args` and runs the command. Returns the process exit status.
pub async fn main_from(args: impl IntoIterator<Item = String>) -> u8 {
    match parse_args(args) {
        Ok(command) => dispatch(command).await,
        Err(message) => {
            eprintln!("allen-action: {message}\n\n{USAGE}");
            EXIT_USAGE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_owned()).collect()
    }

    fn routing(inputs: &[(&str, &str)]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = RawInputs::default();
        raw.set("prompt", "p").unwrap();
        raw.set("model", "vendor/model").unwrap();
        for (name, value) in inputs {
            raw.set(name, value).unwrap();
        }
        let config = Config::resolve(
            &raw,
            &GithubEnv::default(),
            &EventFacts::default(),
            dir.path(),
            &HashMap::new(),
        )
        .unwrap();
        describe_routing(&config.model)
    }

    #[test]
    fn the_routing_line_uses_the_words_of_the_inputs() {
        assert_eq!(routing(&[]), "OpenRouter's defaults");
        // On its own the flag is never sent, so it is not claimed either.
        assert_eq!(
            routing(&[("allow-fallbacks", "false")]),
            "OpenRouter's defaults"
        );
        assert_eq!(routing(&[("provider-sort", "price")]), "sorted by price");
        assert_eq!(
            routing(&[
                ("provider-order", "anthropic, openai"),
                ("allow-fallbacks", "false")
            ]),
            "order anthropic > openai; no fallbacks"
        );
        assert_eq!(
            routing(&[("zero-data-retention", "true")]),
            "zero data retention"
        );
        // A region or an allowlist pins the provider, which rules fallbacks out.
        assert_eq!(
            routing(&[("residency", "eu")]),
            "EU providers only; no fallbacks"
        );
        assert_eq!(
            routing(&[("allowed-providers", "anthropic, amazon-bedrock")]),
            "only anthropic, amazon-bedrock; no fallbacks"
        );
        assert_eq!(
            routing(&[("residency", "us"), ("allowed-providers", "anthropic")]),
            "US providers only; only anthropic; no fallbacks"
        );
    }

    #[test]
    fn the_version_names_the_sources_only_when_the_build_recorded_them() {
        let text = version_text();
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some(concat!("allen-action ", env!("CARGO_PKG_VERSION")))
        );
        match SOURCE_DIGEST {
            Some(digest) => assert_eq!(lines.next(), Some(format!("source: {digest}").as_str())),
            None => assert_eq!(lines.next(), None),
        }
    }

    #[test]
    fn parses_commands_and_run_options() {
        assert_eq!(parse_args(args(&[])), Ok(Command::Help));
        assert_eq!(parse_args(args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse_args(args(&["--version"])), Ok(Command::Version));
        assert_eq!(
            parse_args(args(&["inputs", "--json"])),
            Ok(Command::Inputs { json: true })
        );
        assert_eq!(
            parse_args(args(&[
                "run",
                "--input",
                "prompt=a=b",
                "--api-key-stdin",
                "--input=max-turns=3"
            ])),
            Ok(Command::Run {
                api_key_stdin: true,
                overrides: vec![
                    ("prompt".to_owned(), "a=b".to_owned()),
                    ("max-turns".to_owned(), "3".to_owned())
                ],
            })
        );
        assert!(parse_args(args(&["run", "--input"])).is_err());
        assert!(parse_args(args(&["run", "--input", "novalue"])).is_err());
        assert!(parse_args(args(&["run", "--verbose"])).is_err());
        assert!(parse_args(args(&["inputs", "--yaml"])).is_err());
        assert!(parse_args(args(&["deploy"])).is_err());
    }

    #[test]
    fn inputs_listing_covers_every_input_in_both_formats() {
        let table = inputs_listing(false);
        assert_eq!(table.lines().count(), INPUTS.len());
        assert!(table.contains("max-turns"));
        assert!(table.contains("[default: 32]"));

        let json: serde_json::Value = serde_json::from_str(&inputs_listing(true)).unwrap();
        let items = json.as_array().unwrap();
        assert_eq!(items.len(), INPUTS.len());
        assert_eq!(items[0]["name"], "prompt");
        assert_eq!(items[0]["env"], "INPUT_PROMPT");
    }

    #[test]
    fn the_api_key_is_read_trimmed_and_bounded() {
        let mut input: &[u8] = b"  sk-or-v1-abc\n";
        assert_eq!(
            read_key_from(&mut input).unwrap().as_deref(),
            Some("sk-or-v1-abc")
        );
        let mut empty: &[u8] = b"\n";
        assert_eq!(read_key_from(&mut empty).unwrap(), None);
    }
}
