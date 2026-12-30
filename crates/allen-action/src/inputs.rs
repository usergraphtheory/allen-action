//! The inputs the runner understands, and how they are read.
//!
//! `action.yml` declares the same inputs for workflow authors and passes each
//! one to the runner as an `INPUT_<NAME>` environment variable. A test checks
//! that the two lists, their defaults and the environment mapping agree.

use crate::error::ActionError;
use std::collections::BTreeMap;

/// One input: its name in `action.yml` and its default value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputSpec {
    /// Name as written in a workflow, for example `max-turns`.
    pub name: &'static str,
    /// Default value. Empty means the input is unset by default.
    pub default: &'static str,
    /// One-line summary, shown by `allen-action inputs`.
    pub summary: &'static str,
}

const fn spec(name: &'static str, default: &'static str, summary: &'static str) -> InputSpec {
    InputSpec {
        name,
        default,
        summary,
    }
}

/// Every input the runner reads, in documentation order.
pub const INPUTS: &[InputSpec] = &[
    spec("prompt", "", "Task for the agent."),
    spec(
        "prompt-file",
        "",
        "File holding the task, used instead of or after `prompt`.",
    ),
    spec(
        "system-prompt",
        "",
        "Replaces the default system prompt preamble.",
    ),
    spec(
        "append-system-prompt",
        "",
        "Extra instructions appended to the system prompt.",
    ),
    spec(
        "working-directory",
        ".",
        "Directory the agent works in, relative to the workspace.",
    ),
    spec(
        "openrouter-api-key",
        "",
        "OpenRouter API key. Not needed with `mock-scenario`.",
    ),
    spec(
        "model",
        "",
        "OpenRouter model slug, for example `anthropic/claude-sonnet-5.5`.",
    ),
    spec(
        "openrouter-base-url",
        "https://openrouter.ai/api/v1",
        "Base URL of the OpenRouter-compatible API.",
    ),
    spec("provider-order", "", "Upstream providers to try, in order."),
    spec(
        "provider-sort",
        "",
        "Routing preference: `price`, `throughput` or `latency`.",
    ),
    spec(
        "allow-fallbacks",
        "true",
        "Let OpenRouter fall back to providers outside `provider-order`.",
    ),
    spec(
        "zero-data-retention",
        "false",
        "Route only to zero-data-retention endpoints.",
    ),
    spec(
        "residency",
        "global",
        "Require the answering provider to be in a region: `global`, `us` or `eu`.",
    ),
    spec(
        "allowed-providers",
        "",
        "Only these upstream providers may answer.",
    ),
    spec(
        "thinking",
        "off",
        "Reasoning effort: `off`, `minimal`, `low`, `medium`, `high` or `xhigh`.",
    ),
    spec("temperature", "", "Sampling temperature, 0 to 2."),
    spec(
        "max-output-tokens",
        "",
        "Output token limit for each model call.",
    ),
    spec(
        "retries",
        "true",
        "Retry rate limits and transient upstream errors.",
    ),
    spec(
        "tools",
        "read-only",
        "Workspace tools: `none`, `read-only` or `coding`.",
    ),
    spec("git-read", "false", "Add the read-only `git_read` tool."),
    spec(
        "github-read",
        "false",
        "Add the read-only `github_read` tool, which calls the `gh` CLI.",
    ),
    spec("web-fetch", "false", "Add the `web_fetch` tool."),
    spec("todo", "false", "Add the `todo` checklist tool."),
    spec(
        "shell-env",
        "",
        "Names of environment variables passed to the agent's shell.",
    ),
    spec(
        "line-numbers",
        "auto",
        "Prefix lines returned by `read` with numbers: `auto`, `true` or `false`.",
    ),
    spec(
        "approvals",
        "deny",
        "What happens to guarded actions: `deny`, `allow` or `fail`.",
    ),
    spec(
        "project-context",
        "auto",
        "Load AGENTS.md or CLAUDE.md into the system prompt: `auto`, `true` or `false`.",
    ),
    spec("skills-dir", "", "Directory of `SKILL.md` skills to offer."),
    spec(
        "github-context",
        "true",
        "Append repository and event identifiers to the prompt.",
    ),
    spec("max-turns", "32", "Model turns allowed."),
    spec("max-usd", "1.00", "Spend cap for the run, in US dollars."),
    spec(
        "max-total-tokens",
        "",
        "Token cap for the run, input plus output.",
    ),
    spec("timeout-minutes", "15", "Wall-clock limit for the run."),
    spec(
        "json-output",
        "false",
        "Require the final answer to be a JSON object.",
    ),
    spec(
        "json-required-keys",
        "",
        "Keys the final JSON object must have. Implies `json-output`.",
    ),
    spec(
        "allowed-stop-reasons",
        "completed,completed_after_final_turn,max_turns",
        "Stop reasons that count as success.",
    ),
    spec("summary", "true", "Write a job summary."),
    spec(
        "log-tool-output",
        "true",
        "Print tool output to the job log.",
    ),
    spec(
        "mock-scenario",
        "",
        "Scenario file to replay instead of calling OpenRouter.",
    ),
];

