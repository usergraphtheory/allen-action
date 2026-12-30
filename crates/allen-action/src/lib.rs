//! Runs the [Allen](https://github.com/National-Compute/allen) agent harness
//! on a GitHub Actions runner, with OpenRouter as the model provider.
//!
//! The crate is the engine behind the `allen-action` GitHub Action. The
//! action's `action.yml` installs the `allen-action` binary and calls
//! `allen-action run`; everything else happens here:
//!
//! - [`inputs`] and [`config`] read and validate the action inputs.
//! - [`github`] reads the job environment and the triggering event.
//! - [`run`] builds the Allen agent, applies the OpenRouter provider policy
//!   and drives the session to the end.
//! - [`track`] and [`console`] follow the event stream and write the job log.
//! - [`report`] writes the step outputs and the job summary.
//!
//! This project is not affiliated with National Compute or OpenRouter.

#![forbid(unsafe_code)]

pub mod cli;
pub mod config;
pub mod console;
pub mod error;
pub mod github;
pub mod inputs;
pub mod outcome;
pub mod process;
pub mod prompt;
pub mod report;
pub mod run;
pub mod track;
