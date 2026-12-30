//! The HTTP server that replays a [`Scenario`].

use crate::scenario::{DEFAULT_PROVIDER, Scenario, Turn, UsageSpec, WhenExhausted, message_text};
use bytes::Bytes;
use futures_util::stream;
use http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use http::{Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

/// Largest request body the server reads.
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
/// Characters per streamed chunk when a turn does not set `chunk_chars`.
const DEFAULT_CHUNK_CHARS: usize = 24;

type Body = UnsyncBoxBody<Bytes, Infallible>;

/// Options for [`MockServer::start`].
#[derive(Debug, Clone)]
pub struct MockConfig {
    /// Address to bind. Port `0` picks a free port.
    pub listen: SocketAddr,
    /// When set, chat requests must carry exactly this bearer token.
    pub require_api_key: Option<String>,
    /// When set, every request is appended to this file as one JSON line.
    pub requests_log: Option<PathBuf>,
    /// When set, files below this directory are served under `/static/`.
    pub static_dir: Option<PathBuf>,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            require_api_key: None,
            requests_log: None,
            static_dir: None,
        }
    }
}

/// One request the server received, with credentials removed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecordedRequest {
    /// Zero-based position among all recorded requests.
    pub index: usize,
    /// HTTP method.
    pub method: String,
    /// Request path without the query string.
    pub path: String,
    /// Whether an `Authorization: Bearer` header was present.
    pub bearer_present: bool,
    /// Whether the bearer token matched `require_api_key`, when one is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bearer_matches: Option<bool>,
    /// Selected request headers. `authorization` is never recorded.
    pub headers: BTreeMap<String, String>,
    /// Parsed JSON body, or `null` when the request had none.
    pub body: Value,
    /// One-based number of the scenario turn that answered the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
    /// What the server did: `ok`, `error:<status>`, `expectation_failed`,
    /// `exhausted`, `unauthorized`, `bad_request` or `not_found`.
    pub outcome: String,
}

struct State {
    scenario: Scenario,
    config: MockConfig,
    cursor: Mutex<usize>,
    requests: Mutex<Vec<RecordedRequest>>,
    failures: Mutex<Vec<String>>,
    static_root: Option<PathBuf>,
}

/// A running mock server. Dropping it stops the server.
pub struct MockServer {
    addr: SocketAddr,
    state: Arc<State>,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for MockServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockServer {
    /// Binds the listener and starts serving `scenario` on the current Tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the address cannot be bound, the static
    /// directory does not exist, or the request log cannot be created.
    pub async fn start(scenario: Scenario, config: MockConfig) -> std::io::Result<Self> {
        let static_root = match &config.static_dir {
            Some(dir) => Some(std::fs::canonicalize(dir)?),
            None => None,
        };
        if let Some(path) = &config.requests_log {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
        }
        let listener = TcpListener::bind(config.listen).await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(State {
            scenario,
            config,
            cursor: Mutex::new(0),
            requests: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            static_root,
        });
        let (shutdown, mut stopped) = watch::channel(false);
        let accept_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = stopped.changed() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((stream, _peer)) = accepted else {
                    continue;
                };
                let state = Arc::clone(&accept_state);
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let state = Arc::clone(&state);
                        async move { Ok::<_, Infallible>(handle(request, state).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(Self {
            addr,
            state,
            shutdown,
            task: Some(task),
        })
    }

    /// Address the server is listening on.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Scheme, host and port, for example `http://127.0.0.1:41234`.
    #[must_use]
    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Base URL to give an OpenRouter client, ending in `/api/v1`.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("{}/api/v1", self.origin())
    }

    /// Every request received so far.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state.requests).clone()
    }

    /// Chat completion requests received so far.
    #[must_use]
    pub fn chat_requests(&self) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.path.ends_with("/chat/completions"))
            .collect()
    }

    /// Every failed expectation and scenario overrun so far.
    #[must_use]
    pub fn failures(&self) -> Vec<String> {
        lock(&self.state.failures).clone()
    }

    /// Number of scenario turns consumed so far.
    #[must_use]
    pub fn turns_served(&self) -> usize {
        *lock(&self.state.cursor)
    }

    /// Number of turns in the scenario.
    #[must_use]
    pub fn turns_total(&self) -> usize {
        self.state.scenario.turns.len()
    }

    /// Stops accepting connections and waits for the accept loop to end.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into()).boxed_unsync()
}

