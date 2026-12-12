//! `calagopus-manage-mcp` — a local MCP server for Calagopus game server panels.
//!
//! The crate is split so that the protocol-facing surface ([`tools`]) and the panel client
//! ([`panel`]) can be exercised by integration tests without going through a child process:
//! `main.rs` is a thin stdio wrapper around [`tools::CalagopusServer`].
//!
//! Layout:
//!
//! * [`config`] — environment-driven configuration.
//! * [`error`] — the actionable [`error::PanelError`] type.
//! * [`panel`] — HTTP client for the panel's `/api/client` API: the transport plus the
//!   per-area endpoints (`account`, `servers`, `files`, `upload`).
//! * [`model`] — wire types for the panel and Wings responses (`server`, `files`,
//!   `resources`, `payload`, `format`).
//! * [`transfer`] — the download and resumable-upload engines (`download`, `upload`,
//!   `report`).
//! * [`tree`] — recursive directory listing and ASCII rendering.
//! * [`localfs`] — the local path sandbox.
//! * [`remotepath`] — remote POSIX path handling.
//! * [`snapshot`] — where a log snapshot may be written, how it is named, and the write.
//! * [`tools`] — the MCP surface: the tool catalogues (`panel_info`, `servers`, `files`),
//!   their argument and result types, and the shared rendering helpers.

pub mod config;
pub mod error;
pub mod localfs;
pub mod model;
pub mod panel;
pub mod remotepath;
pub mod snapshot;
#[cfg(test)]
pub mod testutil;
pub mod tools;
pub mod transfer;
pub mod tree;
