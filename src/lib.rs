//! `calagopus-mcp` — a local MCP server for Calagopus game server panels.
//!
//! The crate is split so that the protocol-facing surface ([`tools`]) and the panel client
//! ([`panel`]) can be exercised by integration tests without going through a child process:
//! `main.rs` is a thin stdio wrapper around [`tools::CalagopusServer`].
//!
//! Layout:
//!
//! * [`config`] — environment-driven configuration.
//! * [`panel`] — HTTP client for the panel's `/api/client` API.
//! * [`model`] — wire types for the panel and Wings responses.
//! * [`transfer`] — the download and resumable-upload engines.
//! * [`tree`] — recursive directory listing and ASCII rendering.
//! * [`localfs`] — the local path sandbox.
//! * [`remotepath`] — remote POSIX path handling.
//! * [`tools`] — MCP tool definitions and result rendering.

pub mod config;
pub mod error;
pub mod localfs;
pub mod model;
pub mod panel;
pub mod remotepath;
#[cfg(test)]
pub mod testutil;
pub mod tools;
pub mod transfer;
pub mod tree;