fn json_response(status: StatusCode, value: &Value) -> Response<Body> {
    let mut response = Response::new(full(value.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

fn error_response(status: StatusCode, message: &str) -> Response<Body> {
    json_response(
        status,
        &json!({ "error": { "code": status.as_u16(), "message": message } }),
    )
}

async fn handle(request: Request<Incoming>, state: Arc<State>) -> Response<Body> {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let mut headers = BTreeMap::new();
    for name in [
        "content-type",
        "accept",
        "user-agent",
        "http-referer",
        "x-title",
    ] {
        if let Some(value) = request.headers().get(name).and_then(|v| v.to_str().ok()) {
            headers.insert(name.to_owned(), value.to_owned());
        }
    }
    let bearer = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);

    let mut record = RecordedRequest {
        index: 0,
        method: method.to_string(),
        path: path.clone(),
        bearer_present: bearer.is_some(),
        bearer_matches: state
            .config
            .require_api_key
            .as_ref()
            .map(|expected| bearer.as_deref() == Some(expected.as_str())),
        headers,
        body: Value::Null,
        turn: None,
        outcome: "ok".to_owned(),
    };

    let is_chat = matches!(
        path.as_str(),
        "/api/v1/chat/completions" | "/v1/chat/completions" | "/chat/completions"
    );
    let response = if method == Method::POST && is_chat {
        chat_completions(request, &state, &mut record).await
    } else if method == Method::GET {
        match path.as_str() {
            "/health" => json_response(StatusCode::OK, &json!({ "status": "ok" })),
            "/api/v1/models" | "/v1/models" | "/models" => models(&state),
            "/__mock/requests" => {
                let requests = lock(&state.requests).clone();
                json_response(StatusCode::OK, &json!(requests))
            }
            "/__mock/state" => json_response(
                StatusCode::OK,
                &json!({
                    "turns_total": state.scenario.turns.len(),
                    "turns_served": *lock(&state.cursor),
                    "requests": lock(&state.requests).len(),
                    "failures": lock(&state.failures).clone(),
                }),
            ),
            other => match (other.strip_prefix("/static/"), &state.static_root) {
                (Some(relative), Some(root)) => static_file(root, relative, &mut record),
                _ => {
                    record.outcome = "not_found".to_owned();
                    error_response(StatusCode::NOT_FOUND, "Not Found")
                }
            },
        }
    } else {
        record.outcome = "not_found".to_owned();
        error_response(StatusCode::NOT_FOUND, "Not Found")
    };

    // The mock's own inspection endpoints are not part of the conversation.
    if !path.starts_with("/__mock/") && path != "/health" {
        store(&state, record);
    }
    response
}

fn store(state: &State, mut record: RecordedRequest) {
    let mut requests = lock(&state.requests);
    record.index = requests.len();
    if let Some(path) = &state.config.requests_log
        && let Ok(line) = serde_json::to_string(&record)
        && let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path)
    {
        let _ = writeln!(file, "{line}");
    }
    requests.push(record);
}

fn models(state: &State) -> Response<Body> {
    let id = state
        .scenario
        .model
        .clone()
        .unwrap_or_else(|| "mock/scripted".to_owned());
    json_response(
        StatusCode::OK,
        &json!({
            "data": [{
                "id": id,
                "name": "Scripted mock model",
                "context_length": 200_000,
                "architecture": { "input_modalities": ["text"], "output_modalities": ["text"] },
                "pricing": { "prompt": "0.000003", "completion": "0.000015" },
                "top_provider": { "max_completion_tokens": 16_384 },
                "supported_parameters": ["tools", "tool_choice", "max_tokens", "temperature"]
            }]
        }),
    )
}

fn static_file(root: &Path, relative: &str, record: &mut RecordedRequest) -> Response<Body> {
    let clean = relative.split('/').all(|segment| {
        !segment.is_empty() && segment != "." && segment != ".." && !segment.contains('\\')
    });
    let resolved = clean
        .then(|| std::fs::canonicalize(root.join(relative)).ok())
        .flatten()
        .filter(|candidate| candidate.starts_with(root) && candidate.is_file());
    match resolved.and_then(|file| std::fs::read(file).ok()) {
        Some(bytes) => {
            let mut response = Response::new(full(bytes));
            response.headers_mut().insert(
                CONTENT_TYPE,
                http::HeaderValue::from_static("application/octet-stream"),
            );
            response
        }
        None => {
            record.outcome = "not_found".to_owned();
            error_response(StatusCode::NOT_FOUND, "Not Found")
        }
    }
}

async fn chat_completions(
    request: Request<Incoming>,
    state: &Arc<State>,
    record: &mut RecordedRequest,
) -> Response<Body> {
    let collected = Limited::new(request.into_body(), MAX_REQUEST_BYTES)
        .collect()
        .await;
    let Ok(collected) = collected else {
        record.outcome = "bad_request".to_owned();
        return error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request body is too large or was cut short",
        );
    };
    let body: Value = match serde_json::from_slice(&collected.to_bytes()) {
        Ok(value) => value,
        Err(err) => {
            record.outcome = "bad_request".to_owned();
            return error_response(
                StatusCode::BAD_REQUEST,
                &format!("request body is not valid JSON: {err}"),
            );
        }
    };
    record.body = body.clone();

    if state.config.require_api_key.is_some() && record.bearer_matches != Some(true) {
        record.outcome = "unauthorized".to_owned();
        let message = if record.bearer_present {
            "User not found."
        } else {
            "No auth credentials found"
        };
        return error_response(StatusCode::UNAUTHORIZED, message);
    }

    let total = state.scenario.turns.len();
    let turn_index = {
        let mut cursor = lock(&state.cursor);
        if *cursor < total {
            *cursor += 1;
            Some(*cursor - 1)
        } else if state.scenario.when_exhausted == WhenExhausted::RepeatLast && total > 0 {
            Some(total - 1)
        } else {
            None
        }
    };
    let Some(turn_index) = turn_index else {
        let message = format!(
            "mock scenario exhausted: {total} turn(s) scripted, but another request arrived"
        );
        lock(&state.failures).push(message.clone());
        record.outcome = "exhausted".to_owned();
        return error_response(StatusCode::BAD_REQUEST, &message);
    };
    let turn = &state.scenario.turns[turn_index];
    let label = turn_index + 1;
    record.turn = Some(label);

    if let Some(expect) = &turn.expect {
        let failed = expect.check(&body);
        if !failed.is_empty() {
            let message = format!(
                "mock expectation failed at turn {label}: {}",
                failed.join("; ")
            );
            lock(&state.failures).push(message.clone());
            record.outcome = "expectation_failed".to_owned();
            return error_response(StatusCode::BAD_REQUEST, &message);
        }
    }

    if turn.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(turn.delay_ms)).await;
    }

    if let Some(error) = turn.error.as_ref().filter(|error| !error.mid_stream) {
        record.outcome = format!("error:{}", error.status);
        let status =
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = error_response(status, &error.message);
        if let Some(seconds) = error.retry_after_secs {
            response
                .headers_mut()
                .insert(RETRY_AFTER, http::HeaderValue::from(seconds));
        }
        return response;
    }
    if let Some(error) = &turn.error {
        record.outcome = format!("error:{}", error.status);
    }

    let context = ResponseContext::new(state, turn, turn_index, &body);
    let wants_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if wants_stream {
        stream_response(turn, &context)
    } else if let Some(error) = &turn.error {
        // A mid-stream error has no non-streaming form; report it up front.
        let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
        error_response(status, &error.message)
    } else {
        json_response(StatusCode::OK, &context.completion(turn))
    }
}

