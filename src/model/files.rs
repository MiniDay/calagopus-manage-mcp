//! Directory listings and the file-manager response envelopes.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// One entry in a directory listing.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct DirectoryEntry {
    /// Entry name, without any leading path.
    pub name: String,
    /// True for directories.
    #[serde(default)]
    pub directory: bool,
    /// True for regular files.
    #[serde(default)]
    pub file: bool,
    /// True for symbolic links.
    #[serde(default)]
    pub symlink: bool,
    /// True for virtual entries that are not really on disk.
    #[serde(rename = "virtual", default)]
    pub is_virtual: bool,
    /// Size in bytes.
    #[serde(default)]
    pub size: u64,
    /// Size on disk in bytes.
    #[serde(default)]
    pub size_physical: u64,
    /// POSIX mode string, e.g. `rw-r--r--`.
    #[serde(default)]
    pub mode: String,
    /// Detected MIME type.
    #[serde(default)]
    pub mime: String,
    /// Whether the panel's editor can open this file.
    #[serde(default)]
    pub editable: bool,
    /// Last modification time, RFC 3339.
    #[serde(default)]
    pub modified: Option<String>,
    /// Creation time, RFC 3339.
    #[serde(default)]
    pub created: Option<String>,
}

impl DirectoryEntry {
    /// Size to report and to compare against the inline-download threshold.
    ///
    /// The logical size is authoritative; `size_physical` is only a fallback for entries
    /// that report no logical size. Preferring the physical size would show files on a
    /// block-rounded filesystem as their allocation (a 68-byte file as "4.0 KiB").
    #[must_use]
    pub fn effective_size(&self) -> u64 {
        if self.size > 0 {
            self.size
        } else {
            self.size_physical
        }
    }

    /// Human-readable kind, for tree rendering.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        if self.directory {
            "dir"
        } else if self.symlink {
            "link"
        } else if self.is_virtual {
            "virtual"
        } else {
            "file"
        }
    }
}

/// Response of `GET /api/client/servers/{server}/files/list`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct DirectoryListing {
    /// Paginated directory entries.
    pub entries: super::Pagination<DirectoryEntry>,
}

/// Response of `GET /api/client/servers/{server}/files/download`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct DownloadUrl {
    /// Signed URL on the node daemon; carries its own short-lived token.
    pub url: String,
}

/// Response of `GET /api/client/servers/{server}/files/upload`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct UploadUrl {
    /// Signed resumable-upload URL on the node daemon.
    pub url: String,
}

/// Response of `POST /api/client/servers/{server}/files/stat`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct StatEnvelope {
    /// Metadata for each requested path.
    #[serde(default)]
    pub entries: Vec<DirectoryEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_directory_entries_with_missing_fields() {
        let raw =
            r#"{"name":"server.jar","size":1024,"file":true,"directory":false,"virtual":false}"#;
        let entry: DirectoryEntry = serde_json::from_str(raw).unwrap();
        assert_eq!(entry.name, "server.jar");
        assert_eq!(entry.effective_size(), 1024);
        assert_eq!(entry.kind(), "file");
    }
}
