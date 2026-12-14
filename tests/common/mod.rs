//! Shared test support for the integration suite.
//!
//! Holds the mock Calagopus panel + node daemon, the [`Harness`] that wires a real
//! [`CalagopusServer`] to it, and the assertion helpers. Every themed test file under
//! `tests/` pulls this in with `mod common;`, so the mock's HTTP contract is defined in
//! exactly one place.
//!
//! The mock implements the exact routes, request shapes, response envelopes and error
//! bodies that the real panel was verified to use (`backend/src/routes/api/client/…`),
//! including the Wings-side resumable upload protocol. That makes the tests a check of
//! the HTTP contract rather than a check of our own assumptions:
//!
//! * every panel route rejects a missing or wrong `Authorization: Bearer` header, so a
//!   regression in authentication fails the suite;
//! * `/power` transitions `starting → running` asynchronously, so the power tool's wait
//!   loop has a genuine transition to observe;
//! * uploads go through `HEAD`/`PATCH` with `Upload-Offset` / `Upload-Complete`, and the
//!   signed URLs are derived from the request's own `Host` header, exactly as the real
//!   panel points clients at its node.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Json, Router};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Deserialize;
use serde_json::{Value, json};

use calagopus_manage_mcp::config::Config;
use calagopus_manage_mcp::localfs::LocalSandbox;
use calagopus_manage_mcp::panel::PanelClient;
use calagopus_manage_mcp::tools::CalagopusServer;

pub const API_KEY: &str = "c7sp_test_key_0000000000000000000000000000000000";
pub const SERVER_UUID: &str = "123e4567-e89b-12d3-a456-426614174000";
pub const SERVER_SHORT: &str = "1a2b3c4d";
pub const SERVER_NAME: &str = "Survival";

// ------------------------------------------------------------------ mock panel

#[derive(Default)]
pub struct MockState {
    /// Remote files: absolute path -> contents.
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Remote directories that exist even when empty.
    pub dirs: Mutex<BTreeSet<String>>,
    /// In-flight resumable uploads: "directory\u{0}file" -> bytes staged so far.
    pub uploads: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Current power state reported by `/resources`.
    pub state: Mutex<String>,
    /// Console log text.
    pub log: Mutex<String>,
    /// Route labels that answer `403` instead of doing their job.
    pub denied: Mutex<BTreeSet<String>>,
    /// Every panel request seen, as "METHOD path".
    pub calls: Mutex<Vec<String>>,
    /// Every command the mock received.
    pub commands: Mutex<Vec<String>>,
    /// Every power action the mock received.
    pub power_actions: Mutex<Vec<String>>,
    /// Accept power actions without ever changing the reported state, standing in for a
    /// panel that has stopped updating it.
    pub power_stuck: Mutex<bool>,
    /// Restart so quickly that the wait loop never observes the state leave `running`, so
    /// only the reset uptime can give the restart away.
    pub fast_restart: Mutex<bool>,
    /// Uptime reported while the server is not offline.
    pub uptime_ms: Mutex<u64>,
    /// Number of `PATCH` chunks received.
    pub patches: AtomicU64,
}

impl MockState {
    pub fn new(files: &[(&str, &[u8])], dirs: &[&str]) -> Arc<Self> {
        let state = Self {
            state: Mutex::new("offline".to_string()),
            log: Mutex::new(String::new()),
            uptime_ms: Mutex::new(7_200_000),
            ..Default::default()
        };
        for (path, contents) in files {
            state
                .files
                .lock()
                .unwrap()
                .insert((*path).to_string(), contents.to_vec());
        }
        for dir in dirs {
            state.dirs.lock().unwrap().insert((*dir).to_string());
        }
        Arc::new(state)
    }

    pub fn deny(&self, label: &str) {
        self.denied.lock().unwrap().insert(label.to_string());
    }

    pub fn allowed(&self, label: &str) -> bool {
        !self.denied.lock().unwrap().contains(label)
    }

    pub fn file_contents(&self, path: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(path).cloned()
    }

