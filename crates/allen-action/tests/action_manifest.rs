//! Keeps `action.yml`, the runner's input table, the examples and the
//! reference documentation in step with each other.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use allen_action::inputs::{ACTION_ONLY_INPUTS, INPUTS, env_name};
use allen_action::outcome::StopKind;
use allen_action::report::OUTPUTS;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use yaml_rust2::{Yaml, YamlLoader};

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn load_yaml(path: &Path) -> Yaml {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut documents =
        YamlLoader::load_from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(documents.len(), 1, "{}", path.display());
    documents.remove(0)
}

fn action() -> Yaml {
    load_yaml(&repository().join("action.yml"))
}

fn entries(node: &Yaml) -> BTreeMap<String, Yaml> {
    node.as_hash()
        .expect("a mapping")
        .iter()
        .map(|(key, value)| (key.as_str().expect("string key").to_owned(), value.clone()))
        .collect()
}

fn text(node: &Yaml) -> String {
    match node {
        Yaml::String(s) => s.clone(),
        Yaml::Integer(i) => i.to_string(),
        Yaml::Real(r) => r.clone(),
        Yaml::Boolean(b) => b.to_string(),
        other => panic!("not a scalar: {other:?}"),
    }
}

#[test]
fn every_runner_input_is_declared_with_the_same_default() {
    let declared = entries(&action()["inputs"]);
    for spec in INPUTS {
        let input = declared
            .get(spec.name)
            .unwrap_or_else(|| panic!("action.yml does not declare `{}`", spec.name));
        assert_eq!(
            text(&input["default"]),
            spec.default,
            "default of `{}`",
            spec.name
        );
    }
    for name in declared.keys() {
        assert!(
            INPUTS.iter().any(|spec| spec.name == name)
                || ACTION_ONLY_INPUTS.contains(&name.as_str()),
            "action.yml declares `{name}`, which the runner does not know"
        );
    }
    assert_eq!(declared.len(), INPUTS.len() + ACTION_ONLY_INPUTS.len());
}

#[test]
fn every_input_is_optional_documented_and_has_a_string_default() {
    for (name, input) in entries(&action()["inputs"]) {
        let description = text(&input["description"]);
        assert!(description.len() > 20, "`{name}` needs a description");
        assert!(
            description.ends_with('.'),
            "`{name}`: end the description with a full stop"
        );
        // Conditional requirements (a key unless a scenario is replayed) are
        // checked by the runner, which can explain them.
        assert_eq!(input["required"], Yaml::Boolean(false), "`{name}`");
        assert!(
            matches!(input["default"], Yaml::String(_)),
            "`{name}`: quote the default so YAML keeps it a string"
        );
    }
}

#[test]
fn the_run_step_passes_every_input_through_its_environment() {
    let action = action();
    assert_eq!(action["runs"]["using"].as_str(), Some("composite"));
    let steps = action["runs"]["steps"].as_vec().unwrap();
    assert_eq!(steps.len(), 2);
    for step in steps {
        assert_eq!(step["shell"].as_str(), Some("bash"));
    }

    let install = entries(&steps[0]["env"]);
    assert_eq!(steps[0]["id"].as_str(), Some("install"));
    assert_eq!(
        install.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "INPUT_BINARY_PATH",
            "INPUT_BUILD_FROM_SOURCE",
            "INPUT_RELEASE_BASE_URL"
        ]
    );
    for (variable, value) in &install {
        let name = variable
            .strip_prefix("INPUT_")
            .unwrap()
            .to_ascii_lowercase()
            .replace('_', "-");
        assert_eq!(text(value), format!("${{{{ inputs.{name} }}}}"));
    }

    assert_eq!(steps[1]["id"].as_str(), Some("run"));
    let mut run = entries(&steps[1]["env"]);
    assert_eq!(
        text(&run.remove("ALLEN_ACTION_BINARY").unwrap()),
        "${{ steps.install.outputs.binary }}"
    );
    // Secrets travel under their own names so run.sh can strip them from the
    // environment before the runner starts.
    assert_eq!(
        text(&run.remove("ALLEN_ACTION_API_KEY").unwrap()),
        "${{ inputs.openrouter-api-key }}"
    );
    assert_eq!(
        text(&run.remove("ALLEN_ACTION_GITHUB_TOKEN").unwrap()),
        "${{ inputs.github-token }}"
    );
    assert!(!run.contains_key("INPUT_OPENROUTER_API_KEY"));

    let expected: BTreeMap<String, String> = INPUTS
        .iter()
        .filter(|spec| spec.name != "openrouter-api-key")
        .map(|spec| {
            (
                env_name(spec.name),
                format!("${{{{ inputs.{} }}}}", spec.name),
            )
        })
        .collect();
    let actual: BTreeMap<String, String> = run
        .iter()
        .map(|(variable, value)| (variable.clone(), text(value)))
        .collect();
    assert_eq!(actual, expected);

    let run_script = text(&steps[1]["run"]);
    assert!(
        run_script.starts_with("exec "),
        "the run step must exec so a cancelled job interrupts the runner"
    );
}

