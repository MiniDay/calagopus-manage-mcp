//! End-to-end tests for every tool, driven against a mock Calagopus panel.
//!
//! The mock implements the exact routes, request shapes, response envelopes and error
//! bodies that the real panel was verified to use (`backend/src/routes/api/client/…`),
//! including the Wings-side resumable upload protocol. That makes these tests a check of
//! the HTTP contract rather than a check of our own assumptions:
//!
//! * every panel route rejects a missing or wrong `Authorization: Bearer` header, so a
//!   regression in authentication fails the suite;
//! * `/power` transitions `starting → running` asynchronously, so the power tool's wait
//!   loop has a genuine transition to observe;
//! * uploads go through `HEAD`/`PATCH` with `Upload-Offset` / `Upload-Complete`, and the
//!   signed URLs are derived from the request's own `Host` header, exactly as the real
//!   panel points clients at its node.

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

use calagopus_mcp::config::Config;
use calagopus_mcp::localfs::LocalSandbox;
use calagopus_mcp::panel::PanelClient;
use calagopus_mcp::tools::{
    CalagopusServer, CommandArgs, DownloadArgs, FilesTreeArgs, ListServersArgs, LogsArgs,
    PowerAction, PowerArgs, ServerArgs, UploadArgs,
};

const API_KEY: &str = "c7sp_test_key_0000000000000000000000000000000000";
const SERVER_UUID: &str = "123e4567-e89b-12d3-a456-426614174000";
const SERVER_SHORT: &str = "1a2b3c4d";
const SERVER_NAME: &str = "Survival";

// ------------------------------------------------------------------ mock panel

#[derive(Default)]
struct MockState {
    /// Remote files: absolute path -> contents.
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Remote directories that exist even when empty.
    dirs: Mutex<BTreeSet<String>>,
    /// In-flight resumable uploads: "directory\u{0}file" -> bytes staged so far.
    uploads: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Current power state reported by `/resources`.
    state: Mutex<String>,
    /// Console log text.
    log: Mutex<String>,
    /// Route labels that answer `403` instead of doing their job.
    denied: Mutex<BTreeSet<String>>,
    /// Every panel request seen, as "METHOD path".
    calls: Mutex<Vec<String>>,
    /// Every command the mock received.
    commands: Mutex<Vec<String>>,
    /// Every power action the mock received.
    power_actions: Mutex<Vec<String>>,
    /// Accept power actions without ever changing the reported state, standing in for a
    /// panel that has stopped updating it.
    power_stuck: Mutex<bool>,
    /// Restart so quickly that the wait loop never observes the state leave `running`, so
    /// only the reset uptime can give the restart away.
    fast_restart: Mutex<bool>,
    /// Uptime reported while the server is not offline.
    uptime_ms: Mutex<u64>,
    /// Number of `PATCH` chunks received.
    patches: AtomicU64,
}

impl MockState {
    fn new(files: &[(&str, &[u8])], dirs: &[&str]) -> Arc<Self> {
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

    fn deny(&self, label: &str) {
        self.denied.lock().unwrap().insert(label.to_string());
    }

    fn allowed(&self, label: &str) -> bool {
        !self.denied.lock().unwrap().contains(label)
    }

    fn file_contents(&self, path: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(path).cloned()
    }

    fn record(&self, method: &str, uri: &Uri) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{method} {}", uri.path()));
    }

