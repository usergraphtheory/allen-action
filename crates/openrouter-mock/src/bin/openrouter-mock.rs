//! Standalone scripted OpenRouter mock server.

#![forbid(unsafe_code)]

use openrouter_mock::{MockConfig, MockServer, Scenario};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Scripted OpenRouter-compatible mock server.

Usage: openrouter-mock --scenario <FILE> [options]

Options:
  --scenario <FILE>             Scenario to replay (YAML or JSON). Required.
  --listen <ADDR>               Address to bind [default: 127.0.0.1:0]
  --port-file <FILE>            Write the bound port to FILE once listening
  --requests-log <FILE>         Append every request to FILE as JSON lines
  --require-api-key-env <VAR>   Reject chat requests whose bearer token differs
                                from the value of the environment variable VAR
  --static-dir <DIR>            Also serve files below DIR under /static/
  --require-all-turns           Exit with status 3 if turns were left unserved
  -h, --help                    Print this help

The server runs until it receives SIGINT or SIGTERM. It exits with status 1 if
any expectation failed or a request arrived after the last turn.
";

struct Args {
    scenario: PathBuf,
    config: MockConfig,
    port_file: Option<PathBuf>,
    require_all_turns: bool,
}

fn parse_args(mut raw: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut scenario = None;
    let mut config = MockConfig::default();
    let mut port_file = None;
    let mut require_all_turns = false;
    while let Some(flag) = raw.next() {
        let mut value = |name: &str| raw.next().ok_or_else(|| format!("{name} needs a value"));
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--scenario" => scenario = Some(PathBuf::from(value("--scenario")?)),
            "--listen" => {
                let text = value("--listen")?;
                config.listen = text
                    .parse::<SocketAddr>()
                    .map_err(|e| format!("--listen {text}: {e}"))?;
            }
            "--port-file" => port_file = Some(PathBuf::from(value("--port-file")?)),
            "--requests-log" => {
                config.requests_log = Some(PathBuf::from(value("--requests-log")?));
            }
            "--require-api-key-env" => {
                let name = value("--require-api-key-env")?;
                let key = std::env::var(&name)
                    .ok()
                    .filter(|key| !key.is_empty())
                    .ok_or_else(|| format!("environment variable {name} is empty or unset"))?;
                config.require_api_key = Some(key);
            }
            "--static-dir" => config.static_dir = Some(PathBuf::from(value("--static-dir")?)),
            "--require-all-turns" => require_all_turns = true,
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    let scenario = scenario.ok_or("--scenario is required")?;
    Ok(Some(Args {
        scenario,
        config,
        port_file,
        require_all_turns,
    }))
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run(args: Args) -> Result<ExitCode, String> {
    let scenario = Scenario::load(&args.scenario).map_err(|e| e.to_string())?;
    let server = MockServer::start(scenario, args.config)
        .await
        .map_err(|e| format!("cannot start the server: {e}"))?;
    if let Some(path) = &args.port_file {
        std::fs::write(path, server.addr().port().to_string())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    println!("openrouter-mock listening on {}", server.base_url());

    wait_for_signal().await;

    let failures = server.failures();
    let served = server.turns_served();
    let total = server.turns_total();
    eprintln!(
        "openrouter-mock: served {served} of {total} turn(s), {} request(s), {} failure(s)",
        server.requests().len(),
        failures.len()
    );
    for failure in &failures {
        eprintln!("openrouter-mock: {failure}");
    }
    server.shutdown().await;
    if !failures.is_empty() {
        return Ok(ExitCode::from(1));
    }
    if args.require_all_turns && served < total {
        return Ok(ExitCode::from(3));
    }
    Ok(ExitCode::SUCCESS)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Ok(None) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Some(args)) => match run(args).await {
            Ok(code) => code,
            Err(message) => {
                eprintln!("openrouter-mock: {message}");
                ExitCode::from(2)
            }
        },
        Err(message) => {
            eprintln!("openrouter-mock: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