/// Inputs that `action.yml` handles itself, before the runner starts.
pub const ACTION_ONLY_INPUTS: &[&str] = &[
    "github-token",
    "binary-path",
    "release-base-url",
    "build-from-source",
];

/// Environment variable that carries `name`, for example `INPUT_MAX_TURNS`.
#[must_use]
pub fn env_name(name: &str) -> String {
    format!("INPUT_{}", name.to_ascii_uppercase().replace('-', "_"))
}

/// Looks up the declaration of `name`.
#[must_use]
pub fn find(name: &str) -> Option<&'static InputSpec> {
    INPUTS.iter().find(|spec| spec.name == name)
}

/// Input values as supplied by the caller, before defaults and validation.
///
/// Values are trimmed and empty values are dropped, because GitHub passes an
/// unset input as an empty string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawInputs {
    values: BTreeMap<&'static str, String>,
}

impl RawInputs {
    /// Collects `INPUT_*` variables from an environment listing.
    ///
    /// Variables that match no known input are ignored: other actions in the
    /// same job may have left their own `INPUT_*` variables behind.
    pub fn from_env(vars: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut inputs = Self::default();
        for (key, value) in vars {
            let Some(suffix) = key.strip_prefix("INPUT_") else {
                continue;
            };
            let name = suffix.to_ascii_lowercase().replace('_', "-");
            if let Some(spec) = find(&name) {
                inputs.insert(spec, &value);
            }
        }
        inputs
    }