    pub fn record(&self, method: &str, uri: &Uri) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{method} {}", uri.path()));
    }

    pub fn saw_path(&self, needle: &str) -> bool {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.contains(needle))
    }
}

fn error_body(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "errors": [message] }))).into_response()
}

fn check_auth(headers: &HeaderMap) -> Option<Response> {
    let expected = format!("Bearer {API_KEY}");
    let actual = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if actual == expected {
        None
    } else {
        Some(error_body(
            StatusCode::UNAUTHORIZED,
            "unauthenticated: the API key is invalid",
        ))
    }
}

/// Authority the client used to reach us, so signed node URLs point back at this server.
fn own_base(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1");
    format!("http://{host}")
}

fn mock_router(state: Arc<MockState>) -> Router {
    Router::new()
        .route("/api/client/account", get(account))
        .route("/api/client/servers", get(list_servers))
        .route("/api/client/servers/{server}", get(get_server))
        .route("/api/client/servers/{server}/resources", get(resources))
        .route("/api/client/servers/{server}/power", post(power))
        .route("/api/client/servers/{server}/command", post(command))
        .route("/api/client/servers/{server}/logs", get(logs))
        .route("/api/client/servers/{server}/files/list", get(files_list))
        .route("/api/client/servers/{server}/files/stat", post(files_stat))
        .route(
            "/api/client/servers/{server}/files/create-directory",
            post(create_directory),
        )
        .route(
            "/api/client/servers/{server}/files/download",
            get(files_download),
        )
        .route(
            "/api/client/servers/{server}/files/upload",
            get(files_upload),
        )
        .route(
            "/api/client/servers/{server}/files/contents",
            get(files_contents),
        )
        .route("/download/file", get(node_download))
        .route(
            "/upload/file",
            head(node_upload_head).patch(node_upload_patch),
        )
        .with_state(state)
}

