//! Validated configuration for one run, built from the raw inputs.

use crate::console::Level;
use crate::error::ActionError;
use crate::github::{EventFacts, GithubEnv};
use crate::inputs::RawInputs;
use crate::outcome::StopKind;
use allen_agent::prelude::{MicroUsd, ProviderPolicy, ResidencyPolicy, Temperature, ThinkingLevel};
use allen_model::provider::{HttpUrl, ProviderSort, RestrictedRegion};
use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest prompt file the runner reads.
const MAX_PROMPT_FILE_BYTES: u64 = 1024 * 1024;
/// Model slug used when a mock scenario is replayed and `model` is unset.
pub const MOCK_MODEL: &str = "mock/scripted";
/// Environment variables that may never be handed to the agent's shell.
const FORBIDDEN_SHELL_ENV: &[&str] = &[
    "OPENROUTER_API_KEY",
    "ALLEN_ACTION_API_KEY",
    "INPUT_OPENROUTER_API_KEY",
];

/// Which workspace tools the agent gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPreset {
    /// No workspace tools.
    None,
    /// `read`, `ls`, `find` and `grep`.
    ReadOnly,
    /// The read-only tools plus `write`, `edit` and `bash`.
    Coding,
}

impl ToolPreset {
    /// The name used in the `tools` input.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ReadOnly => "read-only",
            Self::Coding => "coding",
        }
    }
}

/// What happens when Allen's guard flags a destructive command or a
/// sensitive write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicy {
    /// Refuse the action and let the agent carry on.
    Deny,
    /// Let the action run.
    Allow,
    /// Refuse the action, stop the run and fail the step.
    Fail,
}

/// Model, endpoint and routing settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelConfig {
    /// OpenRouter model slug, for example `anthropic/claude-sonnet-5.5`.
    pub slug: String,
    /// Base URL of the API.
    pub base_url: String,
    /// Routing, privacy and residency policy sent with every request.
    pub provider_policy: ProviderPolicy,
    /// Residency floor that the provider policy may narrow but not widen.
    pub residency: ResidencyPolicy,
    /// Reasoning effort.
    pub thinking: ThinkingLevel,
    /// Sampling temperature.
    pub temperature: Option<Temperature>,
    /// Output token limit per model call.
    pub max_output_tokens: Option<NonZeroU32>,
    /// Retry rate limits and transient upstream errors.
    pub retries: bool,
}

impl ModelConfig {
    /// Whether any input asks for a `provider` routing object in requests.
    ///
    /// Allen sends the object, and with it `allow_fallbacks`, only when one
    /// of these is set.
    #[must_use]
    pub fn has_routing(&self) -> bool {
        let policy = &self.provider_policy;
        policy.residency.is_enforced()
            || policy.zero_data_retention
            || !policy.provider_order.is_empty()
            || policy.provider_sort.is_some()
    }
}

/// Tool selection and tool behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolConfig {
    /// Workspace tool preset.
    pub preset: ToolPreset,
    /// Register `git_read`.
    pub git_read: bool,
    /// Register `github_read`.
    pub github_read: bool,
    /// Register `web_fetch`.
    pub web_fetch: bool,
    /// Register `todo`.
    pub todo: bool,
    /// Variables added to the environment of `bash` commands.
    pub shell_env: Vec<(String, String)>,
    /// Prefix lines returned by `read` with their numbers.
    pub line_numbers: bool,
    /// Policy for guarded actions.
    pub approvals: ApprovalPolicy,
}

/// Limits on one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Model turns allowed.
    pub max_turns: u32,
    /// Spend cap.
    pub max_spend: MicroUsd,
    /// Token cap, input plus output.
    pub max_total_tokens: Option<u64>,
    /// Wall-clock limit.
    pub timeout: Duration,
}