    fn saw_path(&self, needle: &str) -> bool {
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

    let server = server_json();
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
fn scratch_dir(label: &str) -> PathBuf {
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

struct Harness {
    server: CalagopusServer,
    state: Arc<MockState>,
    root: PathBuf,
}

impl Harness {
    /// Start a mock panel and point a server at it.
    async fn start(files: &[(&str, &[u8])], dirs: &[&str]) -> Self {
        let state = MockState::new(files, dirs);
        let base = serve(Arc::clone(&state)).await;
        let config = test_config(&base, scratch_dir("local"), false, Some(SERVER_NAME));
        Self::with_config(state, config)
    }

    fn with_config(state: Arc<MockState>, config: Config) -> Self {
        let root = config.local_roots[0].clone();
        let client = PanelClient::new(&config).unwrap();
        let sandbox = LocalSandbox::new(&config.local_roots, false).unwrap();
        Self {
            server: CalagopusServer::new(client, config, sandbox),
            state,
            root,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Bind a mock panel on a free port and return its base URL.
async fn serve(state: Arc<MockState>) -> String {
    let app = mock_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    base
}

fn test_config(base: &str, root: PathBuf, read_only: bool, default_server: Option<&str>) -> Config {
    Config {
        panel_url: base.to_string(),
        api_key: API_KEY.to_string(),
        timeout: std::time::Duration::from_secs(10),
        connect_timeout: std::time::Duration::from_secs(5),
        insecure_tls: false,
        local_roots: vec![root],
        allow_any_local_path: false,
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

fn text_of(result: &CallToolResult) -> String {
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

fn structured_of(result: &CallToolResult) -> Value {
    result.structured_content.clone().unwrap_or(Value::Null)
}

fn assert_ok(result: &CallToolResult) {
    assert_ne!(
        result.is_error,
        Some(true),
        "expected success but the tool reported an error:\n{}",
        text_of(result)
    );
}

fn assert_tool_error(result: &CallToolResult, expected: &str) {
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

fn parameters<T>(value: T) -> Parameters<T> {
    Parameters(value)
}

// --------------------------------------------------------------------- tests

#[tokio::test]
async fn panel_info_reports_the_account_and_key() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness.server.panel_info().await.unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("testuser"), "missing username:\n{text}");
    assert!(text.contains("test@example.com"), "missing email:\n{text}");

    let structured = structured_of(&result);
    assert_eq!(structured["account"]["username"], "testuser");
    assert_eq!(structured["server_count"], 1);
    assert!(
        structured["api_key_hint"]
            .as_str()
            .unwrap()
            .starts_with("c7sp_tes"),
        "the key hint must not leak the whole key"
    );
}

#[tokio::test]
async fn a_wrong_api_key_is_reported_as_an_authentication_failure() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let mut config = test_config(&base, scratch_dir("wrongkey"), false, None);
    config.api_key = "c7sp_wrong_key_00000000000000000000000000000000".to_string();
    let harness = Harness::with_config(state, config);

    let result = harness.server.panel_info().await.unwrap();
    assert_tool_error(&result, "CALAGOPUS_API_KEY");
    assert!(
        text_of(&result).contains("401"),
        "the error should name the status:\n{}",
        text_of(&result)
    );
}

/// A panel URL that redirects makes reqwest drop the `Authorization` header, so the panel
/// answers 401 even though the key is fine. The error must name the redirect rather than
/// blaming the key — the mistake that produced the misleading 401 in production.
#[tokio::test]
async fn a_redirect_is_reported_as_a_redirect_not_a_wrong_key() {
    // The redirect target refuses the now-unauthenticated request.
    let target = Router::new().fallback(|| async {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "errors": ["missing authorization"] })),
        )
    });
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_base = format!("http://{}", target_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(target_listener, target).await;
    });

    // A different port is a different origin, so reqwest strips the header — the same thing
    // an http -> https upgrade behind a reverse proxy does in production.
    let location = format!("{target_base}/api/client/account");
    let entry = Router::new().fallback(move || {
        let location = location.clone();
        async move {
            Response::builder()
                .status(StatusCode::PERMANENT_REDIRECT)
                .header(header::LOCATION, location)
                .body(axum::body::Body::empty())
                .unwrap()
        }
    });
    let entry_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let entry_base = format!("http://{}", entry_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(entry_listener, entry).await;
    });

    let config = test_config(&entry_base, scratch_dir("redirect"), false, None);
    let client = PanelClient::new(&config).unwrap();

    let message = client.account().await.unwrap_err().to_string();
    assert!(
        message.contains("redirected"),
        "the error should explain the redirect:\n{message}"
    );
    assert!(
        message.contains(&target_base),
        "the error should name the redirect target:\n{message}"
    );
    assert!(
        !message.contains("Check CALAGOPUS_API_KEY"),
        "the error must not blame the key:\n{message}"
    );
}

/// The redirect explanation is only for a genuine failure; a redirect that still succeeds
/// (same origin, so the header survives) must not be reported as a problem.
#[tokio::test]
async fn lists_servers_and_resolves_them_by_name() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .list_servers(parameters(ListServersArgs {
            search: None,
            page: None,
            per_page: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains(SERVER_NAME));
    assert!(text_of(&result).contains("25565"));

    // The default server is configured by name, so status must resolve it through the
    // name lookup rather than the UUID route.
    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains(SERVER_NAME));

    // A short identifier works too.
    let result = harness
        .server
        .server_status(parameters(ServerArgs {
            server: Some(SERVER_SHORT.to_string()),
        }))
        .await
        .unwrap();
    assert_ok(&result);
}

#[tokio::test]
async fn unknown_servers_produce_a_helpful_error() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_status(parameters(ServerArgs {
            server: Some("no-such-server".to_string()),
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "no server matches");
}

#[tokio::test]
async fn missing_server_argument_explains_the_alternative() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let config = test_config(&base, scratch_dir("nodefault"), false, None);
    let harness = Harness::with_config(state, config);

    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_tool_error(&result, "calagopus_list_servers");
    assert!(text_of(&result).contains("CALAGOPUS_DEFAULT_SERVER"));
}

#[tokio::test]
async fn status_reports_live_usage() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("running"), "missing state:\n{text}");
    assert!(text.contains("memory"), "missing memory:\n{text}");
    assert!(text.contains("MiB"), "missing usage:\n{text}");
    assert!(
        text.contains("10.0.0.5:25565"),
        "missing allocation:\n{text}"
    );

    let structured = structured_of(&result);
    assert_eq!(structured["state"], "running");
    assert_eq!(structured["resources"]["network"]["rx_bytes"], 1_048_576);
    assert!(
        structured["missing_capabilities"]
            .as_array()
            .unwrap()
            .is_empty(),
        "all permissions were granted, so nothing should be missing"
    );
}