async fn account(State(state): State<Arc<MockState>>, headers: HeaderMap, uri: Uri) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    Json(json!({
        "user": {
            "uuid": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "username": "testuser",
            "email": "test@example.com",
            "admin": false,
            "frozen": false,
            "suspended": false
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ListServersQuery {
    other: bool,
    search: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

async fn list_servers(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<ListServersQuery>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("servers.read") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to view servers",
        );
    }

    let mut server = server_json();
    if query.other {
        server["name"] = json!("Admin-only server");
        server["uuid"] = json!("11223344-0000-4000-8000-000000000000");
        server["uuid_short"] = json!("11223344");
        server["is_owner"] = json!(false);
    }
    let matches: Vec<Value> = std::iter::once(server)
        .filter(|server| match &query.search {
            Some(term) => {
                let term = term.to_lowercase();
                ["name", "uuid", "uuid_short"].iter().any(|key| {
                    server[*key]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&term)
                })
            }
            None => true,
        })
        .collect();

    Json(json!({
        "servers": {
            "total": matches.len(),
            "per_page": query.per_page.unwrap_or(50),
            "page": query.page.unwrap_or(1),
            "data": matches,
        }
    }))
    .into_response()
}

fn server_json() -> Value {
    json!({
        "uuid": SERVER_UUID,
        "uuid_short": SERVER_SHORT,
        "name": SERVER_NAME,
        "description": "test server",
        "status": null,
        "is_suspended": false,
        "is_owner": true,
        "is_transferring": false,
        "permissions": [
            "control.start", "control.stop", "control.restart", "control.console",
            "control.read-console", "files.read", "files.read-content", "files.create"
        ],
        "allocation": { "ip": "10.0.0.5", "ip_alias": null, "port": 25565 },
        "node_name": "node-1",
        "node_uuid": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
        "location_name": "eu-1",
        "startup": "java -jar server.jar",
        "image": "java:21",
        "limits": { "cpu": 200, "memory": 4096, "swap": -1, "disk": 20480,
                    "bandwidth": { "upload": 0, "download": 0 } },
        "feature_limits": { "allocations": 1, "databases": 0, "backups": 1, "schedules": 1 },
        "sftp_host": "sftp.example.com",
        "sftp_port": 2022
    })
}

async fn get_server(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Path(server): Path<String>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    // The panel resolves the full UUID, a UUID prefix, or the short identifier here.
    if server != SERVER_UUID && server != SERVER_SHORT && !SERVER_UUID.starts_with(&server) {
        return error_body(StatusCode::NOT_FOUND, "server not found");
    }
    Json(json!({ "server": server_json() })).into_response()
}

async fn resources(State(state): State<Arc<MockState>>, headers: HeaderMap, uri: Uri) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    let current = state.state.lock().unwrap().clone();
    let (memory, disk, cpu, uptime) = if current == "offline" {
        (0u64, 1024u64, 0.0f64, 0u64)
    } else {
        (
            910_000_000u64,
            2048u64,
            12.5f64,
            *state.uptime_ms.lock().unwrap(),
        )
    };
    Json(json!({
        "resources": {
            "state": current,
            "memory_bytes": memory,
            "memory_limit_bytes": 4_294_967_296u64,
            "disk_bytes": disk,
            "cpu_absolute": cpu,
            "cpu_limit_absolute": 200.0,
            "uptime": uptime,
            "network": {
                "rx_bytes": 1048576, "rx_packets": 100,
                "tx_bytes": 524288, "tx_packets": 50
            }
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
struct PowerBody {
    #[serde(alias = "signal")]
    action: String,
}

async fn power(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<PowerBody>,
) -> Response {
    state.record("POST", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("control.start") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to perform this action",
        );
    }
    state
        .power_actions
        .lock()
        .unwrap()
        .push(body.action.clone());

    // A panel that accepted the request but never updates the state: the wait loop must give
    // up at its deadline and say so rather than reporting a success it cannot see.
    if *state.power_stuck.lock().unwrap() {
        return Json(json!({})).into_response();
    }

    // Real panels accept the action and transition asynchronously; mirror that so the
    // power tool's wait loop has something genuine to wait for. A real boot also resets the
    // uptime, which is the signal the tool falls back to when the state never appears to
    // change.
    match body.action.as_str() {
        "start" | "restart" => {
            *state.uptime_ms.lock().unwrap() = 0;
            *state.state.lock().unwrap() = "starting".to_string();

            let quick = *state.fast_restart.lock().unwrap();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                // A "fast restart" comes back before the tool's poll interval elapses, so the
                // intermediate state is never observed — exactly the case the uptime
                // fallback exists for. The delay is longer than the poll interval otherwise.
                let delay = if quick { 50 } else { 2_000 };
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                let mut current = state.state.lock().unwrap();
                if *current == "starting" {
                    *current = "running".to_string();
                }
            });
        }
        _ => {
            *state.state.lock().unwrap() = "offline".to_string();
        }
    }

    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct CommandBody {
    command: String,
}

async fn command(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<CommandBody>,
) -> Response {
    state.record("POST", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("control.console") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to send console commands",
        );
    }
    state.commands.lock().unwrap().push(body.command.clone());
    // A command's output lands in the console log, which is what read-back reads.
    let mut log = state.log.lock().unwrap();
    log.push_str(&format!(
        "> {}\nThere are 2 of a max of 20 players online\n",
        body.command
    ));
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct LogsQuery {
    lines: Option<u32>,
}

async fn logs(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<LogsQuery>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("control.read-console") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to read the console",
        );
    }
    let log = state.log.lock().unwrap().clone();
    let wanted = query.lines.unwrap_or(100) as usize;
    let lines: Vec<&str> = log.lines().collect();
    let start = lines.len().saturating_sub(wanted);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain")],
        lines[start..].join("\n"),
    )
        .into_response()
}

#[derive(Deserialize)]
struct DirectoryQuery {
    directory: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Deserialize)]
struct FileQuery {
    file: Option<String>,
}

#[derive(Deserialize)]
struct DownloadQuery {
    root: Option<String>,
    files: Option<String>,
    directory: Option<bool>,
}

#[derive(Deserialize)]
struct UploadQuery {
    directory: Option<String>,
    file: Option<String>,
}