/// Everything the runner needs to know, apart from the API key.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The task, with any prompt file appended.
    pub prompt: String,
    /// Replacement for the default system prompt preamble.
    pub system_prompt: Option<String>,
    /// Extra system prompt section.
    pub append_system_prompt: Option<String>,
    /// Directory the agent works in.
    pub workspace: PathBuf,
    /// Model and routing settings.
    pub model: ModelConfig,
    /// Tool settings.
    pub tools: ToolConfig,
    /// Run limits.
    pub limits: Limits,
    /// Load `AGENTS.md` or `CLAUDE.md` into the system prompt.
    pub project_context: bool,
    /// Directory of skills to offer.
    pub skills_dir: Option<PathBuf>,
    /// Append the GitHub context block to the prompt.
    pub github_context: bool,
    /// Keys the final JSON object must have; `None` when JSON is not required.
    pub json_required_keys: Option<Vec<String>>,
    /// Stop reasons that count as success.
    pub allowed_stop_reasons: BTreeSet<StopKind>,
    /// Write the job summary.
    pub summary: bool,
    /// Print tool output to the log.
    pub log_tool_output: bool,
    /// Scenario to replay instead of calling the API.
    pub mock_scenario: Option<PathBuf>,
    /// Directory for the result, events and trajectory files.
    pub output_dir: PathBuf,
    /// Remarks about how the configuration was resolved, for the job log.
    pub notes: Vec<(Level, String)>,
}

fn is_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn resolve_path(base: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn read_prompt_file(path: &Path) -> Result<String, ActionError> {
    let metadata = std::fs::metadata(path).map_err(|e| {
        ActionError::config(format!("cannot read prompt-file {}: {e}", path.display()))
    })?;
    if !metadata.is_file() {
        return Err(ActionError::config(format!(
            "prompt-file {} is not a file",
            path.display()
        )));
    }
    if metadata.len() > MAX_PROMPT_FILE_BYTES {
        return Err(ActionError::config(format!(
            "prompt-file {} is larger than {} KiB",
            path.display(),
            MAX_PROMPT_FILE_BYTES / 1024
        )));
    }
    std::fs::read_to_string(path).map_err(|e| {
        ActionError::config(format!(
            "cannot read prompt-file {} as UTF-8 text: {e}",
            path.display()
        ))
    })
}

fn model_config(raw: &RawInputs, mock: bool) -> Result<ModelConfig, ActionError> {
    let slug = match raw.get("model") {
        Some(slug) => slug.to_owned(),
        None if mock => MOCK_MODEL.to_owned(),
        None => {
            return Err(ActionError::config(
                "input `model` is required, for example `anthropic/claude-sonnet-5.5`",
            ));
        }
    };
    if slug.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ActionError::config(format!(
            "input `model` must not contain spaces, got `{slug}`"
        )));
    }

    let base_url = raw
        .get("openrouter-base-url")
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let parsed = HttpUrl::try_new(base_url.clone()).map_err(|e| {
        ActionError::config(format!(
            "input `openrouter-base-url` is not a valid URL: {e}"
        ))
    })?;
    if !parsed.is_tls() && !is_loopback_host(&parsed.host()) {
        return Err(ActionError::config(format!(
            "input `openrouter-base-url` must use https unless it points at this machine, \
             got `{base_url}`: the API key would be sent unencrypted"
        )));
    }

    let region = raw.choice(
        "residency",
        &[
            ("global", None),
            ("us", Some(RestrictedRegion::Us)),
            ("eu", Some(RestrictedRegion::Eu)),
        ],
    )?;
    let allowed = raw.list("allowed-providers");
    let residency = region.map_or(ResidencyPolicy::Global, |region| {
        ResidencyPolicy::enforced(region, None)
    });
    let policy_residency = if allowed.is_empty() {
        residency.clone()
    } else {
        // With an allowlist the region no longer decides who may answer; it
        // only has to agree with the floor above, which checks the entries.
        ResidencyPolicy::enforced(region.unwrap_or(RestrictedRegion::Us), Some(allowed))
    };

    let provider_sort = match raw.get("provider-sort") {
        None => None,
        Some(_) => Some(raw.choice(
            "provider-sort",
            &[
                ("price", ProviderSort::Price),
                ("throughput", ProviderSort::Throughput),
                ("latency", ProviderSort::Latency),
            ],
        )?),
    };
    let provider_policy = ProviderPolicy {
        residency: policy_residency,
        zero_data_retention: raw.flag("zero-data-retention")?,
        allow_fallbacks: raw.flag("allow-fallbacks")?,
        provider_order: raw.list("provider-order"),
        provider_sort,
        ..ProviderPolicy::default()
    };

    let thinking = raw.choice(
        "thinking",
        &[
            ("off", ThinkingLevel::Off),
            ("minimal", ThinkingLevel::Minimal),
            ("low", ThinkingLevel::Low),
            ("medium", ThinkingLevel::Medium),
            ("high", ThinkingLevel::High),
            ("xhigh", ThinkingLevel::Xhigh),
        ],
    )?;
    #[allow(clippy::cast_possible_truncation)]
    let temperature = raw
        .decimal("temperature", 0.0, 2.0)?
        .map(|value| Temperature::try_new(value as f32))
        .transpose()
        .map_err(|e| ActionError::config(format!("input `temperature`: {e}")))?;
    let max_output_tokens = raw
        .integer("max-output-tokens", 1, u64::from(u32::MAX))?
        .and_then(|value| u32::try_from(value).ok())
        .and_then(NonZeroU32::new);

    Ok(ModelConfig {
        slug,
        base_url,
        provider_policy,
        residency,
        thinking,
        temperature,
        max_output_tokens,
        retries: raw.flag("retries")?,
    })
}