#[tokio::test]
async fn power_waits_until_the_server_reaches_the_expected_state() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Start,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["action"], "start");
    assert_eq!(
        structured["settled"],
        true,
        "the wait loop should have observed the async transition:\n{}",
        text_of(&result)
    );
    assert_eq!(structured["state_after"], "running");
    assert_eq!(
        harness.state.power_actions.lock().unwrap().clone(),
        vec!["start".to_string()]
    );
}

#[tokio::test]
async fn power_reports_the_action_it_actually_sent() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Stop,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(structured_of(&result)["settled"], true);
    assert_eq!(
        harness.state.power_actions.lock().unwrap().clone(),
        vec!["stop".to_string()]
    );
}

/// A restart begins and ends in `running`, so the tool must observe the state actually move
/// before it calls the restart done — otherwise the pre-restart process looks like success.
#[tokio::test]
async fn restart_settles_only_once_the_state_has_moved() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["state_before"], "running");
    assert_eq!(structured["state_after"], "running");
    assert_eq!(structured["settled"], true, "{}", text_of(&result));
    assert!(
        structured["waited_ms"].as_u64().unwrap() >= 1_500,
        "the restart must not settle on the stale pre-restart `running`:\n{}",
        text_of(&result)
    );
}

/// The panel accepts the restart but never updates the state. The wait must end at its
/// deadline with an honest "not confirmed", and must still return rather than stall.
#[tokio::test]
async fn a_restart_is_not_settled_when_the_panel_never_updates_the_state() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();
    *harness.state.power_stuck.lock().unwrap() = true;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(2),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["settled"], false, "{}", text_of(&result));
    assert_eq!(structured["state_after"], "running");
    assert!(
        text_of(&result).contains("reported neither"),
        "the note should name the panel as the reason:\n{}",
        text_of(&result)
    );
    assert!(
        structured["waited_ms"].as_u64().unwrap() < 10_000,
        "a stuck panel must not hold the call open:\n{}",
        text_of(&result)
    );
}