#[derive(Deserialize)]
struct StatBody {
    root: String,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct CreateDirectoryBody {
    root: String,
    name: String,
}

/// Normalize a directory to a `/`-terminated absolute prefix.
fn dir_prefix(directory: &str) -> String {
    let trimmed = directory.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("{trimmed}/")
    }
}

fn entry_json(name: &str, is_dir: bool, size: u64) -> Value {
    json!({
        "name": name,
        "directory": is_dir,
        "file": !is_dir,
        "symlink": false,
        "virtual": false,
        "size": size,
        "size_physical": size,
        "mode": if is_dir { "rwxr-xr-x" } else { "rw-r--r--" },
        "mime": if is_dir { "inode/directory" } else { "text/plain" },
        "editable": !is_dir,
        "modified": "2026-01-01T00:00:00Z",
        "created": "2026-01-01T00:00:00Z"
    })
}

/// Immediate children of `directory`: directories first, then files, both sorted.
fn children_of(state: &MockState, directory: &str) -> Vec<Value> {
    let prefix = dir_prefix(directory);
    let mut directory_names: BTreeSet<String> = BTreeSet::new();
    let mut file_names: BTreeMap<String, u64> = BTreeMap::new();

    for known in state.dirs.lock().unwrap().iter() {
        let known = dir_prefix(known);
        if let Some(rest) = known.strip_prefix(&prefix)
            && !rest.is_empty()
        {
            let name = rest.trim_end_matches('/');
            if !name.contains('/') {
                directory_names.insert(name.to_string());
            }
        }
    }

    for (path, contents) in state.files.lock().unwrap().iter() {
        if let Some(rest) = path.strip_prefix(&prefix)
            && !rest.is_empty()
        {
            match rest.split_once('/') {
                Some((first, _)) => {
                    directory_names.insert(first.to_string());
                }
                None => {
                    file_names.insert(rest.to_string(), contents.len() as u64);
                }
            }
        }
    }

    let mut entries = Vec::new();
    for name in directory_names {
        entries.push(entry_json(&name, true, 0));
    }
    for (name, size) in file_names {
        entries.push(entry_json(&name, false, size));
    }
    entries
}

async fn files_list(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<DirectoryQuery>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("files.read") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to read files",
        );
    }

    let directory = query.directory.unwrap_or_else(|| "/".to_string());
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(100).clamp(1, 1000);

    // A directory that does not exist answers 404, like the real panel.
    let prefix = dir_prefix(&directory);
    let exists = directory == "/"
        || state.dirs.lock().unwrap().contains(&directory)
        || state
            .files
            .lock()
            .unwrap()
            .keys()
            .any(|path| path.starts_with(&prefix));
    if !exists {
        return error_body(StatusCode::NOT_FOUND, "directory not found");
    }

    let entries = children_of(&state, &directory);
    let total = entries.len() as i64;
    let start = ((page - 1) * per_page).max(0) as usize;
    let data: Vec<Value> = entries
        .into_iter()
        .skip(start)
        .take(per_page as usize)
        .collect();

    Json(json!({
        "is_filesystem_primary": true,
        "is_filesystem_writable": true,
        "is_filesystem_fast": false,
        "entries": { "total": total, "per_page": per_page, "page": page, "data": data },
        "uploads": []
    }))
    .into_response()
}

async fn files_stat(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<StatBody>,
) -> Response {
    state.record("POST", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    let prefix = dir_prefix(&body.root);
    let mut entries = Vec::new();
    for name in &body.files {
        let full = format!("{prefix}{name}");
        if let Some(contents) = state.files.lock().unwrap().get(&full) {
            entries.push(entry_json(name, false, contents.len() as u64));
        } else if state.dirs.lock().unwrap().contains(&full) {
            entries.push(entry_json(name, true, 0));
        }
    }
    Json(json!({ "entries": entries })).into_response()
}

async fn create_directory(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<CreateDirectoryBody>,
) -> Response {
    state.record("POST", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("files.create") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to create files",
        );
    }
    if body.root != "/" && !state.dirs.lock().unwrap().contains(&body.root) {
        return error_body(StatusCode::NOT_FOUND, "root directory not found");
    }
    let prefix = dir_prefix(&body.root);
    state
        .dirs
        .lock()
        .unwrap()
        .insert(format!("{prefix}{}", body.name));
    Json(json!({})).into_response()
}