fn tool_config(
    raw: &RawInputs,
    process_env: &HashMap<String, String>,
    notes: &mut Vec<(Level, String)>,
) -> Result<ToolConfig, ActionError> {
    let preset = raw.choice(
        "tools",
        &[
            ("none", ToolPreset::None),
            ("read-only", ToolPreset::ReadOnly),
            ("coding", ToolPreset::Coding),
        ],
    )?;
    let line_numbers = raw.choice(
        "line-numbers",
        &[("auto", None), ("true", Some(true)), ("false", Some(false))],
    )?;
    let approvals = raw.choice(
        "approvals",
        &[
            ("deny", ApprovalPolicy::Deny),
            ("allow", ApprovalPolicy::Allow),
            ("fail", ApprovalPolicy::Fail),
        ],
    )?;

    let mut shell_env = Vec::new();
    for name in raw.list("shell-env") {
        if !is_env_name(&name) {
            return Err(ActionError::config(format!(
                "input `shell-env` takes variable names, got `{name}`"
            )));
        }
        if FORBIDDEN_SHELL_ENV.contains(&name.as_str()) {
            return Err(ActionError::config(format!(
                "input `shell-env` must not pass `{name}`: the agent's shell never gets the model API key"
            )));
        }
        match process_env.get(&name) {
            Some(value) => shell_env.push((name, value.clone())),
            None => notes.push((
                Level::Warning,
                format!("shell-env: `{name}` is not set in the step environment and was skipped"),
            )),
        }
    }
    if !shell_env.is_empty() && preset != ToolPreset::Coding {
        notes.push((
            Level::Warning,
            "shell-env has no effect unless `tools` is `coding`".to_owned(),
        ));
    }

    let github_read = raw.flag("github-read")?;
    let has_token = ["GH_TOKEN", "GITHUB_TOKEN"].iter().any(|name| {
        process_env
            .get(*name)
            .is_some_and(|value| !value.is_empty())
    });
    if github_read && !has_token {
        notes.push((
            Level::Warning,
            "github-read is on but no `github-token` was given; `gh` calls will fail unless the runner is already signed in".to_owned(),
        ));
    }

    Ok(ToolConfig {
        preset,
        git_read: raw.flag("git-read")?,
        github_read,
        web_fetch: raw.flag("web-fetch")?,
        todo: raw.flag("todo")?,
        shell_env,
        line_numbers: line_numbers.unwrap_or(preset == ToolPreset::ReadOnly),
        approvals,
    })
}

fn limits(raw: &RawInputs) -> Result<Limits, ActionError> {
    let max_turns = raw
        .integer("max-turns", 1, 500)?
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(32);
    let max_usd = raw.decimal("max-usd", 0.0001, 100_000.0)?.unwrap_or(1.0);
    let max_spend = MicroUsd::from_usd(max_usd)
        .map_err(|e| ActionError::config(format!("input `max-usd`: {e}")))?;
    let minutes = raw.integer("timeout-minutes", 1, 360)?.unwrap_or(15);
    Ok(Limits {
        max_turns,
        max_spend,
        max_total_tokens: raw.integer("max-total-tokens", 1, u64::MAX)?,
        timeout: Duration::from_secs(minutes * 60),
    })
}

