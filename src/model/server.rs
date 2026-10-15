//! Server, allocation, limit, account and paginated-server records.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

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
    pub servers: super::Pagination<Server>,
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
