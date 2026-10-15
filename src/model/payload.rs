//! Request bodies sent to the panel.

use serde::Serialize;

/// Body sent to `POST …/power`. The panel accepts `signal` as an alias for `action`.
#[derive(Debug, Serialize)]
pub struct PowerPayload<'a> {
    /// One of `start`, `stop`, `restart`, `kill`.
    pub action: &'a str,
}

/// Body sent to `POST …/command`.
#[derive(Debug, Serialize)]
pub struct CommandPayload<'a> {
    /// Console line to send, 1–1024 characters.
    pub command: &'a str,
}

/// Body sent to `POST …/files/create-directory`.
#[derive(Debug, Serialize)]
pub struct CreateDirectoryPayload<'a> {
    /// Parent directory.
    pub root: &'a str,
    /// New directory name.
    pub name: &'a str,
}

/// Body sent to `POST …/files/stat`.
#[derive(Debug, Serialize)]
pub struct StatPayload<'a> {
    /// Directory the names are relative to.
    pub root: &'a str,
    /// Names to stat inside `root`.
    pub files: &'a [String],
}