impl Config {
    /// Validates `raw` against the job environment and resolves every default.
    ///
    /// `base_dir` anchors relative paths; `process_env` supplies the values
    /// of variables named in `shell-env`.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] describing the first invalid input.
    pub fn resolve(
        raw: &RawInputs,
        env: &GithubEnv,
        facts: &EventFacts,
        base_dir: &Path,
        process_env: &HashMap<String, String>,
    ) -> Result<Self, ActionError> {
        let mut notes = Vec::new();

        let working = resolve_path(base_dir, raw.get("working-directory").unwrap_or("."));
        let workspace = std::fs::canonicalize(&working)
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| {
                ActionError::config(format!(
                    "working-directory {} does not exist or is not a directory",
                    working.display()
                ))
            })?;

        let mut prompt = raw.get("prompt").unwrap_or_default().to_owned();
        if let Some(file) = raw.get("prompt-file") {
            let text = read_prompt_file(&resolve_path(base_dir, file))?;
            let text = text.trim();
            if !text.is_empty() {
                if !prompt.is_empty() {
                    prompt.push_str("\n\n");
                }
                prompt.push_str(text);
            }
        }
        if prompt.trim().is_empty() {
            return Err(ActionError::config(
                "give the agent a task with the `prompt` or `prompt-file` input",
            ));
        }

        let mock_scenario = match raw.get("mock-scenario") {
            Some(value) => {
                let path = resolve_path(base_dir, value);
                if !path.is_file() {
                    return Err(ActionError::config(format!(
                        "mock-scenario {} does not exist",
                        path.display()
                    )));
                }
                Some(path)
            }
            None => None,
        };

        let model = model_config(raw, mock_scenario.is_some())?;
        if !model.provider_policy.allow_fallbacks && !model.has_routing() {
            notes.push((
                Level::Warning,
                "allow-fallbacks: false has no effect on its own; it is only sent together with \
                 provider-order, provider-sort or zero-data-retention"
                    .to_owned(),
            ));
        }
        let tools = tool_config(raw, process_env, &mut notes)?;
        let limits = limits(raw)?;

        let project_context = match raw.choice(
            "project-context",
            &[("auto", None), ("true", Some(true)), ("false", Some(false))],
        )? {
            Some(explicit) => explicit,
            None => {
                if facts.from_fork {
                    notes.push((
                        Level::Notice,
                        "project-context is off: this run was triggered by a pull request from a fork, so AGENTS.md and workspace skills are not trusted".to_owned(),
                    ));
                }
                !facts.from_fork
            }
        };
        if facts.from_fork && tools.preset == ToolPreset::Coding {
            notes.push((
                Level::Warning,
                "`tools: coding` on a pull request from a fork lets the agent run commands in a checkout its author controls".to_owned(),
            ));
        }

        let skills_dir = match raw.get("skills-dir") {
            None => None,
            Some(value) => {
                let requested = resolve_path(base_dir, value);
                let resolved = std::fs::canonicalize(&requested)
                    .ok()
                    .filter(|path| path.is_dir())
                    .ok_or_else(|| {
                        ActionError::config(format!(
                            "skills-dir {} does not exist or is not a directory",
                            requested.display()
                        ))
                    })?;
                let checkout =
                    std::fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
                let in_checkout =
                    resolved.starts_with(&checkout) || resolved.starts_with(&workspace);
                if in_checkout && !project_context {
                    notes.push((
                        Level::Notice,
                        format!(
                            "skills-dir {} is inside the checkout and project-context is off, so its skills were not loaded",
                            resolved.display()
                        ),
                    ));
                    None
                } else {
                    Some(resolved)
                }
            }
        };

        let required_keys = raw.list("json-required-keys");
        let json_required_keys =
            (raw.flag("json-output")? || !required_keys.is_empty()).then_some(required_keys);

        let mut allowed_stop_reasons = BTreeSet::new();
        for name in raw.list("allowed-stop-reasons") {
            let kind = StopKind::parse(&name).ok_or_else(|| {
                let known: Vec<&str> = StopKind::ALL.iter().map(|kind| kind.as_str()).collect();
                ActionError::config(format!(
                    "input `allowed-stop-reasons`: unknown stop reason `{name}`; known reasons are {}",
                    known.join(", ")
                ))
            })?;
            allowed_stop_reasons.insert(kind);
        }
        if allowed_stop_reasons.is_empty() {
            return Err(ActionError::config(
                "input `allowed-stop-reasons` must name at least one stop reason",
            ));
        }

