//! Live resource-usage records reported by the node daemon (Wings).

use rmcp::schemars;
use serde::{Deserialize, Serialize};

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
