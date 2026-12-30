//! Wire-level tests of the mock server, driven by a minimal HTTP/1.1 client.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use openrouter_mock::{MockConfig, MockServer, Scenario};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON body")
    }

    /// The `data:` payloads of a server-sent event stream, in order.
    fn sse_data(&self) -> Vec<String> {
        self.body
            .split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .map(str::to_owned)
            .collect()
    }
}

fn decode_chunked(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_text = std::str::from_utf8(&rest[..line_end]).unwrap();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap().trim(), 16).unwrap();
        rest = &rest[line_end + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
    out
}

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&Value>,
) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nUser-Agent: mock-test\r\n"
    );
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if body.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\n\r\n{payload}",
        payload.len()
    ));
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();

    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&raw[..split]).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    let body_bytes = &raw[split + 4..];
    let body = if chunked {
        decode_chunked(body_bytes)
    } else {
        body_bytes.to_vec()
    };
    Reply {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn chat(server: &MockServer, body: &Value) -> Reply {
    send(
        server.addr(),
        "POST",
        "/api/v1/chat/completions",
        Some("test-key"),
        Some(body),
    )
    .await
}

fn user_request(stream: bool) -> Value {
    json!({
        "model": "vendor/model-1",
        "stream": stream,
        "messages": [{ "role": "user", "content": "hello" }]
    })
}

async fn start(yaml: &str) -> MockServer {
    MockServer::start(Scenario::parse(yaml).unwrap(), MockConfig::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn streams_text_in_chunks_then_usage_then_done() {
    let server = start(
        r"
provider: Anthropic
turns:
  - text: 'The quick brown fox jumps over the lazy dog, twice.'
    chunk_chars: 10
    usage: { prompt_tokens: 120, completion_tokens: 14, cached_tokens: 100, cost: 0.00042 }
",
    )
    .await;
    let reply = chat(&server, &user_request(true)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert!(
        reply.body.starts_with(": OPENROUTER PROCESSING\n\n"),
        "the stream opens with a keep-alive comment"
    );

    let data = reply.sse_data();
    assert_eq!(data.last().map(String::as_str), Some("[DONE]"));
    let chunks: Vec<Value> = data[..data.len() - 1]
        .iter()
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let text: String = chunks
        .iter()
        .filter_map(|c| c["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(text, "The quick brown fox jumps over the lazy dog, twice.");
    assert!(
        chunks.len() >= 7,
        "51 characters in pieces of 10 plus two closing chunks"
    );
    for chunk in &chunks {
        assert_eq!(chunk["provider"], "Anthropic");
        assert_eq!(chunk["model"], "vendor/model-1");
        assert_eq!(chunk["object"], "chat.completion.chunk");
    }

    // The usage chunk keeps one content-free choice that repeats the finish
    // reason, as OpenRouter does.
    let usage_chunk = chunks.last().unwrap();
    assert_eq!(usage_chunk["choices"][0]["finish_reason"], "stop");
    assert_eq!(usage_chunk["choices"][0]["delta"]["content"], "");
    assert_eq!(usage_chunk["usage"]["prompt_tokens"], 120);
    assert_eq!(usage_chunk["usage"]["completion_tokens"], 14);
    assert_eq!(usage_chunk["usage"]["total_tokens"], 134);
    assert_eq!(
        usage_chunk["usage"]["prompt_tokens_details"]["cached_tokens"],
        100
    );
    assert_eq!(usage_chunk["usage"]["cost"], 0.00042);
    let finish_chunk = &chunks[chunks.len() - 2];
    assert_eq!(finish_chunk["choices"][0]["finish_reason"], "stop");
    assert!(finish_chunk.get("usage").is_none());
}

#[tokio::test]
async fn streams_tool_calls_with_split_arguments() {
    let server = start(
        r#"
turns:
  - text: Let me look.
    chunk_chars: 7
    tool_calls:
      - name: read
        arguments: { path: "docs/naïve file.md", limit: 40 }
      - id: custom_id
        name: grep
        arguments: { pattern: "fn main" }
"#,
    )
    .await;
    let reply = chat(&server, &user_request(true)).await;
    let data = reply.sse_data();
    let chunks: Vec<Value> = data[..data.len() - 1]
        .iter()
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();

    let mut names = [String::new(), String::new()];
    let mut ids = [String::new(), String::new()];
    let mut arguments = [String::new(), String::new()];
    for chunk in &chunks {
        let Some(calls) = chunk["choices"][0]["delta"]["tool_calls"].as_array() else {
            continue;
        };
        for call in calls {
            let index = usize::try_from(call["index"].as_u64().unwrap()).unwrap();
            if let Some(id) = call["id"].as_str() {
                ids[index] = id.to_owned();
            }
            if let Some(name) = call["function"]["name"].as_str() {
                names[index].push_str(name);
            }
            if let Some(piece) = call["function"]["arguments"].as_str() {
                arguments[index].push_str(piece);
            }
        }
    }
    assert_eq!(names, ["read".to_owned(), "grep".to_owned()]);
    assert_eq!(ids, ["call_1_1".to_owned(), "custom_id".to_owned()]);
    assert_eq!(
        serde_json::from_str::<Value>(&arguments[0]).unwrap(),
        json!({ "path": "docs/naïve file.md", "limit": 40 })
    );
    assert_eq!(
        serde_json::from_str::<Value>(&arguments[1]).unwrap(),
        json!({ "pattern": "fn main" })
    );
    assert_eq!(
        chunks.last().unwrap()["choices"][0]["finish_reason"],
        "tool_calls"
    );
}

#[tokio::test]
async fn answers_without_streaming_when_stream_is_false() {
    let server = start(
        r"
model: vendor/pinned
turns:
  - text: Plain answer.
    tool_calls: [{ name: ls, arguments: { path: src } }]
",
    )
    .await;
    let reply = chat(&server, &user_request(false)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    let body = reply.json();
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["model"], "vendor/pinned");
    assert_eq!(body["provider"], "Mock");
    let message = &body["choices"][0]["message"];
    assert_eq!(message["content"], "Plain answer.");
    assert_eq!(message["tool_calls"][0]["function"]["name"], "ls");
    assert_eq!(
        message["tool_calls"][0]["function"]["arguments"],
        r#"{"path":"src"}"#
    );
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    assert!(body["usage"]["prompt_tokens"].as_u64().unwrap() >= 1);
    assert!(body["usage"]["cost"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn failed_expectations_answer_400_and_are_recorded() {
    let server = start(
        r"
turns:
  - expect:
      model: vendor/other
      last_message_contains: [goodbye]
    text: never sent
  - text: second
",
    )
    .await;
    let reply = chat(&server, &user_request(true)).await;
    assert_eq!(reply.status, 400);
    let message = reply.json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        message.contains("mock expectation failed at turn 1"),
        "{message}"
    );
    assert!(message.contains("vendor/other"));
    assert!(message.contains("goodbye"));
    assert_eq!(server.failures().len(), 1);
    assert_eq!(server.requests()[0].outcome, "expectation_failed");
    assert_eq!(server.requests()[0].turn, Some(1));

    // The failed turn is consumed; the next request gets the next turn.
    let next = chat(&server, &user_request(false)).await;
    assert_eq!(next.json()["choices"][0]["message"]["content"], "second");

    let state = send(server.addr(), "GET", "/__mock/state", None, None)
        .await
        .json();
    assert_eq!(state["turns_total"], 2);
    assert_eq!(state["turns_served"], 2);
    assert_eq!(state["requests"], 2);
    assert_eq!(state["failures"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn exhausted_scenarios_fail_fast_or_repeat_the_last_turn() {
    let strict = start("turns: [{ text: only }]").await;
    assert_eq!(chat(&strict, &user_request(false)).await.status, 200);
    let overrun = chat(&strict, &user_request(false)).await;
    assert_eq!(overrun.status, 400);
    assert!(
        overrun.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("mock scenario exhausted")
    );
    assert_eq!(strict.failures().len(), 1);
    assert_eq!(strict.turns_served(), 1);

    let looping = start("when_exhausted: repeat_last\nturns: [{ text: a }, { text: b }]").await;
    let mut seen = Vec::new();
    for _ in 0..4 {
        let body = chat(&looping, &user_request(false)).await.json();
        seen.push(
            body["choices"][0]["message"]["content"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_eq!(seen, ["a", "b", "b", "b"]);
    assert!(looping.failures().is_empty());
}

#[tokio::test]
async fn enforces_the_api_key_and_never_records_it() {
    let secret = "sk-or-v1-mock-0123456789abcdef";
    let log = tempfile::NamedTempFile::new().unwrap();
    let config = MockConfig {
        require_api_key: Some(secret.to_owned()),
        requests_log: Some(log.path().to_path_buf()),
        ..MockConfig::default()
    };
    let server = MockServer::start(Scenario::parse("turns: [{ text: ok }]").unwrap(), config)
        .await
        .unwrap();
    let path = "/api/v1/chat/completions";
    let body = user_request(false);

    let missing = send(server.addr(), "POST", path, None, Some(&body)).await;
    assert_eq!(missing.status, 401);
    assert_eq!(
        missing.json()["error"]["message"],
        "No auth credentials found"
    );
    let wrong = send(
        server.addr(),
        "POST",
        path,
        Some("sk-or-v1-wrong"),
        Some(&body),
    )
    .await;
    assert_eq!(wrong.status, 401);
    assert_eq!(
        server.turns_served(),
        0,
        "rejected requests do not consume turns"
    );

    let right = send(server.addr(), "POST", path, Some(secret), Some(&body)).await;
    assert_eq!(right.status, 200);

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests
            .iter()
            .map(|r| r.outcome.as_str())
            .collect::<Vec<_>>(),
        ["unauthorized", "unauthorized", "ok"]
    );
    assert!(!requests[0].bearer_present);
    assert_eq!(requests[1].bearer_matches, Some(false));
    assert_eq!(requests[2].bearer_matches, Some(true));
    assert_eq!(requests[2].headers["user-agent"], "mock-test");

    let recorded = serde_json::to_string(&requests).unwrap();
    assert!(!recorded.contains(secret));
    let logged = std::fs::read_to_string(log.path()).unwrap();
    assert_eq!(logged.lines().count(), 3);
    assert!(!logged.contains(secret));
    assert!(!logged.contains("sk-or-v1-wrong"));
    let inspected = send(server.addr(), "GET", "/__mock/requests", None, None).await;
    assert_eq!(inspected.json().as_array().unwrap().len(), 3);
    assert!(!inspected.body.contains(secret));
}

#[tokio::test]
async fn scripted_errors_arrive_before_and_during_the_stream() {
    let server = start(
        r"
turns:
  - error: { status: 429, message: Rate limit exceeded, retry_after_secs: 7 }
  - text: partial answer
    error: { status: 502, message: Provider disconnected, mid_stream: true }
  - text: cut short
    truncate_stream: true
  - text: recovered
",
    )
    .await;

    let limited = chat(&server, &user_request(true)).await;
    assert_eq!(limited.status, 429);
    assert_eq!(limited.header("retry-after"), Some("7"));
    assert_eq!(limited.json()["error"]["code"], 429);
    assert_eq!(limited.json()["error"]["message"], "Rate limit exceeded");

    let broken = chat(&server, &user_request(true)).await;
    assert_eq!(broken.status, 200, "mid-stream errors keep HTTP 200");
    let data = broken.sse_data();
    let last: Value = serde_json::from_str(data.last().unwrap()).unwrap();
    assert_eq!(last["error"]["code"], 502);
    assert_eq!(last["error"]["message"], "Provider disconnected");
    assert_eq!(last["choices"][0]["finish_reason"], "error");
    assert!(!broken.body.contains("[DONE]"));
    assert!(broken.body.contains("partial"));

    let truncated = chat(&server, &user_request(true)).await;
    assert_eq!(truncated.status, 200);
    assert!(truncated.body.contains("cut short"));
    assert!(!truncated.body.contains("[DONE]"));
    assert!(!truncated.body.contains("\"usage\""));

    let recovered = chat(&server, &user_request(true)).await;
    assert!(recovered.body.contains("recovered"));
    assert!(recovered.body.ends_with("data: [DONE]\n\n"));

    assert_eq!(
        server
            .requests()
            .iter()
            .map(|r| r.outcome.as_str())
            .collect::<Vec<_>>(),
        ["error:429", "error:502", "ok", "ok"]
    );
    assert!(server.failures().is_empty());
}

#[tokio::test]
async fn serves_static_files_without_leaving_the_directory() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("public/v1.2.3")).unwrap();
    std::fs::write(
        root.path().join("public/v1.2.3/tool.tar.gz"),
        b"\x1f\x8bbinary",
    )
    .unwrap();
    std::fs::write(root.path().join("outside.txt"), b"private").unwrap();
    let config = MockConfig {
        static_dir: Some(root.path().join("public")),
        ..MockConfig::default()
    };
    let server = MockServer::start(Scenario::parse("turns: [{ text: ok }]").unwrap(), config)
        .await
        .unwrap();

    let found = send(
        server.addr(),
        "GET",
        "/static/v1.2.3/tool.tar.gz",
        None,
        None,
    )
    .await;
    assert_eq!(found.status, 200);
    assert_eq!(
        found.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(found.header("content-length"), Some("8"));

    for path in [
        "/static/../outside.txt",
        "/static/v1.2.3/../../outside.txt",
        "/static/missing.txt",
        "/static/v1.2.3",
        "/static//v1.2.3/tool.tar.gz",
    ] {
        let reply = send(server.addr(), "GET", path, None, None).await;
        assert_eq!(reply.status, 404, "{path}");
    }

    let disabled = start("turns: [{ text: ok }]").await;
    let reply = send(disabled.addr(), "GET", "/static/anything", None, None).await;
    assert_eq!(reply.status, 404);
}

#[tokio::test]
async fn lists_models_reports_health_and_rejects_bad_requests() {
    let server = start("model: vendor/listed\nturns: [{ text: ok }]").await;
    assert_eq!(
        server.base_url(),
        format!("http://{}/api/v1", server.addr())
    );

    let health = send(server.addr(), "GET", "/health", None, None).await;
    assert_eq!(health.json()["status"], "ok");
    let models = send(server.addr(), "GET", "/api/v1/models", None, None).await;
    assert_eq!(models.json()["data"][0]["id"], "vendor/listed");

    let unknown = send(server.addr(), "GET", "/api/v1/unknown", None, None).await;
    assert_eq!(unknown.status, 404);
    let wrong_method = send(server.addr(), "GET", "/api/v1/chat/completions", None, None).await;
    assert_eq!(wrong_method.status, 404);

    let mut stream = TcpStream::connect(server.addr()).await.unwrap();
    let raw = "POST /api/v1/chat/completions HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 9\r\n\r\nnot json!";
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert_eq!(
        server.turns_served(),
        0,
        "malformed requests do not consume turns"
    );

    // Health checks and inspection calls are not recorded as conversation.
    assert_eq!(
        server
            .requests()
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        [
            "/api/v1/models",
            "/api/v1/unknown",
            "/api/v1/chat/completions",
            "/api/v1/chat/completions"
        ]
    );
    assert_eq!(server.chat_requests().len(), 2);
    server.shutdown().await;
}
