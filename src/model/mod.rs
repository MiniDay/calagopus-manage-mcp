//! Wire types for the subset of the Calagopus client API this server uses.
//!
//! Field names and value spellings are taken from the panel's own Rust structs
//! (`shared::models::server::ApiServer`, `wings_api::DirectoryEntry`, …). Responses are
//! decoded with `snake_case` keys and every non-essential field defaults, so a panel
//! version that adds or drops fields degrades gracefully instead of failing the call.
//!
//! The domain types are grouped by the endpoint that returns them and re-exported here, so
//! a caller keeps writing `crate::model::Server` regardless of which submodule defines it.

mod files;
mod format;
mod payload;
mod resources;
mod server;

pub use files::*;
pub use format::*;
pub use payload::*;
pub use resources::*;
pub use server::*;

use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// `{"total": n, "per_page": n, "page": n, "data": [...]}` envelope used by every
/// paginated client endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Pagination<T> {
    /// Total number of matching records across all pages.
    pub total: i64,
    /// Page size the panel applied.
    pub per_page: i64,
    /// 1-based page number.
    pub page: i64,
    /// Records on this page.
    pub data: Vec<T>,
}
