#![forbid(unsafe_code)]

mod common;

#[path = "e2e/cli.rs"]
mod cli;
#[path = "e2e/engine.rs"]
mod engine;
#[path = "e2e/mcp_read.rs"]
mod mcp_read;
#[path = "e2e/mcp_write.rs"]
mod mcp_write;
#[path = "e2e/parsers.rs"]
mod parsers;
#[path = "e2e/security.rs"]
mod security;
#[path = "e2e/store.rs"]
mod store;
