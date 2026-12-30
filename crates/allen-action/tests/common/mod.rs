//! A stand-in for a GitHub Actions runner.
//!
//! [`Job`] lays out what a runner gives a step: a workspace, the
//! `GITHUB_OUTPUT` and `GITHUB_STEP_SUMMARY` files, an event payload and the
//! `GITHUB_*` variables. It then runs the real `allen-action` binary in a
//! clean environment and collects what a later step could see.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, missing_docs)]

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const BINARY: &str = env!("CARGO_BIN_EXE_allen-action");
pub const HEAD_SHA: &str = "2222222222222222222222222222222222222222";
pub const BASE_SHA: &str = "1111111111111111111111111111111111111111";

pub struct Job {
    pub dir: tempfile::TempDir,
    pub workspace: PathBuf,
    env: BTreeMap<String, String>,
    args: Vec<String>,
    stdin: Option<String>,
}

impl Default for Job {
    fn default() -> Self {
        Self::new()
    }
}

impl Job {
    /// A job on a `push` event with a two-file workspace.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("README.md"),
            "# Demo project\n\nA tiny project used to test the agent.\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/main.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("temp")).unwrap();
        std::fs::write(root.join("event.json"), "{}").unwrap();

        let mut env = BTreeMap::new();
        let mut set = |name: &str, value: String| {
            env.insert(name.to_owned(), value);
        };
        set("PATH", std::env::var("PATH").unwrap());
        set("HOME", root.join("home").display().to_string());
        set("GITHUB_ACTIONS", "true".to_owned());
        set("GITHUB_WORKSPACE", workspace.display().to_string());
        set(
            "GITHUB_OUTPUT",
            root.join("output.txt").display().to_string(),
        );
        set(
            "GITHUB_STEP_SUMMARY",
            root.join("summary.md").display().to_string(),
        );
        set(
            "GITHUB_EVENT_PATH",
            root.join("event.json").display().to_string(),
        );
        set("GITHUB_EVENT_NAME", "push".to_owned());
        set("GITHUB_REPOSITORY", "octo/demo".to_owned());
        set("GITHUB_REF", "refs/heads/main".to_owned());
        set("GITHUB_SHA", HEAD_SHA.to_owned());
        set("RUNNER_TEMP", root.join("temp").display().to_string());
        std::fs::create_dir_all(root.join("home")).unwrap();

        Self {
            dir,
            workspace,
            env,
            args: vec!["run".to_owned()],
            stdin: None,
        }
        .input("prompt", "Summarise this repository.")
        .input("model", "vendor/model-1")
    }

    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    /// Sets an action input, as `with:` does in a workflow.
    pub fn input(mut self, name: &str, value: &str) -> Self {
        let variable = format!("INPUT_{}", name.to_ascii_uppercase().replace('-', "_"));
        self.env.insert(variable, value.to_owned());
        self
    }

    /// Sets an environment variable of the step.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.env.insert(name.to_owned(), value.to_owned());
        self
    }

    pub fn unset(mut self, name: &str) -> Self {
        self.env.remove(name);
        self
    }

    /// Adds a command line argument after `run`.
    pub fn arg(mut self, value: &str) -> Self {
        self.args.push(value.to_owned());
        self
    }

    /// Replays `yaml` with the built-in mock.
    pub fn scenario(self, yaml: &str) -> Self {
        let path = self.root().join("scenario.yml");
        std::fs::write(&path, yaml).unwrap();
        self.input("mock-scenario", &path.display().to_string())
    }

    /// Sets the triggering event.
    pub fn event(mut self, name: &str, payload: &Value) -> Self {
        std::fs::write(self.root().join("event.json"), payload.to_string()).unwrap();
        self.env
            .insert("GITHUB_EVENT_NAME".to_owned(), name.to_owned());
        self
    }

    /// Writes a file into the workspace.
    pub fn file(self, relative: &str, content: &str) -> Self {
        let path = self.workspace.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        self
    }

    /// Pipes the API key on standard input, as `action.yml` does.
    pub fn key_on_stdin(mut self, key: &str) -> Self {
        self.stdin = Some(key.to_owned());
        self.arg("--api-key-stdin")
    }

    /// Runs outside GitHub Actions: no workflow commands, no runner files.
    pub fn local(mut self) -> Self {
        for name in [
            "GITHUB_ACTIONS",
            "GITHUB_OUTPUT",
            "GITHUB_STEP_SUMMARY",
            "GITHUB_EVENT_PATH",
            "GITHUB_EVENT_NAME",
            "GITHUB_REPOSITORY",
            "GITHUB_REF",
            "GITHUB_SHA",
        ] {
            self.env.remove(name);
        }
        self
    }

    /// Turns the workspace into a git repository with one commit.
    pub fn git_init(self) -> Self {
        self.git(&["init", "-q", "-b", "main"])
            .git(&["add", "-A"])
            .git(&["commit", "-q", "-m", "Initial commit"])
    }

    pub fn git(self, args: &[&str]) -> Self {
        let status = Command::new("git")
            .current_dir(&self.workspace)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
        self
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(&self.args)
            .env_clear()
            .envs(&self.env)
            .current_dir(&self.workspace);
        command
    }

    pub fn run(self) -> Finished {
        let mut command = self.command();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            if let Some(text) = &self.stdin {
                stdin.write_all(text.as_bytes()).unwrap();
            }
        }
        let output = child.wait_with_output().unwrap();
        Finished::collect(
            self,
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

pub struct Finished {
    pub job: Job,
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub outputs: BTreeMap<String, String>,
    pub summary: String,
}

/// Parses a `GITHUB_OUTPUT` file written in the `name<<delimiter` form.
pub fn parse_outputs(text: &str) -> BTreeMap<String, String> {
    let mut outputs = BTreeMap::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some((name, delimiter)) = line.split_once("<<") else {
            if let Some((name, value)) = line.split_once('=') {
                outputs.insert(name.to_owned(), value.to_owned());
            }
            continue;
        };
        let mut value = Vec::new();
        for body in lines.by_ref() {
            if body == delimiter {
                break;
            }
            value.push(body);
        }
        outputs.insert(name.to_owned(), value.join("\n"));
    }
    outputs
}

