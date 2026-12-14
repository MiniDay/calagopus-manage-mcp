[简体中文](introduction.zh.md)

# How calagopus-manage-mcp works

For developers, maintainers, and anyone curious about the internals. If you just want the
tools working, read [usage.md](usage.md) instead.

## What it is

A local MCP server that drives one **Calagopus** game server panel over that panel's client
API. It owns power state, the console, logs and files for one panel; it does not cover panel
administration (users, nodes, eggs, backups).

```
MCP client ──stdio──> calagopus-manage-mcp ──HTTPS──> Calagopus panel ──> Wings ──> game server
                            │
                            └── local disk (downloads / uploads)
```

It speaks MCP over **stdio**, so an MCP client launches it as a child process and talks to it
on stdin/stdout. Because stdout is the protocol channel, every diagnostic goes to **stderr**
(idle level `warn`, `CALAGOPUS_LOG` to change it). The binary never writes to stdout except
in the explicit CLI modes (`--help`, `--version`, `--check`, `--list-tools`).

## Safety model

Three independent layers, in decreasing order of importance:

1. **The API key's own permissions.** The panel enforces them; a key without `control.stop`
   cannot stop anything, whatever the agent asks for.
2. **`CALAGOPUS_READ_ONLY`** removes the three mutating tools from the catalogue entirely, so
   they do not even appear to the model.
3. **The local path sandbox.** After resolving symlinks and `..`, upload, download and log
   snapshot tools only access paths within the allowed directories (`CALAGOPUS_ALLOW_DIR`,
   defaulting to the MCP process's working directory when empty; `CALAGOPUS_AUTO_ALLOW_CWD=true`
   always includes `cwd`, and `CALAGOPUS_ALLOW_ALL_DIR=true` allows any directory). The allowlist
   is completely decoupled from relative path resolution, which always uses the process `cwd`. A
   refusal explains which directories are allowed and what `cwd` is.

Layers 1 and 2 protect the **remote server**; layer 3 is the only one that protects the
**machine the agent runs on**, against a prompt-injected agent uploading local secrets to the
server. Uploads and downloads still genuinely move data, and `kill` still risks data loss:
grant the key only the permissions you want an agent to hold.

## How this maps onto the panel API

Every endpoint was verified against the Calagopus panel source
(`backend/src/routes/api/client/servers/…`) and then exercised against a live panel behind an
HTTP/2 reverse proxy, including a full stop → start power cycle, a console command with
read-back, and a download → upload → re-download round trip verified by SHA-256.

| Purpose | Request |
| --- | --- |
| Auth | `Authorization: Bearer <key>` on `/api/client/…` |
| Account | `GET /api/client/account` |
| Servers | `GET /api/client/servers?search=&page=&per_page=&other=false` |
| One server | `GET /api/client/servers/{server}` |
| Live usage | `GET /api/client/servers/{server}/resources` |
| Power | `POST /api/client/servers/{server}/power` `{action}` |
| Command | `POST /api/client/servers/{server}/command` `{command}` |
| Logs | `GET /api/client/servers/{server}/logs?lines=` |
| Directory | `GET /api/client/servers/{server}/files/list?directory=&page=&per_page=` |
| Stat | `POST /api/client/servers/{server}/files/stat` `{root, files}` |
| Mkdir | `POST /api/client/servers/{server}/files/create-directory` `{root, name}` |
| Read file | `GET /api/client/servers/{server}/files/contents?file=` |
| Download URL | `GET /api/client/servers/{server}/files/download?root=&files=&directory=` → signed node URL |
| Upload URL | `GET /api/client/servers/{server}/files/upload` → signed node URL, then `HEAD`/`PATCH` |

Two things the panel does that are easy to get wrong:

* **`per_page` is capped at 100.** Larger values are rejected with
  `{"errors":["per_page: greater than 100"]}`.
* **Deleting is `POST /files/delete`**, not Pterodactyl's `DELETE`.

To re-read the contract at a later panel version:

```bash
git clone --filter=blob:none --no-checkout --depth 1 https://github.com/calagopus/panel.git panel-ref
cd panel-ref
git sparse-checkout set backend/src/routes frontend/src shared/src
git checkout main
```

## Design notes

**Startup is verified, because the alternative is a confusing first tool call.** The server
calls `GET /api/client/account` before it accepts a session and exits with code 2 when the
panel is unusable. A panel URL that redirects is called out by name: reqwest drops the
`Authorization` header when a request crosses origins, so `http://` in front of a proxy that
upgrades to `https://` produces a 401 that looks like a bad key.

**A restart needs two signals to be believed.** `restart` begins and ends in `running`, so a
single poll can see the old process and call it done — measured against a live panel, the
call used to return `settled: true` after 1.5 s with the uptime unchanged. It now requires the
server to have *cycled*: the reported state moved away from where it started, **or** the
uptime reset. Both live in the same `/resources` response, so the extra signal is free. A
panel that reports neither ends as `settled: false` with a note saying so, and the wait always
ends at its deadline (default 180 s, capped at 300), so a stuck panel cannot hold a call open.

**Console text is stripped of ANSI escapes by default.** The panel's live console carries the
colours the server wrote. `PanelClient::logs` strips CSI, OSC and charset sequences on the way
out; the helper is hand-written to keep the dependency list unchanged. `PanelClient::logs_raw`
is the same request without that step. Both log tools take `strip_ansi` (default true) and pick
the matching call, so an agent reading text gets clean output while a snapshot for local
analysis can keep the exact bytes when the caller asks for them.