async fn files_download(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<DownloadQuery>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("files.read-content") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to read file contents",
        );
    }

    let root = query.root.unwrap_or_else(|| "/".to_string());
    let name = query.files.unwrap_or_default();
    let path = format!("{}{name}", dir_prefix(&root));
    if query.directory.unwrap_or(false) || !state.files.lock().unwrap().contains_key(&path) {
        return error_body(StatusCode::NOT_FOUND, "file not found");
    }

    let url = format!(
        "{}/download/file?token=signed-token&path={}",
        own_base(&headers),
        percent_encode(&path)
    );
    Json(json!({ "url": url })).into_response()
}

async fn files_upload(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("files.create") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to upload files",
        );
    }
    Json(json!({ "url": format!("{}/upload/file?token=signed-token", own_base(&headers)) }))
        .into_response()
}

async fn files_contents(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<FileQuery>,
) -> Response {
    state.record("GET", &uri);
    if let Some(response) = check_auth(&headers) {
        return response;
    }
    if !state.allowed("files.read-content") {
        return error_body(
            StatusCode::FORBIDDEN,
            "you do not have permission to read file contents",
        );
    }
    let file = query.file.unwrap_or_default();
    match state.file_contents(&file) {
        Some(contents) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            contents,
        )
            .into_response(),
        None => error_body(StatusCode::NOT_FOUND, "file not found"),
    }
}

async fn node_download(State(state): State<Arc<MockState>>, uri: Uri) -> Response {
    state.record("GET", &uri);
    match query_param(&uri, "path").and_then(|path| state.file_contents(&path)) {
        Some(contents) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            contents,
        )
            .into_response(),
        None => error_body(StatusCode::NOT_FOUND, "file not found"),
    }
}