/// The restart comes back faster than the poll interval, so the state is never seen to
/// change. The reset uptime must still be enough to confirm it.
#[tokio::test]
async fn a_reset_uptime_confirms_a_restart_the_state_never_shows() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();
    *harness.state.fast_restart.lock().unwrap() = true;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["state_before"], "running");
    assert_eq!(structured["state_after"], "running");
    assert_eq!(
        structured["settled"],
        true,
        "the reset uptime alone should confirm the restart:\n{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn a_missing_permission_is_named_in_the_error() {
    let harness = Harness::start(&[], &["/"]).await;
    harness.state.deny("control.console");

    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "list".to_string(),
            read_back_lines: None,
            read_back_delay_ms: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "control.console");
}

#[tokio::test]
async fn commands_can_read_the_console_back() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "list".to_string(),
            read_back_lines: Some(5),
            read_back_delay_ms: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("> list"), "console tail missing:\n{text}");
    assert!(
        text.contains("2 of a max of 20 players"),
        "the command's answer is missing:\n{text}"
    );
    assert_eq!(
        harness.state.commands.lock().unwrap().clone(),
        vec!["list".to_string()]
    );
}

#[tokio::test]
async fn empty_commands_are_rejected_without_calling_the_panel() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "   \n".to_string(),
            read_back_lines: None,
            read_back_delay_ms: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "empty");
    assert!(harness.state.commands.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logs_are_returned_as_a_tail() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.log.lock().unwrap() = (1..=500)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let result = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(3),
            max_chars: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    let content = structured["content"].as_str().unwrap();
    assert!(
        content.contains("line 500"),
        "expected the newest lines:\n{content}"
    );
    assert!(
        content.contains("line 498"),
        "expected exactly three lines:\n{content}"
    );
    assert!(
        !content.contains("line 497"),
        "expected only three lines:\n{content}"
    );
    assert_eq!(structured["lines_returned"], 3);
    assert_eq!(structured["truncated"], false);
}

#[tokio::test]
async fn logs_are_truncated_to_the_character_budget() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.log.lock().unwrap() = "x".repeat(5_000);

    let result = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(1000),
            max_chars: Some(100),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["truncated"], true);
    assert_eq!(structured["content"].as_str().unwrap().len(), 100);
    assert!(text_of(&result).contains("older output omitted"));
}

#[tokio::test]
async fn file_tree_renders_nested_directories() {
    let harness = Harness::start(
        &[
            ("/server.jar", b"jar"),
            ("/plugins/config.yml", b"enabled: true"),
            ("/plugins/essentials/data.yml", b"data"),
        ],
        &["/", "/plugins", "/plugins/essentials", "/world"],
    )
    .await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(4),
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    for expected in [
        "plugins/",
        "server.jar",
        "config.yml",
        "essentials/",
        "data.yml",
        "world/",
    ] {
        assert!(
            text.contains(expected),
            "tree is missing `{expected}`:\n{text}"
        );
    }
    assert!(
        structured_of(&result)["entry_count"].as_u64().unwrap() >= 6,
        "entry count looks wrong:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_respects_the_depth_limit() {
    let harness = Harness::start(
        &[("/a/b/c/deep.txt", b"deep")],
        &["/", "/a", "/a/b", "/a/b/c"],
    )
    .await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(2),
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("a/"), "first level missing:\n{text}");
    assert!(text.contains("b/"), "second level missing:\n{text}");
    assert!(
        !text.contains("deep.txt"),
        "depth limit was ignored:\n{text}"
    );
    assert!(
        text.contains("not expanded because `depth` is 2"),
        "the depth note is missing:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_can_skip_files() {
    let harness = Harness::start(&[("/server.jar", b"jar")], &["/", "/world"]).await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(2),
            max_entries: None,
            include_files: Some(false),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("world/"));
    assert!(
        !text.contains("server.jar"),
        "files should be hidden:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_reports_a_missing_directory_as_an_error() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: Some("/nope".to_string()),
            depth: None,
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "404");
}

#[tokio::test]
async fn downloads_a_small_file_through_the_contents_endpoint() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"hello"
    );
    assert!(
        harness.state.saw_path("/files/contents"),
        "expected the inline endpoint to be used"
    );
}