#[test]
fn every_output_is_declared_and_wired_to_the_run_step() {
    let mut declared = entries(&action()["outputs"]);
    let version = declared.remove("version").unwrap();
    assert_eq!(
        text(&version["value"]),
        "${{ steps.install.outputs.version }}"
    );
    assert_eq!(
        declared
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        OUTPUTS.iter().map(|name| (*name).to_owned()).collect()
    );
    for (name, output) in declared {
        assert_eq!(
            text(&output["value"]),
            format!("${{{{ steps.run.outputs.{name} }}}}")
        );
        assert!(text(&output["description"]).len() > 10, "`{name}`");
    }
}

#[test]
fn the_stop_reasons_named_in_action_yml_are_the_real_ones() {
    let declared = entries(&action()["inputs"]);
    let description = text(&declared["allowed-stop-reasons"]["description"]);
    for kind in StopKind::ALL {
        assert!(description.contains(kind.as_str()), "{kind}");
    }
    for name in text(&declared["allowed-stop-reasons"]["default"]).split(',') {
        assert!(StopKind::parse(name).is_some(), "{name}");
    }
}

#[test]
fn the_action_metadata_fits_the_marketplace_rules() {
    let action = action();
    let name = action["name"].as_str().unwrap();
    let description = action["description"].as_str().unwrap();
    assert!(!name.is_empty());
    assert!(description.len() <= 125, "{} characters", description.len());
    assert!(action["branding"]["icon"].as_str().is_some());
    assert!(action["branding"]["color"].as_str().is_some());
}

#[test]
fn the_install_script_reads_the_version_cargo_reports() {
    let manifest = std::fs::read_to_string(repository().join("Cargo.toml")).unwrap();
    let needle = format!("version = \"{}\"", env!("CARGO_PKG_VERSION"));
    let section = manifest.split("[workspace.package]").nth(1).unwrap();
    let section = section.split("\n[").next().unwrap();
    assert!(section.contains(&needle), "{needle}");
}

fn yaml_files(relative: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(repository().join(relative))
        .unwrap_or_else(|e| panic!("{relative}: {e}"))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "yml"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "{relative} has no workflows");
    files
}

/// The identifier that follows `prefix` at each place it occurs in `text`.
fn names_after<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    text.match_indices(prefix)
        .map(|(start, _)| {
            let rest = &text[start + prefix.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                .unwrap_or(rest.len());
            &rest[..end]
        })
        .collect()
}

#[test]
fn workflows_and_examples_use_only_inputs_and_outputs_that_exist() {
    let declared = entries(&action()["inputs"]);
    let mut steps_checked = 0;
    for directory in ["examples", "tests/act/workflows", ".github/workflows"] {
        for file in yaml_files(directory) {
            let text = std::fs::read_to_string(&file).unwrap();
            let workflow = load_yaml(&file);
            for (job, definition) in entries(&workflow["jobs"]) {
                let Some(steps) = definition["steps"].as_vec() else {
                    continue;
                };
                for step in steps {
                    let uses = step["uses"].as_str().unwrap_or_default();
                    if uses != "./" && !uses.starts_with("usergraphtheory/allen-action@") {
                        continue;
                    }
                    steps_checked += 1;
                    let place = format!("{} (job {job})", file.display());
                    // The major version tag is the one the release workflow moves.
                    if let Some(version) = uses.strip_prefix("usergraphtheory/allen-action@") {
                        assert_eq!(
                            version,
                            concat!("v", env!("CARGO_PKG_VERSION_MAJOR")),
                            "{place} uses the action at another major version"
                        );
                    }
                    for name in entries(&step["with"]).keys() {
                        assert!(
                            declared.contains_key(name),
                            "{place} sets `{name}`, which is not an input"
                        );
                    }
                    let Some(id) = step["id"].as_str() else {
                        continue;
                    };
                    for name in names_after(&text, &format!("steps.{id}.outputs.")) {
                        assert!(
                            name == "version" || OUTPUTS.contains(&name),
                            "{place} reads output `{name}`, which does not exist"
                        );
                    }
                }
            }
        }
    }
    assert!(
        steps_checked >= 10,
        "only {steps_checked} uses of the action were found"
    );
}

/// The words jq reserves. jq 1.6 refuses a variable named after one of them,
/// as in `. as $label`; jq 1.7 accepts it.
const JQ_KEYWORDS: [&str; 17] = [
    "and", "as", "catch", "def", "elif", "else", "end", "foreach", "if", "import", "include",
    "label", "module", "or", "reduce", "then", "try",
];