/// Read one percent-decoded query parameter.
fn query_param(uri: &Uri, name: &str) -> Option<String> {
    for pair in uri.query()?.split('&') {
        if let Some(value) = pair.strip_prefix(&format!("{name}=")) {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&value[index + 1..index + 3], 16)
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `HEAD` — report how many bytes the daemon already staged for this upload.
async fn node_upload_head(
    State(state): State<Arc<MockState>>,
    Query(query): Query<UploadQuery>,
) -> Response {
    let key = upload_key(&query);
    let staged = state
        .uploads
        .lock()
        .unwrap()
        .get(&key)
        .map(Vec::len)
        .unwrap_or(0);
    (
        StatusCode::OK,
        [(
            header::HeaderName::from_static("upload-offset"),
            staged.to_string(),
        )],
    )
        .into_response()
}

/// `PATCH` — append one chunk. Rejects a mismatched offset with `409`, and on
/// `Upload-Complete: ?1` commits the staged bytes into the mock filesystem.
async fn node_upload_patch(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Response {
    state.record("PATCH", &uri);
    state.patches.fetch_add(1, Ordering::SeqCst);

    let key = upload_key(&query);
    let offset: usize = headers
        .get("upload-offset")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim_start_matches('?').parse().ok())
        .unwrap_or(0);
    let complete = headers
        .get("upload-complete")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == "?1");

    let mut uploads = state.uploads.lock().unwrap();
    let staged = uploads.entry(key.clone()).or_default();
    if offset != staged.len() {
        let actual = staged.len();
        drop(uploads);
        return (
            StatusCode::CONFLICT,
            [(
                header::HeaderName::from_static("upload-offset"),
                actual.to_string(),
            )],
        )
            .into_response();
    }
    staged.extend_from_slice(&body);
    let new_offset = staged.len();
    let finished = staged.clone();
    if complete {
        uploads.remove(&key);
    }
    drop(uploads);

    if complete {
        let (directory, name) = key
            .split_once('\u{0}')
            .map(|(dir, name)| (dir.to_string(), name.to_string()))
            .unwrap_or_else(|| ("/".to_string(), "unknown".to_string()));
        let path = format!("{}{name}", dir_prefix(&directory));
        state.files.lock().unwrap().insert(path, finished);
    }

    (
        StatusCode::NO_CONTENT,
        [(
            header::HeaderName::from_static("upload-offset"),
            new_offset.to_string(),
        )],
    )
        .into_response()
}

fn upload_key(query: &UploadQuery) -> String {
    format!(
        "{}\u{0}{}",
        query.directory.clone().unwrap_or_else(|| "/".to_string()),
        query.file.clone().unwrap_or_default()
    )
}

// ------------------------------------------------------------------- harness

static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A writable scratch directory inside the crate's `target/` tree.
pub fn scratch_dir(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-scratch");
    let unique = format!(
        "{label}-{}-{}",
        std::process::id(),
        SCRATCH_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let dir = base.join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub struct Harness {
    pub server: CalagopusServer,
    pub state: Arc<MockState>,
    pub root: PathBuf,
    cleanup_dirs: Vec<PathBuf>,
}

impl Harness {
    /// Start a mock panel and point a server at it.
    pub async fn start(files: &[(&str, &[u8])], dirs: &[&str]) -> Self {
        let state = MockState::new(files, dirs);
        let base = serve(Arc::clone(&state)).await;
        let config = test_config(&base, scratch_dir("local"), false, Some(SERVER_NAME));
        Self::with_config(state, config)
    }

    pub fn with_config(state: Arc<MockState>, config: Config) -> Self {
        let cwd = config
            .allow_dirs
            .first()
            .cloned()
            .unwrap_or_else(|| scratch_dir("cwd"));
        Self::with_config_and_cwd(state, config, cwd)
    }

    pub fn with_config_and_cwd(state: Arc<MockState>, config: Config, cwd: PathBuf) -> Self {
        let root = config
            .allow_dirs
            .first()
            .cloned()
            .unwrap_or_else(|| cwd.clone());
        let mut cleanup_dirs = config.allow_dirs.clone();
        cleanup_dirs.push(cwd.clone());
        let client = PanelClient::new(&config).unwrap();
        let sandbox =
            LocalSandbox::with_cwd(&config.allow_dirs, config.allow_all_dir, cwd).unwrap();
        Self {
            server: CalagopusServer::new(client, config, sandbox),
            state,
            root,
            cleanup_dirs,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        for dir in &self.cleanup_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Bind a mock panel on a free port and return its base URL.
pub async fn serve(state: Arc<MockState>) -> String {
    let app = mock_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    base
}

pub fn test_config(
    base: &str,
    root: PathBuf,
    read_only: bool,
    default_server: Option<&str>,
) -> Config {
    Config {
        panel_url: base.to_string(),
        api_key: API_KEY.to_string(),
        timeout: std::time::Duration::from_secs(10),
        connect_timeout: std::time::Duration::from_secs(5),
        insecure_tls: false,
        allow_dirs: vec![root],
        auto_allow_cwd: false,
        allow_all_dir: false,
        read_only,
        verify_on_startup: true,
        default_server: default_server.map(str::to_string),
        // Small limits on purpose: >16 bytes forces the signed-URL download path, and
        // >8 bytes forces multi-chunk uploads.
        inline_download_limit: 16,
        max_transfer_files: 1000,
        upload_chunk_size: 8,
    }
}

pub fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn structured_of(result: &CallToolResult) -> Value {
    result.structured_content.clone().unwrap_or(Value::Null)
}

pub fn assert_ok(result: &CallToolResult) {
    assert_ne!(
        result.is_error,
        Some(true),
        "expected success but the tool reported an error:\n{}",
        text_of(result)
    );
}

pub fn assert_tool_error(result: &CallToolResult, expected: &str) {
    assert_eq!(
        result.is_error,
        Some(true),
        "expected a tool error but got:\n{}",
        text_of(result)
    );
    let text = text_of(result);
    assert!(
        text.contains(expected),
        "error message did not mention `{expected}`:\n{text}"
    );
}

pub fn parameters<T>(value: T) -> Parameters<T> {
    Parameters(value)
}