**Snapshots use the same local sandbox as transfers.** `calagopus_server_snapshot_logs`
accepts an absolute `save_dir` (recommended) or a relative one resolved against the process
working directory (`cwd`, default `logs`). Both the directory and the final file path must stay
inside the configured allowed directories after `.`/`..` collapse and symlink resolution, and
writing through a symlink is refused. The server name is the only panel-supplied part of the
path, so it is reduced to a single safe component before the file name is built.

**Uploads resume.** They use the daemon's resumable protocol (`HEAD` for the current offset,
then chunked `PATCH` with `Upload-Offset` / `Upload-Length` / `Upload-Complete`), including
offset resynchronisation after a `409` and token refresh after a `401`.

**The allowlist and relative path base are decoupled.** `CALAGOPUS_ALLOW_DIR` (together with
`CALAGOPUS_AUTO_ALLOW_CWD` and `CALAGOPUS_ALLOW_ALL_DIR`) only controls which local directories
may be accessed, whereas the process working directory (`cwd`) only controls where relative
paths resolve from. When `CALAGOPUS_ALLOW_DIR` is unset or empty, `cwd` is automatically
treated as the allowed directory so transfers follow the active project when the client launches
the server in the project directory. The [usage guide](usage.md#where-local-paths-come-from)
describes each client's behavior and how to configure `CALAGOPUS_ALLOW_DIR` and
`CALAGOPUS_AUTO_ALLOW_CWD`. The obvious protocol-level fix — asking the client for its
`roots/list` — was **not** adopted: the MCP project deprecated roots in
[SEP-2577](https://modelcontextprotocol.io/seps/2577-deprecate-roots-sampling-and-logging) and
its migration guidance is to pass paths through server configuration instead, which is what
`CALAGOPUS_ALLOW_DIR` already is. Roots are also advisory rather than an access-control
mechanism, and do not exist on a 2026-07-28-era connection.

## Repository layout

```
calagopus-manage-mcp/
├── src/
│   ├── main.rs        stdio entry point, CLI modes, logging to stderr
│   ├── lib.rs         module wiring so integration tests can drive the real tools
│   ├── config.rs      environment parsing, `~` expansion and URL normalization
│   ├── error.rs       actionable error types
│   ├── panel/         HTTP client for /api/client: transport + account/servers/files/upload
│   ├── model/         wire types for panel and Wings responses (server/files/resources/…)
│   ├── transfer/      download and resumable-upload engines (download/upload/report)
│   ├── tools/         the ten MCP tools and their rendering (panel_info/servers/files/…)
│   ├── tree.rs        recursive listing and ASCII rendering
│   ├── localfs.rs     local path sandbox
│   ├── snapshot.rs    log snapshot paths, naming and the UTF-8 write
│   └── remotepath.rs  remote POSIX path handling
├── tests/
│   ├── common/        mock panel + node daemon and the harness, shared by every test file
│   ├── panel.rs  servers.rs  power.rs  commands_logs.rs  snapshot_logs.rs
│   ├── file_tree.rs  download.rs  upload.rs  registration.rs
│   └── protocol.rs    the MCP surface driven over an in-process duplex transport
├── scripts/
│   ├── smoke-test.py     drives the built exe over real MCP stdio
│   └── crates-mirror.mjs optional offline-build workaround
├── skills/SKILL.md       operating guide for the agent using the tools
├── docs/                 this documentation
└── examples/             ready-to-copy MCP client configuration
```

## Building from source

Requires a Rust toolchain (1.88+) and, on Windows, the MSVC build tools.

```powershell
cargo build --release      # target/release/calagopus-manage-mcp.exe
cargo test                 # unit tests + mock-panel integration tests
cargo clippy --all-targets
cargo fmt --all
python scripts/smoke-test.py
```

Notes for anyone reproducing the build:

* **Keep the checkout path ASCII.** MSVC's `cl.exe` fails with `D8050 … c1.dll` when the
  output path contains non-ASCII characters, which breaks any dependency that compiles C.
* **TLS uses `native-tls` (SChannel) on purpose.** It avoids that C-compilation dependency
  entirely, and it uses the Windows certificate store, so corporately installed or self-signed
  panel CAs are honoured without configuration.
* **`http2` must stay enabled in reqwest.** Panels are almost always behind nginx/Caddy/
  Cloudflare, which negotiate `h2` over ALPN; without the feature hyper-util panics with
  `http2 feature is not enabled` the moment a proxy selects it.
* **`scripts/crates-mirror.mjs`** is an optional local plain-HTTP mirror of crates.io. It is
  only needed in environments where SChannel itself is unavailable (a restricted token that
  makes cargo fail with `schannel: AcquireCredentialsHandle failed`), which makes cargo — a
  curl+SChannel client on Windows — unable to reach crates.io even though other programs can.
  Run it and point `.cargo/config.toml` at `sparse+http://127.0.0.1:8799/index/`.

## Testing

* `cargo test` runs the unit tests plus the integration suite under `tests/`. `tests/common/`
  starts a mock panel and node daemon with `axum` and holds a harness that points the real
  tool implementations at it, so the tool catalogue, transfers, power transitions, error
  mapping and the local sandbox all go through the actual HTTP contract rather than our own
  assumptions. The themed files call the tools directly; `tests/protocol.rs` additionally
  drives the real MCP surface over a `tokio::io::duplex` pipe with an rmcp client, covering
  tool registration, JSON Schema generation, `tools/call` dispatch and tool-level errors.
* `scripts/smoke-test.py` uses the Python standard library to drive the built binary over MCP
  stdio. It uses the mock panel by default. Pass `--panel-url` and `--api-key` to run the
  read-only checks against a real panel. Release CI uses Python 3.15.2.

## License

MIT — see [LICENSE](../LICENSE). Calagopus itself is a separate project (MIT) — see
[calagopus.com](https://calagopus.com) and [github.com/calagopus/panel](https://github.com/calagopus/panel).