/// Values shared by every chunk of one response.
struct ResponseContext {
    id: String,
    model: String,
    provider: String,
    created: u64,
    finish_reason: String,
    usage: Value,
    turn_label: usize,
}

impl ResponseContext {
    fn new(state: &State, turn: &Turn, turn_index: usize, request: &Value) -> Self {
        let model = turn
            .model
            .clone()
            .or_else(|| state.scenario.model.clone())
            .or_else(|| {
                request
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "mock/scripted".to_owned());
        let provider = turn
            .provider
            .clone()
            .or_else(|| state.scenario.provider.clone())
            .unwrap_or_else(|| DEFAULT_PROVIDER.to_owned());
        let finish_reason = turn.finish_reason.clone().unwrap_or_else(|| {
            if turn.tool_calls.is_empty() {
                "stop".to_owned()
            } else {
                "tool_calls".to_owned()
            }
        });
        let usage = turn.usage.unwrap_or_else(|| estimate_usage(request, turn));
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        Self {
            id: format!("gen-mock-{}", turn_index + 1),
            model,
            provider,
            created,
            finish_reason,
            usage: usage_json(usage),
            turn_label: turn_index + 1,
        }
    }

    fn call_id(&self, turn: &Turn, index: usize) -> String {
        turn.tool_calls[index]
            .id
            .clone()
            .unwrap_or_else(|| format!("call_{}_{}", self.turn_label, index + 1))
    }

    fn chunk(&self, delta: &Value, finish_reason: Option<&str>) -> Value {
        json!({
            "id": self.id,
            "provider": self.provider,
            "model": self.model,
            "object": "chat.completion.chunk",
            "created": self.created,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
                "native_finish_reason": finish_reason,
                "logprobs": null
            }]
        })
    }

    /// The non-streaming response body.
    fn completion(&self, turn: &Turn) -> Value {
        let tool_calls: Vec<Value> = turn
            .tool_calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                json!({
                    "id": self.call_id(turn, index),
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments.to_string() }
                })
            })
            .collect();
        let mut message = json!({
            "role": "assistant",
            "content": turn.text.clone().unwrap_or_default(),
            "refusal": null
        });
        if !tool_calls.is_empty() {
            message["tool_calls"] = Value::Array(tool_calls);
        }
        json!({
            "id": self.id,
            "provider": self.provider,
            "model": self.model,
            "object": "chat.completion",
            "created": self.created,
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": self.finish_reason,
                "native_finish_reason": self.finish_reason,
                "logprobs": null
            }],
            "usage": self.usage
        })
    }

    /// The server-sent events of the streaming response, in order.
    fn events(&self, turn: &Turn) -> Vec<String> {
        let size = turn.chunk_chars.unwrap_or(DEFAULT_CHUNK_CHARS);
        let data = |value: &Value| format!("data: {value}\n\n");
        // OpenRouter sends comment lines as keep-alives; clients must skip them.
        let mut events = vec![": OPENROUTER PROCESSING\n\n".to_owned()];

        if let Some(text) = turn.text.as_deref() {
            for piece in split_chars(text, size) {
                let delta = json!({ "role": "assistant", "content": piece });
                events.push(data(&self.chunk(&delta, None)));
            }
        }
        if let Some(error) = &turn.error {
            let mut chunk = self.chunk(
                &json!({ "role": "assistant", "content": "" }),
                Some("error"),
            );
            chunk["error"] = json!({ "code": error.status, "message": error.message });
            events.push(data(&chunk));
            return events;
        }
        for (index, call) in turn.tool_calls.iter().enumerate() {
            let opening = json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "index": index,
                    "id": self.call_id(turn, index),
                    "type": "function",
                    "function": { "name": call.name, "arguments": "" }
                }]
            });
            events.push(data(&self.chunk(&opening, None)));
            for piece in split_chars(&call.arguments.to_string(), size) {
                let delta = json!({
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{ "index": index, "function": { "arguments": piece } }]
                });
                events.push(data(&self.chunk(&delta, None)));
            }
        }
        if turn.truncate_stream {
            return events;
        }
        let closing = json!({ "role": "assistant", "content": "" });
        events.push(data(&self.chunk(&closing, Some(&self.finish_reason))));
        // OpenRouter repeats the finish reason on the usage chunk instead of
        // sending an empty `choices` array as OpenAI does.
        let mut usage_chunk = self.chunk(&closing, Some(&self.finish_reason));
        usage_chunk["usage"] = self.usage.clone();
        events.push(data(&usage_chunk));
        events.push("data: [DONE]\n\n".to_owned());
        events
    }
}