#[tokio::test]
async fn downloads_a_large_file_through_the_signed_node_url() {
    let payload = vec![b'z'; 4096];
    let harness = Harness::start(&[("/big.bin", payload.as_slice())], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/big.bin".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("big.bin")).unwrap(),
        payload
    );
    assert!(
        harness.state.saw_path("/files/download"),
        "expected the signed-URL path to be used"
    );
    assert!(
        harness.state.saw_path("/download/file"),
        "the signed URL should have been fetched from the node endpoint"
    );
}

#[tokio::test]
async fn downloads_a_directory_preserving_structure() {
    let harness = Harness::start(
        &[
            ("/world/level.dat", b"level"),
            ("/world/region/r.0.0.mca", b"region"),
            ("/server.properties", b"motd=hi"),
        ],
        &["/", "/world", "/world/region"],
    )
    .await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/world".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert!(harness.root.join("world/level.dat").exists());
    assert_eq!(
        std::fs::read(harness.root.join("world/region/r.0.0.mca")).unwrap(),
        b"region"
    );
    // A sibling outside the requested directory must not be pulled in.
    assert!(!harness.root.join("server.properties").exists());
}

#[tokio::test]
async fn downloads_into_an_explicit_target_path() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    // A path that is neither an existing directory nor slash-terminated is used verbatim,
    // and its parent folders are created.
    let target = harness.root.join("backups").join("copy.txt");
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(target.display().to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );

    // A slash-terminated path is a destination directory, so the remote file name is kept.
    let directory = harness.root.join("into");
    let with_separator = format!("{}{}", directory.display(), std::path::MAIN_SEPARATOR);
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(with_separator),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(directory.join("motd.txt")).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn downloads_skip_existing_files_unless_overwrite_is_set() {
    let harness = Harness::start(&[("/motd.txt", b"remote")], &["/"]).await;
    std::fs::write(harness.root.join("motd.txt"), b"local").unwrap();

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"local",
        "an existing local file must be left alone by default"
    );
    assert!(text_of(&result).contains("skipped"));

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: Some(true),
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"remote"
    );
}

#[tokio::test]
async fn downloads_into_a_folder_that_does_not_exist_yet() {
    // `--local_path <folder>` is how "download into this directory" is normally written.
    // The folder name has no extension, so it must be created and the file placed inside,
    // not turned into a file named after the folder.
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;
    let destination = harness.root.join("backups");

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(destination.display().to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert!(
        destination.is_dir(),
        "expected a directory:\n{}",
        text_of(&result)
    );
    assert_eq!(
        std::fs::read(destination.join("motd.txt")).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn transfer_results_carry_machine_readable_counts() {
    let harness = Harness::start(&[("/a.txt", b"a"), ("/b.txt", b"b")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/world".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    // /world does not exist, so this fails as a whole; use a real directory instead.
    assert!(result.is_error == Some(true));

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    let structured = structured_of(&result);
    assert_eq!(structured["files_done"], 2, "{}", text_of(&result));
    assert_eq!(structured["files_skipped"], 0);
    assert_eq!(structured["files_failed"], 0);
    assert_eq!(structured["bytes"], 2);
    assert_eq!(structured["outcomes"].as_array().unwrap().len(), 2);

    // A second pass must report both files as skipped rather than failing them.
    let again = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&again);
    let structured = structured_of(&again);
    assert_eq!(structured["files_done"], 0);
    assert_eq!(structured["files_skipped"], 2, "{}", text_of(&again));
    assert_eq!(structured["files_failed"], 0);
}

#[tokio::test]
async fn dry_run_downloads_write_nothing() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: Some(true),
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains("dry run"));
    assert!(!harness.root.join("motd.txt").exists());
}

#[tokio::test]
async fn download_refuses_paths_outside_the_local_sandbox() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;
    let outside = if cfg!(windows) {
        "C:\\Windows\\Temp\\calagopus-escape.txt"
    } else {
        "/tmp/calagopus-escape.txt"
    };

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(outside.to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "outside the allowed area");
}

#[tokio::test]
async fn download_refuses_a_missing_remote_path() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/nope.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "does not exist on this server");
}

