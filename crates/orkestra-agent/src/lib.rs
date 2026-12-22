//! orkestra-agent: Orkestra's own coding agent (MIMARI §15.4). It runs in an Orkestra terminal and
//! works with a local model over an OpenAI compatible chat endpoint. Every tool call asks the
//! core's approval gate first (`local.tool.gate`).

pub mod agent;
pub mod bench;
pub mod cli;
pub mod config;
pub mod core;
pub mod hands;
pub mod mcp;
pub mod prompt;
pub mod provider;
pub mod session;
pub mod shell;
pub mod tools;
pub mod util;