        let scratch = env.runner_temp.clone().unwrap_or_else(std::env::temp_dir);
        let output_dir = scratch
            .join("allen-action")
            .join(format!("run-{}", crate::console::random_hex(6)));

        Ok(Self {
            prompt,
            system_prompt: raw.get("system-prompt").map(str::to_owned),
            append_system_prompt: raw.get("append-system-prompt").map(str::to_owned),
            workspace,
            model,
            tools,
            limits,
            project_context,
            skills_dir,
            github_context: raw.flag("github-context")?,
            json_required_keys,
            allowed_stop_reasons,
            summary: raw.flag("summary")?,
            log_tool_output: raw.flag("log-tool-output")?,
            mock_scenario,
            output_dir,
            notes,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        raw: RawInputs,
        facts: EventFacts,
        process_env: HashMap<String, String>,
    }

    impl Fixture {
        fn new() -> Self {
            let mut raw = RawInputs::default();
            raw.set("prompt", "Summarise the repository").unwrap();
            raw.set("model", "anthropic/claude-sonnet-5.5").unwrap();
            Self {
                dir: tempfile::tempdir().unwrap(),
                raw,
                facts: EventFacts::default(),
                process_env: HashMap::new(),
            }
        }

        fn with(mut self, name: &str, value: &str) -> Self {
            self.raw.set(name, value).unwrap();
            self
        }

        fn resolve(&self) -> Result<Config, ActionError> {
            Config::resolve(
                &self.raw,
                &GithubEnv::default(),
                &self.facts,
                self.dir.path(),
                &self.process_env,
            )
        }

        fn error(&self) -> String {
            self.resolve().unwrap_err().to_string()
        }
    }

    #[test]
    fn switching_fallbacks_off_alone_is_called_out() {
        // Allen sends `allow_fallbacks` only inside a `provider` object, and
        // only builds that object when another routing input asks for one.
        let alone = Fixture::new().with("allow-fallbacks", "false");
        let config = alone.resolve().unwrap();
        assert!(!config.model.has_routing());
        assert_eq!(config.notes.len(), 1);
        assert_eq!(config.notes[0].0, Level::Warning);
        assert!(
            config.notes[0]
                .1
                .contains("allow-fallbacks: false has no effect")
        );

        for (name, value) in [
            ("provider-order", "anthropic"),
            ("provider-sort", "price"),
            ("zero-data-retention", "true"),
            ("residency", "eu"),
            ("allowed-providers", "anthropic"),
        ] {
            let config = Fixture::new()
                .with("allow-fallbacks", "false")
                .with(name, value)
                .resolve()
                .unwrap();
            assert!(config.model.has_routing(), "{name}");
            assert!(config.notes.is_empty(), "{name}");
        }
        assert!(!Fixture::new().resolve().unwrap().model.has_routing());
    }

    #[test]
    fn defaults_are_conservative() {
        let fixture = Fixture::new();
        let config = fixture.resolve().unwrap();
        assert_eq!(config.prompt, "Summarise the repository");
        assert_eq!(
            config.workspace,
            std::fs::canonicalize(fixture.dir.path()).unwrap()
        );
        assert_eq!(config.model.slug, "anthropic/claude-sonnet-5.5");
        assert_eq!(config.model.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(config.model.residency, ResidencyPolicy::Global);
        assert!(config.model.provider_policy.allow_fallbacks);
        assert!(!config.model.provider_policy.zero_data_retention);
        assert!(config.model.provider_policy.provider_order.is_empty());
        assert_eq!(config.model.thinking, ThinkingLevel::Off);
        assert!(config.model.retries);
        assert_eq!(config.tools.preset, ToolPreset::ReadOnly);
        assert!(config.tools.line_numbers);
        assert!(!config.tools.git_read && !config.tools.github_read && !config.tools.web_fetch);
        assert_eq!(config.tools.approvals, ApprovalPolicy::Deny);
        assert_eq!(config.limits.max_turns, 32);
        assert_eq!(config.limits.max_spend.as_micros(), 1_000_000);
        assert_eq!(config.limits.timeout, Duration::from_secs(900));
        assert!(config.project_context);
        assert!(config.github_context && config.summary && config.log_tool_output);
        assert_eq!(config.json_required_keys, None);
        assert_eq!(
            config.allowed_stop_reasons,
            BTreeSet::from([
                StopKind::Completed,
                StopKind::CompletedAfterFinalTurn,
                StopKind::MaxTurns
            ])
        );
        assert!(config.notes.is_empty());
        assert!(config.output_dir.to_string_lossy().contains("allen-action"));
    }

    #[test]
    fn prompt_file_is_appended_and_a_task_is_required() {
        let fixture = Fixture::new().with("prompt-file", "task.md");
        std::fs::write(fixture.dir.path().join("task.md"), "\nReview the diff.\n\n").unwrap();
        assert_eq!(
            fixture.resolve().unwrap().prompt,
            "Summarise the repository\n\nReview the diff."
        );

        let only_file = Fixture::new()
            .with("prompt", "")
            .with("prompt-file", "task.md");
        std::fs::write(only_file.dir.path().join("task.md"), "From the file").unwrap();
        assert_eq!(only_file.resolve().unwrap().prompt, "From the file");

        assert!(
            Fixture::new()
                .with("prompt", "")
                .error()
                .contains("`prompt`")
        );
        assert!(
            Fixture::new()
                .with("prompt-file", "missing.md")
                .error()
                .contains("cannot read prompt-file")
        );
        let empty = Fixture::new()
            .with("prompt", "")
            .with("prompt-file", "empty.md");
        std::fs::write(empty.dir.path().join("empty.md"), "  \n").unwrap();
        assert!(empty.error().contains("give the agent a task"));
    }

    #[test]
    fn model_is_required_unless_a_scenario_is_replayed() {
        assert!(
            Fixture::new()
                .with("model", "")
                .error()
                .contains("`model` is required")
        );
        assert!(
            Fixture::new()
                .with("model", "vendor/with space")
                .error()
                .contains("must not contain spaces")
        );

        let mocked = Fixture::new()
            .with("model", "")
            .with("mock-scenario", "s.yml");
        std::fs::write(mocked.dir.path().join("s.yml"), "turns: [{ text: hi }]").unwrap();
        let config = mocked.resolve().unwrap();
        assert_eq!(config.model.slug, MOCK_MODEL);
        assert_eq!(config.mock_scenario, Some(mocked.dir.path().join("s.yml")));
        assert!(
            Fixture::new()
                .with("mock-scenario", "absent.yml")
                .error()
                .contains("does not exist")
        );
    }

    #[test]
    fn plain_http_is_refused_except_for_this_machine() {
        for local in [
            "http://127.0.0.1:8080/api/v1/",
            "http://localhost:1234/api/v1",
            "http://[::1]:9000/v1",
        ] {
            let config = Fixture::new()
                .with("openrouter-base-url", local)
                .resolve()
                .unwrap();
            assert!(!config.model.base_url.ends_with('/'));
        }
        assert!(
            Fixture::new()
                .with("openrouter-base-url", "http://gateway.internal/v1")
                .error()
                .contains("must use https")
        );
        assert!(
            Fixture::new()
                .with("openrouter-base-url", "ftp://example.com")
                .error()
                .contains("not a valid URL")
        );
        assert!(
            Fixture::new()
                .with("openrouter-base-url", "https://gateway.example.com/v1")
                .resolve()
                .is_ok()
        );
    }

    #[test]
    fn routing_inputs_build_the_provider_policy() {
        let config = Fixture::new()
            .with("provider-order", "anthropic, amazon-bedrock")
            .with("provider-sort", "Throughput")
            .with("allow-fallbacks", "false")
            .with("zero-data-retention", "true")
            .with("residency", "us")
            .with("thinking", "high")
            .with("temperature", "0.2")
            .with("max-output-tokens", "4096")
            .with("retries", "false")
            .resolve()
            .unwrap();
        let policy = &config.model.provider_policy;
        assert_eq!(policy.provider_order, ["anthropic", "amazon-bedrock"]);
        assert_eq!(policy.provider_sort, Some(ProviderSort::Throughput));
        assert!(!policy.allow_fallbacks);
        assert!(policy.zero_data_retention);
        assert_eq!(policy.residency, ResidencyPolicy::us());
        assert_eq!(config.model.residency, ResidencyPolicy::us());
        assert_eq!(config.model.thinking, ThinkingLevel::High);
        assert!((config.model.temperature.unwrap().get() - 0.2).abs() < 1e-6);
        assert_eq!(config.model.max_output_tokens.unwrap().get(), 4096);
        assert!(!config.model.retries);

        let allowlisted = Fixture::new()
            .with("allowed-providers", "anthropic\ngoogle-vertex")
            .resolve()
            .unwrap();
        assert_eq!(allowlisted.model.residency, ResidencyPolicy::Global);
        assert_eq!(
            allowlisted.model.provider_policy.residency.allowlist(),
            Some(&["anthropic".to_owned(), "google-vertex".to_owned()][..])
        );

        let eu = Fixture::new()
            .with("residency", "eu")
            .with("allowed-providers", "mistral")
            .resolve()
            .unwrap();
        assert_eq!(eu.model.residency, ResidencyPolicy::eu());
        assert_eq!(
            eu.model.provider_policy.residency,
            ResidencyPolicy::enforced(RestrictedRegion::Eu, Some(vec!["mistral".to_owned()]))
        );

        assert!(
            Fixture::new()
                .with("residency", "mars")
                .error()
                .contains("`residency`")
        );
        assert!(
            Fixture::new()
                .with("provider-sort", "luck")
                .error()
                .contains("`provider-sort`")
        );
        assert!(
            Fixture::new()
                .with("thinking", "max")
                .error()
                .contains("`thinking`")
        );
        assert!(
            Fixture::new()
                .with("temperature", "2.5")
                .error()
                .contains("`temperature`")
        );
        assert!(
            Fixture::new()
                .with("retries", "twice")
                .error()
                .contains("`retries`")
        );
    }

    #[test]
    fn tool_inputs_resolve_presets_line_numbers_and_approvals() {
        let coding = Fixture::new()
            .with("tools", "coding")
            .with("git-read", "true")
            .with("web-fetch", "true")
            .with("todo", "true")
            .with("approvals", "fail")
            .resolve()
            .unwrap();
        assert_eq!(coding.tools.preset, ToolPreset::Coding);
        assert!(
            !coding.tools.line_numbers,
            "line numbers confuse exact-match edits"
        );
        assert!(coding.tools.git_read && coding.tools.web_fetch && coding.tools.todo);
        assert_eq!(coding.tools.approvals, ApprovalPolicy::Fail);

        let forced = Fixture::new()
            .with("tools", "coding")
            .with("line-numbers", "true")
            .resolve()
            .unwrap();
        assert!(forced.tools.line_numbers);
        let none = Fixture::new().with("tools", "none").resolve().unwrap();
        assert!(!none.tools.line_numbers);

        assert!(
            Fixture::new()
                .with("tools", "everything")
                .error()
                .contains("`tools`")
        );
        assert!(
            Fixture::new()
                .with("approvals", "ask")
                .error()
                .contains("`approvals`")
        );
    }

    #[test]
    fn shell_env_passes_named_variables_and_never_the_api_key() {
        let mut fixture = Fixture::new()
            .with("tools", "coding")
            .with("shell-env", "CI, CARGO_TERM_COLOR\nNOT_SET");
        fixture
            .process_env
            .insert("CI".to_owned(), "true".to_owned());
        fixture
            .process_env
            .insert("CARGO_TERM_COLOR".to_owned(), "never".to_owned());
        fixture
            .process_env
            .insert("UNLISTED_SECRET".to_owned(), "hidden".to_owned());
        let config = fixture.resolve().unwrap();
        assert_eq!(
            config.tools.shell_env,
            [
                ("CI".to_owned(), "true".to_owned()),
                ("CARGO_TERM_COLOR".to_owned(), "never".to_owned())
            ]
        );
        assert_eq!(config.notes.len(), 1);
        assert!(config.notes[0].1.contains("`NOT_SET` is not set"));

        assert!(
            Fixture::new()
                .with("shell-env", "OPENROUTER_API_KEY")
                .error()
                .contains("never gets the model API key")
        );
        assert!(
            Fixture::new()
                .with("shell-env", "BAD-NAME")
                .error()
                .contains("takes variable names")
        );

        let mut unused = Fixture::new().with("shell-env", "CI");
        unused
            .process_env
            .insert("CI".to_owned(), "true".to_owned());
        let notes = unused.resolve().unwrap().notes;
        assert!(notes.iter().any(|(_, text)| text.contains("no effect")));
    }

    #[test]
    fn github_read_warns_when_no_token_is_present() {
        let without = Fixture::new()
            .with("github-read", "true")
            .resolve()
            .unwrap();
        assert!(without.tools.github_read);
        assert!(
            without
                .notes
                .iter()
                .any(|(_, text)| text.contains("github-token"))
        );

        let mut with = Fixture::new().with("github-read", "true");
        with.process_env
            .insert("GH_TOKEN".to_owned(), "ghs_x".to_owned());
        assert!(with.resolve().unwrap().notes.is_empty());
    }

    #[test]
    fn fork_pull_requests_turn_project_context_and_workspace_skills_off() {
        let mut fork = Fixture::new().with("skills-dir", "skills");
        std::fs::create_dir(fork.dir.path().join("skills")).unwrap();
        fork.facts.from_fork = true;
        let config = fork.resolve().unwrap();
        assert!(!config.project_context);
        assert_eq!(config.skills_dir, None);
        assert_eq!(config.notes.len(), 2);

        let mut overridden = Fixture::new()
            .with("skills-dir", "skills")
            .with("project-context", "true")
            .with("tools", "coding");
        std::fs::create_dir(overridden.dir.path().join("skills")).unwrap();
        overridden.facts.from_fork = true;
        let config = overridden.resolve().unwrap();
        assert!(config.project_context);
        assert!(config.skills_dir.is_some());
        assert!(
            config
                .notes
                .iter()
                .any(|(level, text)| *level == Level::Warning && text.contains("fork"))
        );

        // Skills kept outside the checkout are the workflow author's own.
        let outside = tempfile::tempdir().unwrap();
        let mut external = Fixture::new().with("skills-dir", &outside.path().to_string_lossy());
        external.facts.from_fork = true;
        assert!(external.resolve().unwrap().skills_dir.is_some());

        let trusted = Fixture::new()
            .with("project-context", "false")
            .resolve()
            .unwrap();
        assert!(!trusted.project_context);
        assert!(
            Fixture::new()
                .with("skills-dir", "absent")
                .error()
                .contains("skills-dir")
        );
    }

    #[test]
    fn limits_and_output_inputs_are_validated() {
        let config = Fixture::new()
            .with("max-turns", "5")
            .with("max-usd", "0.25")
            .with("max-total-tokens", "500_000")
            .with("timeout-minutes", "2")
            .with("json-required-keys", "verdict, comments")
            .with("allowed-stop-reasons", "completed, max-turns")
            .with("summary", "false")
            .with("working-directory", "sub")
            .resolve();
        assert!(
            config
                .unwrap_err()
                .to_string()
                .contains("working-directory")
        );

        let fixture = Fixture::new()
            .with("max-turns", "5")
            .with("max-usd", "0.25")
            .with("max-total-tokens", "500_000")
            .with("timeout-minutes", "2")
            .with("json-required-keys", "verdict, comments")
            .with("allowed-stop-reasons", "completed, max-turns")
            .with("summary", "false")
            .with("working-directory", "sub");
        std::fs::create_dir(fixture.dir.path().join("sub")).unwrap();
        let config = fixture.resolve().unwrap();
        assert!(config.workspace.ends_with("sub"));
        assert_eq!(config.limits.max_turns, 5);
        assert_eq!(config.limits.max_spend.as_micros(), 250_000);
        assert_eq!(config.limits.max_total_tokens, Some(500_000));
        assert_eq!(config.limits.timeout, Duration::from_secs(120));
        assert_eq!(
            config.json_required_keys,
            Some(vec!["verdict".to_owned(), "comments".to_owned()])
        );
        assert_eq!(
            config.allowed_stop_reasons,
            BTreeSet::from([StopKind::Completed, StopKind::MaxTurns])
        );
        assert!(!config.summary);

        let json_only = Fixture::new()
            .with("json-output", "true")
            .resolve()
            .unwrap();
        assert_eq!(json_only.json_required_keys, Some(Vec::new()));

        assert!(
            Fixture::new()
                .with("max-turns", "0")
                .error()
                .contains("`max-turns`")
        );
        assert!(
            Fixture::new()
                .with("max-usd", "0")
                .error()
                .contains("`max-usd`")
        );
        assert!(
            Fixture::new()
                .with("timeout-minutes", "361")
                .error()
                .contains("`timeout-minutes`")
        );
        assert!(
            Fixture::new()
                .with("allowed-stop-reasons", "completed,finished")
                .error()
                .contains("unknown stop reason `finished`")
        );
    }
}