    fn insert(&mut self, spec: &'static InputSpec, value: &str) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            self.values.remove(spec.name);
        } else {
            self.values.insert(spec.name, trimmed.to_owned());
        }
    }

    /// Sets one input by name, as `--input name=value` does.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] when `name` is not a known input.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), ActionError> {
        let spec = find(name).ok_or_else(|| {
            ActionError::config(format!(
                "unknown input `{name}`; run `allen-action inputs` for the list"
            ))
        })?;
        self.insert(spec, value);
        Ok(())
    }

    /// The supplied value of `name`, if any.
    #[must_use]
    pub fn supplied(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// The supplied value of `name`, or its default, or `None` when both are empty.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.supplied(name).or_else(|| {
            find(name)
                .map(|spec| spec.default)
                .filter(|default| !default.is_empty())
        })
    }

    /// Parses a `true`/`false` input.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] for any other value.
    pub fn flag(&self, name: &str) -> Result<bool, ActionError> {
        match self.get(name).map(str::to_ascii_lowercase).as_deref() {
            Some("true") => Ok(true),
            Some("false") | None => Ok(false),
            Some(other) => Err(ActionError::config(format!(
                "input `{name}` must be `true` or `false`, got `{other}`"
            ))),
        }
    }

    /// Parses an input that must be one of `choices`, ignoring ASCII case.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] when the value is not among `choices`
    /// or the input is unset and has no default.
    pub fn choice<T: Copy>(
        &self,
        name: &str,
        choices: &[(&'static str, T)],
    ) -> Result<T, ActionError> {
        let value = self.get(name).unwrap_or("").to_ascii_lowercase();
        choices
            .iter()
            .find(|(label, _)| *label == value)
            .map(|(_, parsed)| *parsed)
            .ok_or_else(|| {
                let labels: Vec<String> = choices
                    .iter()
                    .map(|(label, _)| format!("`{label}`"))
                    .collect();
                ActionError::config(format!(
                    "input `{name}` must be one of {}, got `{value}`",
                    labels.join(", ")
                ))
            })
    }

    /// Splits a list input on commas and line breaks, dropping empty items.
    #[must_use]
    pub fn list(&self, name: &str) -> Vec<String> {
        self.get(name)
            .map(|value| {
                value
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Parses a whole-number input within `min..=max`.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] when the value is not a whole number in range.
    pub fn integer(&self, name: &str, min: u64, max: u64) -> Result<Option<u64>, ActionError> {
        let Some(text) = self.get(name) else {
            return Ok(None);
        };
        // Accept digit grouping, which people write in large token limits.
        let digits: String = text.chars().filter(|c| *c != '_').collect();
        let parsed: u64 = digits.parse().map_err(|_| {
            ActionError::config(format!(
                "input `{name}` must be a whole number, got `{text}`"
            ))
        })?;
        if parsed < min || parsed > max {
            return Err(ActionError::config(format!(
                "input `{name}` must be between {min} and {max}, got {parsed}"
            )));
        }
        Ok(Some(parsed))
    }

    /// Parses a decimal input within `min..=max`.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError::Config`] when the value is not a finite number in range.
    pub fn decimal(&self, name: &str, min: f64, max: f64) -> Result<Option<f64>, ActionError> {
        let Some(text) = self.get(name) else {
            return Ok(None);
        };
        let parsed: f64 = text
            .trim_start_matches('$')
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .ok_or_else(|| {
                ActionError::config(format!("input `{name}` must be a number, got `{text}`"))
            })?;
        if parsed < min || parsed > max {
            return Err(ActionError::config(format!(
                "input `{name}` must be between {min} and {max}, got {parsed}"
            )));
        }
        Ok(Some(parsed))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> RawInputs {
        RawInputs::from_env(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
        )
    }

    #[test]
    fn input_names_are_unique_lowercase_and_map_to_distinct_variables() {
        let mut names: Vec<&str> = INPUTS.iter().map(|spec| spec.name).collect();
        names.extend(ACTION_ONLY_INPUTS);
        let mut variables: Vec<String> = names.iter().map(|name| env_name(name)).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        variables.sort_unstable();
        variables.dedup();
        assert_eq!(names.len(), total);
        assert_eq!(variables.len(), total);
        for name in names {
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{name}"
            );
        }
        assert_eq!(env_name("max-turns"), "INPUT_MAX_TURNS");
    }

    #[test]
    fn reads_both_variable_spellings_and_ignores_empty_and_foreign_values() {
        let inputs = env(&[
            ("INPUT_MAX_TURNS", " 12 "),
            ("INPUT_PROVIDER-ORDER", "anthropic"),
            ("INPUT_MODEL", "   "),
            ("INPUT_SOME_OTHER_ACTION", "x"),
            ("PATH", "/usr/bin"),
        ]);
        assert_eq!(inputs.supplied("max-turns"), Some("12"));
        assert_eq!(inputs.supplied("provider-order"), Some("anthropic"));
        assert_eq!(inputs.supplied("model"), None);
        assert_eq!(inputs.get("tools"), Some("read-only"));
        assert_eq!(inputs.get("prompt"), None);
    }

    #[test]
    fn set_rejects_unknown_names_and_clears_on_empty_values() {
        let mut inputs = RawInputs::default();
        inputs.set("model", "vendor/model").unwrap();
        assert_eq!(inputs.get("model"), Some("vendor/model"));
        inputs.set("model", "").unwrap();
        assert_eq!(inputs.get("model"), None);
        assert!(inputs.set("modle", "x").is_err());
    }

    #[test]
    fn typed_accessors_parse_and_reject() {
        let inputs = env(&[
            ("INPUT_GIT_READ", "TRUE"),
            ("INPUT_TODO", "yes"),
            ("INPUT_TOOLS", "Coding"),
            (
                "INPUT_PROVIDER_ORDER",
                "anthropic, google-vertex\n\n amazon-bedrock ,",
            ),
            ("INPUT_MAX_TURNS", "0"),
            ("INPUT_MAX_TOTAL_TOKENS", "2_000_000"),
            ("INPUT_MAX_USD", "$2.50"),
            ("INPUT_TEMPERATURE", "warm"),
        ]);
        assert!(inputs.flag("git-read").unwrap());
        assert!(!inputs.flag("web-fetch").unwrap());
        assert!(inputs.flag("todo").is_err());
        assert_eq!(
            inputs
                .choice("tools", &[("none", 0), ("read-only", 1), ("coding", 2)])
                .unwrap(),
            2
        );
        assert!(inputs.choice("tools", &[("none", 0)]).is_err());
        assert_eq!(
            inputs.list("provider-order"),
            ["anthropic", "google-vertex", "amazon-bedrock"]
        );
        assert!(inputs.list("allowed-providers").is_empty());
        assert!(inputs.integer("max-turns", 1, 500).is_err());
        assert_eq!(
            inputs.integer("max-total-tokens", 1, u64::MAX).unwrap(),
            Some(2_000_000)
        );
        assert_eq!(inputs.integer("max-output-tokens", 1, 10).unwrap(), None);
        assert_eq!(inputs.decimal("max-usd", 0.0, 100.0).unwrap(), Some(2.5));
        assert!(inputs.decimal("max-usd", 0.0, 1.0).is_err());
        assert!(inputs.decimal("temperature", 0.0, 2.0).is_err());
    }
}