impl Finished {
    fn collect(job: Job, status: i32, stdout: String, stderr: String) -> Self {
        let root = job.root();
        let outputs = std::fs::read_to_string(root.join("output.txt"))
            .map(|text| parse_outputs(&text))
            .unwrap_or_default();
        let summary = std::fs::read_to_string(root.join("summary.md")).unwrap_or_default();
        Self {
            job,
            status,
            stdout,
            stderr,
            outputs,
            summary,
        }
    }

    pub fn output(&self, name: &str) -> &str {
        self.outputs
            .get(name)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("no output `{name}`\n{}", self.describe()))
    }

    pub fn describe(&self) -> String {
        format!(
            "status: {}\n--- stdout\n{}\n--- stderr\n{}\n--- summary\n{}",
            self.status, self.stdout, self.stderr, self.summary
        )
    }

    #[track_caller]
    pub fn assert_success(&self) -> &Self {
        assert_eq!(self.status, 0, "{}", self.describe());
        assert_eq!(self.output("success"), "true", "{}", self.describe());
        self
    }

    #[track_caller]
    pub fn assert_failure(&self, status: i32) -> &Self {
        assert_eq!(self.status, status, "{}", self.describe());
        assert_eq!(self.output("success"), "false", "{}", self.describe());
        self
    }

    pub fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.output("events-file"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn trajectory(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.output("trajectory-file")).unwrap())
            .unwrap()
    }

    pub fn workspace_file(&self, relative: &str) -> Option<String> {
        std::fs::read_to_string(self.job.workspace.join(relative)).ok()
    }

    pub fn workspace_path(&self, relative: &str) -> PathBuf {
        self.job.workspace.join(relative)
    }

    /// The token the runner used for `::stop-commands::` in this run.
    pub fn stop_token(&self) -> Option<&str> {
        self.stdout
            .lines()
            .find_map(|line| line.strip_prefix("::stop-commands::"))
    }

    /// Log lines the runner would treat as workflow commands: those that
    /// start with `::` while command processing is not stopped.
    pub fn live_commands(&self) -> Vec<&str> {
        let mut stopped: Option<&str> = None;
        let mut commands = Vec::new();
        for line in self.stdout.lines() {
            match stopped {
                Some(token) => {
                    if line
                        .strip_prefix("::")
                        .and_then(|rest| rest.strip_suffix("::"))
                        == Some(token)
                    {
                        stopped = None;
                    }
                }
                None => {
                    if let Some(token) = line.strip_prefix("::stop-commands::") {
                        stopped = Some(token);
                    } else if line.starts_with("::") {
                        commands.push(line);
                    }
                }
            }
        }
        commands
    }
}

/// Writes an executable script and returns the directory that holds it.
pub fn fake_program(dir: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}
