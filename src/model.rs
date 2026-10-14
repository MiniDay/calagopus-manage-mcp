//! Wire types for the subset of the Calagopus client API this server uses.
//!
//! Field names and value spellings are taken from the panel's own Rust structs
//! (`shared::models::server::ApiServer`, `wings_api::DirectoryEntry`, …). Responses are
//! decoded with `snake_case` keys and every non-essential field defaults, so a panel
//! version that adds or drops fields degrades gracefully instead of failing the call.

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

/// Server record as returned by `GET /api/client/servers` and
/// `GET /api/client/servers/{server}`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct Server {
    /// Full server UUID — accepted by every other endpoint.
    pub uuid: String,
    /// Short identifier shown in the panel UI, e.g. `1a2b3c4d`.
    #[serde(default)]
    pub uuid_short: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Optional description.
    #[serde(default)]
    pub description: Option<String>,
    /// Install/restore state: `installing`, `install_failed`, `restoring_backup`,
    /// `backup_restore_failed`, or absent when the server is settled.
    #[serde(default)]
    pub status: Option<String>,
    /// Suspended servers accept no power or file actions.
    #[serde(default)]
    pub is_suspended: bool,
    /// The key's owner owns this server.
    #[serde(default)]
    pub is_owner: bool,
    /// A transfer is in flight; most actions are refused until it completes.
    #[serde(default)]
    pub is_transferring: bool,
    /// Permissions the API key holds on this server, e.g. `["control.start", …]`.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Primary allocation.
    #[serde(default)]
    pub allocation: Option<Allocation>,
    /// Node display name.
    #[serde(default)]
    pub node_name: String,
    /// Location display name.
    #[serde(default)]
    pub location_name: String,
    /// Startup command line.
    #[serde(default)]
    pub startup: String,
    /// Docker image the server runs in.
    #[serde(default)]
    pub image: String,
    /// Resource limits.
    #[serde(default)]
    pub limits: Option<ServerLimits>,
    /// SFTP host clients can use for bulk transfers.
    #[serde(default)]
    pub sftp_host: String,
    /// SFTP port.
    #[serde(default)]
    pub sftp_port: i32,
}

/// Primary network allocation of a server.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct Allocation {
    /// Bind IP.
    #[serde(default)]
    pub ip: String,
    /// Optional friendly name for the IP.
    #[serde(default)]
    pub ip_alias: Option<String>,
    /// Bind port.
    #[serde(default)]
    pub port: i32,
}

/// Server resource limits. `0` means unlimited for cpu/memory/disk; `swap` of `-1`
/// means unlimited.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct ServerLimits {
    /// CPU quota in percent.
    #[serde(default)]
    pub cpu: i64,
    /// Memory limit in MiB.
    #[serde(default)]
    pub memory: i64,
    /// Swap limit in MiB.
    #[serde(default)]
    pub swap: i64,
    /// Disk limit in MiB.
    #[serde(default)]
    pub disk: i64,
    /// Bandwidth limits in bytes.
    #[serde(default)]
    pub bandwidth: Option<Bandwidth>,
}

/// Network bandwidth limits.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct Bandwidth {
    /// Outbound limit in bytes, `0` for unlimited.
    #[serde(default)]
    pub upload: i64,
    /// Inbound limit in bytes, `0` for unlimited.
    #[serde(default)]
    pub download: i64,
}

/// `{"server": {...}}` envelope.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ServerEnvelope {
    /// The server record.
    pub server: Server,
}

/// `{"servers": {…pagination…}}` envelope.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ServersEnvelope {
    /// Paginated servers.
    pub servers: Pagination<Server>,
}

/// `{"resources": {...}}` envelope from `GET /api/client/servers/{server}/resources`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ResourcesEnvelope {
    /// Live usage sample reported by the node daemon.
    pub resources: ResourceUsage,
}

/// Live resource usage as reported by Wings.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct ResourceUsage {
    /// Power state: `offline`, `starting`, `stopping`, or `running`.
    #[serde(default)]
    pub state: Option<String>,
    /// Current memory use in bytes.
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Memory limit in bytes, `0` when unlimited.
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    /// Current disk use in bytes.
    #[serde(default)]
    pub disk_bytes: Option<u64>,
    /// CPU usage in percent of one core.
    #[serde(default)]
    pub cpu_absolute: Option<f64>,
    /// CPU limit in percent.
    #[serde(default)]
    pub cpu_limit_absolute: Option<f64>,
    /// Uptime in milliseconds.
    #[serde(default)]
    pub uptime: Option<u64>,
    /// Network counters.
    #[serde(default)]
    pub network: Option<NetworkUsage>,
}

/// Network counters since the server last started.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct NetworkUsage {
    /// Bytes received.
    #[serde(default)]
    pub rx_bytes: u64,
    /// Packets received.
    #[serde(default)]
    pub rx_packets: u64,
    /// Bytes transmitted.
    #[serde(default)]
    pub tx_bytes: u64,
    /// Packets transmitted.
    #[serde(default)]
    pub tx_packets: u64,
}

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
    pub entries: Pagination<DirectoryEntry>,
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

/// Response of `GET /api/client/account`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct AccountEnvelope {
    /// The authenticated account.
    pub user: Account,
}

/// Authenticated account, trimmed to the fields worth reporting.
#[derive(Debug, Clone, Serialize, Deserialize, Default, schemars::JsonSchema)]
pub struct Account {
    /// Account UUID.
    #[serde(default)]
    pub uuid: String,
    /// Login name.
    #[serde(default)]
    pub username: String,
    /// Email address.
    #[serde(default)]
    pub email: String,
    /// Whether this is a panel administrator.
    #[serde(default)]
    pub admin: bool,
    /// Whether the account is frozen by an administrator.
    #[serde(default)]
    pub frozen: bool,
    /// Whether the account is suspended.
    #[serde(default)]
    pub suspended: bool,
}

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

/// Format a byte count for humans.
#[must_use]
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Format a millisecond duration for humans.
#[must_use]
pub fn human_duration_ms(millis: u64) -> String {
    let seconds = millis / 1000;
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let secs = seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn decodes_a_panel_server_payload() {
        let raw = r#"{
            "uuid": "123e4567-e89b-12d3-a456-426614174000",
            "uuid_short": "1a2b3c4d",
            "name": "Survival",
            "status": null,
            "is_suspended": false,
            "is_owner": true,
            "is_transferring": false,
            "permissions": ["control.start", "files.read"],
            "allocation": {"ip": "10.0.0.5", "ip_alias": null, "port": 25565},
            "node_name": "node-1",
            "location_name": "eu-1",
            "startup": "java -jar server.jar",
            "image": "java:21",
            "limits": {"cpu": 200, "memory": 4096, "swap": -1, "disk": 20480,
                       "bandwidth": {"upload": 0, "download": 0}},
            "sftp_host": "sftp.example.com",
            "sftp_port": 2022,
            "unknown_future_field": {"ignored": true}
        }"#;
        let server: Server = serde_json::from_str(raw).unwrap();
        assert_eq!(server.name, "Survival");
        assert_eq!(server.uuid_short, "1a2b3c4d");
        assert_eq!(server.limits.as_ref().unwrap().memory, 4096);
        assert_eq!(server.allocation.as_ref().unwrap().port, 25565);
        assert!(server.permissions.contains(&"files.read".to_string()));
    }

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