#[tokio::test]
async fn uploads_a_file_in_multiple_chunks() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("local.bin");
    let payload: Vec<u8> = (0..50u8).collect();
    std::fs::write(&source, &payload).unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        payload,
        "the reassembled upload does not match the local file"
    );
    // 50 bytes at an 8-byte chunk size must take more than one request.
    assert!(
        harness.state.patches.load(Ordering::SeqCst) >= 7,
        "expected chunked uploads, saw {} PATCH request(s)",
        harness.state.patches.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn uploads_an_empty_file() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("empty.txt");
    std::fs::write(&source, b"").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/empty.txt").unwrap(),
        Vec::<u8>::new()
    );
}

#[tokio::test]
async fn uploads_a_directory_and_creates_missing_remote_directories() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("cfg");
    std::fs::create_dir_all(source.join("nested/deeper")).unwrap();
    std::fs::write(source.join("server.properties"), b"motd=hi").unwrap();
    std::fs::write(source.join("nested/deeper/file.txt"), b"deep").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/config".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert_eq!(
        harness.state.file_contents("/config/cfg/server.properties"),
        Some(b"motd=hi".to_vec()),
        "upload report:\n{}",
        text_of(&result)
    );
    assert_eq!(
        harness
            .state
            .file_contents("/config/cfg/nested/deeper/file.txt"),
        Some(b"deep".to_vec()),
        "upload report:\n{}",
        text_of(&result)
    );

    let created: Vec<String> = harness.state.dirs.lock().unwrap().iter().cloned().collect();
    for expected in [
        "/config",
        "/config/cfg",
        "/config/cfg/nested",
        "/config/cfg/nested/deeper",
    ] {
        assert!(
            created.contains(&expected.to_string()),
            "expected `{expected}` to be created, got {created:?}"
        );
    }
}

#[tokio::test]
async fn uploads_skip_existing_remote_files_unless_overwrite_is_set() {
    let harness = Harness::start(&[("/local.bin", b"remote-original")], &["/"]).await;
    let source = harness.root.join("local.bin");
    std::fs::write(&source, b"new-local").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        b"remote-original",
        "an existing remote file must be untouched by default"
    );
    assert!(text_of(&result).contains("skipped"));

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: Some(true),
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        b"new-local"
    );
}

#[tokio::test]
async fn dry_run_uploads_write_nothing() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("local.bin");
    std::fs::write(&source, b"payload").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: Some(true),
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains("dry run"));
    assert!(harness.state.file_contents("/local.bin").is_none());
    assert_eq!(harness.state.patches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn upload_refuses_paths_outside_the_local_sandbox() {
    let harness = Harness::start(&[], &["/"]).await;
    let outside = if cfg!(windows) {
        "C:\\Windows\\win.ini".to_string()
    } else {
        "/etc/hostname".to_string()
    };

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: outside,
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "outside the allowed area");
}

#[tokio::test]
async fn read_only_mode_hides_the_write_tools() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let config = test_config(&base, scratch_dir("readonly"), true, None);
    let harness = Harness::with_config(state, config);
    let names = harness.server.tool_names();

    assert!(names.contains(&"calagopus_panel_info".to_string()));
    assert!(names.contains(&"calagopus_server_status".to_string()));
    assert!(names.contains(&"calagopus_server_logs".to_string()));
    assert!(names.contains(&"calagopus_server_download".to_string()));
    assert!(!names.contains(&"calagopus_server_power".to_string()));
    assert!(!names.contains(&"calagopus_server_command".to_string()));
    assert!(!names.contains(&"calagopus_server_upload".to_string()));
}

#[tokio::test]
async fn every_tool_is_registered_in_writable_mode() {
    let harness = Harness::start(&[], &["/"]).await;
    let names = harness.server.tool_names();
    for expected in [
        "calagopus_panel_info",
        "calagopus_list_servers",
        "calagopus_server_status",
        "calagopus_server_power",
        "calagopus_server_command",
        "calagopus_server_logs",
        "calagopus_server_files_tree",
        "calagopus_server_download",
        "calagopus_server_upload",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing {expected} in {names:?}"
        );
    }
}
