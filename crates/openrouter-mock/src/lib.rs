//! A scripted, OpenRouter-compatible mock server.
//!
//! The server speaks the parts of the OpenRouter chat completions API that an
//! agent harness uses: `POST /api/v1/chat/completions` with streaming
//! (server-sent events) and non-streaming responses, tool calls, the final
//! usage chunk with a billed `cost`, keep-alive comments, and HTTP and
//! mid-stream errors. What it answers is read from a [`Scenario`]: an ordered
//! list of turns, each optionally carrying assertions about the request that
//! consumes it.
//!
//! It exists so agent workflows can be tested end to end without an API key,
//! without network access and without spending money.
//!
//! ```no_run
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! use openrouter_mock::{MockConfig, MockServer, Scenario};
//!
//! let scenario = Scenario::parse("turns: [{ text: 'Hello from the mock.' }]")?;
//! let server = MockServer::start(scenario, MockConfig::default()).await?;
//! println!("point your client at {}", server.base_url());
//! # Ok(())
//! # }
//! ```
//!
//! This project is not affiliated with OpenRouter.

#![forbid(unsafe_code)]

pub mod scenario;
pub mod server;

pub use scenario::{
    ErrorSpec, Expect, Scenario, ScenarioError, ToolCallSpec, Turn, UsageSpec, WhenExhausted,
    json_contains,
};
pub use server::{MockConfig, MockServer, RecordedRequest};