/// The programs given to jq in a shell script: for each line that runs `jq`,
/// its first single-quoted argument, which may end on a later line.
fn jq_programs(script: &str) -> Vec<&str> {
    let mut programs = Vec::new();
    let mut line_start = 0;
    for line in script.split_inclusive('\n') {
        let command = line.match_indices("jq ").map(|(at, _)| at).find(|&at| {
            !line[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        if let Some(at) = command
            && let Some(quote) = line[at..].find('\'')
        {
            let start = line_start + at + quote + 1;
            if let Some(length) = script[start..].find('\'') {
                programs.push(&script[start..start + length]);
            }
        }
        line_start += line.len();
    }
    programs
}

/// The variables in a script's jq programs that are named after a jq keyword.
fn jq_keyword_variables(script: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for program in jq_programs(script) {
        for (at, _) in program.match_indices('$') {
            let rest = &program[at + 1..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            if JQ_KEYWORDS.contains(&&rest[..end]) {
                found.push(&rest[..end]);
            }
        }
    }
    found
}

#[test]
fn jq_programs_name_no_variable_after_a_keyword() {
    // The issue-triage example once read like this. It passed where jq was
    // 1.7 and failed in the runner image that CI uses, whose jq refused it.
    let refused = "labels=\"$(jq --raw-output --argjson allowed \"$allowed\" '\n  \
                   [.labels[]? | select(. as $label | $allowed | index($label))]\n  \
                   | unique' <<<\"$TRIAGE\")\"\nif [ -n \"$labels\" ]; then echo \"$if\"; fi\n";
    assert_eq!(jq_keyword_variables(refused), ["label", "label"]);

    let root = repository();
    let mut files = vec![root.join("action.yml")];
    for directory in ["examples", "tests/act/workflows", ".github/workflows"] {
        files.extend(yaml_files(directory));
    }
    for directory in ["scripts", "tests/act"] {
        for entry in std::fs::read_dir(root.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() && path.extension().is_none_or(|ext| ext == "sh") {
                files.push(path);
            }
        }
    }
    let mut programs = 0;
    for file in files {
        let script = std::fs::read_to_string(&file).unwrap();
        programs += jq_programs(&script).len();
        let refused = jq_keyword_variables(&script);
        assert!(
            refused.is_empty(),
            "{}: a jq program names a variable after a jq keyword ({}), which jq 1.6 refuses",
            file.display(),
            refused.join(", ")
        );
    }
    assert!(programs >= 3, "only {programs} jq programs were found");
}

#[test]
fn the_readme_names_every_input_output_and_stop_reason() {
    let readme = std::fs::read_to_string(repository().join("README.md")).unwrap();
    let declared = entries(&action()["inputs"]);
    for name in declared.keys() {
        assert!(readme.contains(&format!("`{name}`")), "input `{name}`");
    }
    for name in entries(&action()["outputs"]).keys() {
        assert!(readme.contains(&format!("`{name}`")), "output `{name}`");
    }
    for kind in StopKind::ALL {
        assert!(
            readme.contains(&format!("`{kind}`")),
            "stop reason `{kind}`"
        );
    }
    // The reference tables give each default as action.yml has it.
    for (name, input) in &declared {
        let default = text(&input["default"]);
        if default.is_empty() {
            continue;
        }
        assert!(
            readme.contains(&format!("| `{name}` | `{default}` |")),
            "the README's input table should give `{name}` the default `{default}`"
        );
    }
}

fn markdown_files() -> Vec<PathBuf> {
    let root = repository();
    let mut files = Vec::new();
    for directory in ["", "docs", "examples", ".github"] {
        for entry in std::fs::read_dir(root.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "md") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The anchor GitHub gives a heading.
fn anchor_of(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

fn anchors_in(path: &Path) -> Vec<String> {
    let mut in_code = false;
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|line| {
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
            }
            !in_code && line.starts_with('#')
        })
        .map(|line| anchor_of(line.trim_start_matches('#')))
        .collect()
}

#[test]
fn links_between_the_documents_lead_somewhere() {
    let mut checked = 0;
    for file in markdown_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        for (start, _) in text.match_indices("](") {
            let rest = &text[start + 2..];
            let Some(end) = rest.find(')') else { continue };
            let target = &rest[..end];
            if target.contains("://") || target.starts_with("mailto:") || target.contains(' ') {
                continue;
            }
            let (path, anchor) = match target.split_once('#') {
                Some((path, anchor)) => (path, Some(anchor)),
                None => (target, None),
            };
            let resolved = if path.is_empty() {
                file.clone()
            } else {
                file.parent().unwrap().join(path)
            };
            assert!(
                resolved.exists(),
                "{} links to {target}, which does not exist",
                file.display()
            );
            if let Some(anchor) = anchor
                && resolved.extension().is_some_and(|ext| ext == "md")
            {
                assert!(
                    anchors_in(&resolved).iter().any(|known| known == anchor),
                    "{} links to {target}, but there is no such heading",
                    file.display()
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 40, "only {checked} links were checked");
}