fn stream_response(turn: &Turn, context: &ResponseContext) -> Response<Body> {
    let events = context.events(turn);
    let pause = Duration::from_millis(turn.chunk_delay_ms);
    let (sender, receiver) = mpsc::channel::<Bytes>(16);
    tokio::spawn(async move {
        for event in events {
            if sender.send(Bytes::from(event)).await.is_err() {
                return;
            }
            if !pause.is_zero() {
                tokio::time::sleep(pause).await;
            }
        }
    });
    let frames = stream::unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|bytes| (Ok::<_, Infallible>(Frame::data(bytes)), receiver))
    });
    let mut response = Response::new(StreamBody::new(frames).boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        http::header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-cache"),
    );
    response
}

/// Splits `text` into pieces of at most `size` characters, never inside a character.
fn split_chars(text: &str, size: usize) -> Vec<String> {
    let size = size.max(1);
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        current.push(ch);
        count += 1;
        if count == size {
            pieces.push(std::mem::take(&mut current));
            count = 0;
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// A deterministic stand-in for real token counts: one token per four characters.
fn estimate_usage(request: &Value, turn: &Turn) -> UsageSpec {
    let chars_to_tokens =
        |chars: usize| u64::try_from(chars.div_ceil(4).max(1)).unwrap_or(u64::MAX);
    let mut prompt_chars: usize = request
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| messages.iter().map(|m| message_text(m).len()).sum())
        .unwrap_or(0);
    if let Some(tools) = request.get("tools") {
        prompt_chars += tools.to_string().len();
    }
    let completion_chars: usize = turn.text.as_deref().map_or(0, str::len)
        + turn
            .tool_calls
            .iter()
            .map(|call| call.name.len() + call.arguments.to_string().len())
            .sum::<usize>();
    let prompt_tokens = chars_to_tokens(prompt_chars);
    let completion_tokens = chars_to_tokens(completion_chars);
    // $3 and $15 per million tokens, in whole micro-dollars so the value is exact.
    let micros = prompt_tokens
        .saturating_mul(3)
        .saturating_add(completion_tokens.saturating_mul(15));
    #[allow(clippy::cast_precision_loss)]
    let cost = micros as f64 / 1_000_000.0;
    UsageSpec {
        prompt_tokens,
        completion_tokens,
        cached_tokens: 0,
        cost,
    }
}

fn usage_json(usage: UsageSpec) -> Value {
    json!({
        "prompt_tokens": usage.prompt_tokens,
        "completion_tokens": usage.completion_tokens,
        "total_tokens": usage.prompt_tokens.saturating_add(usage.completion_tokens),
        "cost": usage.cost,
        "is_byok": false,
        "prompt_tokens_details": { "cached_tokens": usage.cached_tokens },
        "completion_tokens_details": { "reasoning_tokens": 0 },
        "cost_details": { "upstream_inference_cost": null }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn split_chars_keeps_multibyte_characters_whole() {
        assert_eq!(split_chars("héllo wörld", 4), vec!["héll", "o wö", "rld"]);
        assert_eq!(split_chars("", 4), Vec::<String>::new());
        assert_eq!(split_chars("日本語", 1), vec!["日", "本", "語"]);
        assert_eq!(split_chars("ab", 0), vec!["a", "b"]);
    }

    #[test]
    fn estimated_usage_is_deterministic_and_never_zero() {
        let request = json!({ "messages": [{ "role": "user", "content": "12345678" }] });
        let turn = Turn {
            text: Some("abcd".to_owned()),
            ..Turn::default()
        };
        let usage = estimate_usage(&request, &turn);
        assert_eq!(usage.prompt_tokens, 2);
        assert_eq!(usage.completion_tokens, 1);
        assert!((usage.cost - 0.000_021).abs() < 1e-12);

        let empty = estimate_usage(&json!({}), &Turn::default());
        assert_eq!(empty.prompt_tokens, 1);
        assert_eq!(empty.completion_tokens, 1);
    }
}
