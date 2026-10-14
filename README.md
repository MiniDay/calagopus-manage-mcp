# calagopus-mcp

A local MCP server that lets an AI agent drive a **Calagopus** game server panel: power
control, console commands, live status, log tails, file browsing, and download/upload
between the machine running the agent and the server.

It is a single self-contained `.exe` (no Node, Python, or DLLs needed) and speaks MCP over
**stdio**, so an MCP client launches it as a child process. Everything is configured with
two environment variables — the panel URL and an API key.

```
MCP client ──stdio──> calagopus-mcp.exe ──HTTPS──> Calagopus panel ──> Wings ──> game server
                              │
                              └── local disk (downloads / uploads)
```

## Tools

| Tool | What it does |
| --- | --- |
| `calagopus_panel_info` | Verifies the URL and API key, reports the account, how many servers the key can see, and where local files may live. Call this first when something fails. |
| `calagopus_list_servers` | Lists accessible servers with name, UUID, short id, node, allocation and limits — the way to discover the `server` argument. |
| `calagopus_server_status` | Power state, live CPU/memory/disk/network usage, uptime, limits, node, allocation, and which actions the key is allowed to perform. |
| `calagopus_server_power` | `start` / `stop` / `restart` / `kill`, then waits for the server to actually reach the expected state and reports what it observed. |
| `calagopus_server_command` | Sends one console line, optionally waiting and reading the last console lines back so the command's reply is visible. |
| `calagopus_server_logs` | Tail of the console log (1–1000 lines), with a character budget so a huge log cannot flood the context. |
| `calagopus_server_files_tree` | Remote directory tree with sizes, depth and entry limits. |
| `calagopus_server_download` | Downloads a file or a whole directory (structure preserved) to a local directory. Supports `dry_run`. |
| `calagopus_server_upload` | Uploads a local file or directory, creating missing remote directories. Supports `dry_run`. |

Every tool returns a readable text block **and** the same data as structured content.

## Quick start

### 1. Create an API key

In the panel: **Account → API Keys → Create**. Grant only what the agent should be able to
do. The key value is shown exactly once.

| Capability | Permission | Used by |
| --- | --- | --- |
| See the server list | `servers.read` (user) | `calagopus_list_servers` |
| Start | `control.start` | `calagopus_server_power` |
| Stop / kill | `control.stop` | `calagopus_server_power` |
| Restart | `control.restart` | `calagopus_server_power` |
| Send console commands | `control.console` | `calagopus_server_command` |
| Read the console / logs | `control.read-console` | `calagopus_server_logs`, command read-back |
| Browse files | `files.read` | `calagopus_server_files_tree`, transfers |
| Read file contents | `files.read-content` | `calagopus_server_download` |
| Create files / upload / mkdir | `files.create` | `calagopus_server_upload` |

Keys are 48 characters: `c7sp_` followed by 43 characters.

### 2. Put the executable somewhere permanent

`calagopus-mcp.exe` has no dependencies — copy it anywhere, e.g.
`C:\Tools\calagopus-mcp\calagopus-mcp.exe`. Avoid paths with non-ASCII characters if you
also intend to build from source (see *Building from source*).

### 3. Configure your MCP client

**DeepSeek Harness** — add to the profile patch (`~/.dsh/profiles/<profile>/cordis.patch.yml`):

```yaml
- insert:
    - id: mcp-calagopus
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: calagopus
        transport: stdio
        command: C:\Tools\calagopus-mcp\calagopus-mcp.exe
        args: []
        env:
          CALAGOPUS_URL: https://panel.example.com
          # Read the secret from the environment so it stays out of the config file.
          CALAGOPUS_API_KEY: !!js process.env.CALAGOPUS_API_KEY
          # The sandbox for local file paths. Everything outside it is refused.
          CALAGOPUS_LOCAL_ROOT: D:\Minecraft
        # Default is 60s; raise it so long downloads and uploads are not cut off.
        toolCallTimeoutMs: 600000
        failOnStartupError: true
```

The tools then appear as `mcp__calagopus__calagopus_server_status` and so on.

**Clients using the `mcpServers` JSON shape** (Claude Code, Cursor, Cline, …):

```json
{
  "mcpServers": {
    "calagopus": {
      "command": "C:\\Tools\\calagopus-mcp\\calagopus-mcp.exe",
      "args": [],
      "env": {
        "CALAGOPUS_URL": "https://panel.example.com",
        "CALAGOPUS_API_KEY": "c7sp_...",
        "CALAGOPUS_LOCAL_ROOT": "D:\\Minecraft"
      }
    }
  }
}
```

`examples/` in this repo contains both files ready to copy.

### 4. Verify

```powershell
calagopus-mcp.exe --check
```

```
panel URL      https://panel.example.com
api key        c7sp_abc… (48 chars)
local root     D:\Minecraft
write tools    enabled

OK  authenticated as youruser <you@example.com>
OK  3 server(s) visible to this key
      - Survival (1a2b3c4d)  node=node-1
```

Then ask the agent to run `calagopus_panel_info`, or run the full smoke test:

```powershell
node scripts/smoke-test.mjs --exe dist\calagopus-mcp.exe
node scripts/smoke-test.mjs --exe dist\calagopus-mcp.exe --panel-url https://panel.example.com --api-key c7sp_...
```

The first form drives the binary over real MCP stdio against a built-in mock panel and
checks 49 behaviours including transfers. The second runs the read-only tools against your
real panel; add `--server Survival` to include status, logs, the file tree and dry-run
transfers. Nothing is written and no power action is sent in that mode.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `CALAGOPUS_URL` | **required** | Panel base URL. `https://`, a bare host, a trailing `/` and a trailing `/api` are all normalized. |
| `CALAGOPUS_API_KEY` | **required** | A key from Account → API Keys. |
| `CALAGOPUS_LOCAL_ROOT` | the process working directory | Directories this tool may read and write, separated by `;` (e.g. `D:\Minecraft;Z:\VibeProjects`). Relative local paths resolve against the first one. |
| `CALAGOPUS_ALLOW_ANY_LOCAL_PATH` | `false` | Drops the local path sandbox entirely. Only for a machine you fully trust the agent on. |
| `CALAGOPUS_DEFAULT_SERVER` | – | Server used when a tool call omits `server`. |
| `CALAGOPUS_READ_ONLY` | `false` | Hides `calagopus_server_power`, `calagopus_server_command` and `calagopus_server_upload`, so the agent cannot change anything. |
| `CALAGOPUS_SKIP_STARTUP_CHECK` | `false` | Start even when the panel cannot be reached or the key is refused. By default startup verifies the panel and exits with an error instead. |
| `CALAGOPUS_TIMEOUT_MS` | `30000` | Per-request timeout for ordinary API calls. |
| `CALAGOPUS_CONNECT_TIMEOUT_MS` | `15000` | Connection timeout; also the inactivity limit on a stalled transfer. |
| `CALAGOPUS_INSECURE_TLS` | `false` | Accept self-signed or otherwise invalid certificates. |
| `CALAGOPUS_INLINE_DOWNLOAD_LIMIT_BYTES` | `33554432` | Files up to this size use the single-request `files/contents` path; larger ones use the node's signed download URL. |
| `CALAGOPUS_UPLOAD_CHUNK_BYTES` | `8388608` | Resumable upload chunk size (64 KiB – 95 MiB). |
| `CALAGOPUS_MAX_TRANSFER_FILES` | `5000` | Default cap on files per transfer. |
| `CALAGOPUS_LOG` | `warn` | Log level written to **stderr** (stdout carries the protocol). |

## Behaviour worth knowing
* **Startup is verified.** Before it serves a session the server calls the panel's account
  endpoint, so an unreachable panel or a refused key aborts with exit code 2 and an
  explanation, instead of surfacing on the agent's first tool call. A panel URL that
  redirects — typically `http://` behind a proxy that upgrades to `https://` — is reported
  by name, because credentials are not resent across a redirect. `CALAGOPUS_SKIP_STARTUP_CHECK=true`
  opts out.
* **`server` accepts a name.** Full UUID, eight-character short id, or the exact server name
  (case-insensitive) all work. `calagopus_list_servers` shows the candidates, and an
  ambiguous name produces an error listing them.
* **Power actions wait.** `wait_seconds` defaults to 180 (3 minutes) and is capped at 300.
  The result's `settled` field says whether the expected state was observed; `settled: false`
  means the transition was still running, not that the request failed. The wait always ends at
  its deadline, so a panel that stops updating its state cannot stall a tool call. A `restart`
  is only reported as settled once the server has shown that it cycled — its reported state
  moved away from where it started, or its uptime reset. A panel that reports neither the whole
  time ends as `settled: false` with a note saying so, rather than as a false success.
* **Logs are bounded twice.** The panel caps at 1000 lines; `max_chars` (default 20000)
  keeps the *newest* characters when the tail is longer, so a chatty server cannot swallow
  the context window. Terminal colour codes are stripped from console text.
* **A console command needs a running server.** The panel refuses `/command` when the server
  is not running, and the error says so instead of leaving a bare server error.
* **Directory transfers mirror structure**, like `scp -r`: downloading `/plugins` into
  `D:\out` writes `D:\out\plugins\…`; uploading `D:\cfg\plugins` with `remote_path: "/"`
  writes `/plugins/…`.
* **`local_path` for a single file** is the exact target name when it already exists, ends
  with a separator, or carries a file extension. A path that does not exist and has no
  extension (`D:\backups`) is treated as the destination folder and the remote file name is
  kept, so "download this into that folder" behaves the way it reads.
* **Nothing is overwritten by default.** Existing local files are skipped on download and
  existing remote files are skipped on upload, with a per-file report. Pass
  `overwrite: true` to replace them.
* **Transfer results are machine-readable.** `files_done`, `files_skipped`, `files_failed`
  and `bytes` are counters, and `outcomes` holds one entry per file with its own status and
  error text — no need to parse the summary line.
* **`permissions: ["*"]`** — the panel reports a wildcard for a key that is not
  permission-restricted (typically an administrator's). It grants everything, so
  `calagopus_server_status` reports no missing capabilities for it.
* **`dry_run: true`** lists exactly what would move, without touching either side.
* **Uploads resume.** They use the daemon's resumable protocol (`HEAD` for the current
  offset, then chunked `PATCH` with `Upload-Offset` / `Upload-Length` / `Upload-Complete`),
  including offset resynchronisation after a `409` and token refresh after a `401`.
* **Deleted/renamed remote paths are refused.** Any `..` segment in a remote path is
  rejected rather than resolved.

## Safety model

Three independent layers, in decreasing order of importance:

1. **The API key's own permissions.** The panel enforces them; a key without
   `control.stop` cannot stop anything, whatever the agent asks for.
2. **`CALAGOPUS_READ_ONLY`** removes the three mutating tools from the catalogue entirely,
   so they do not even appear to the model.
3. **The local path sandbox.** Download and upload paths are checked against
   `CALAGOPUS_LOCAL_ROOT` after resolving symlinks and `..`, so the agent cannot read
   `C:\Users\…\.ssh` or write outside the directory you chose. A refusal explains which
   directories are allowed.

Uploads and downloads still genuinely move data, and `kill` still risks data loss. Grant
the key only the permissions you want an agent to hold.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| `CALAGOPUS_API_KEY is not set` (exit 2) | The `env` block did not reach the process. In DSH, the child environment is scrubbed of credential-shaped variables, so `CALAGOPUS_*` must be listed explicitly under `config.env`. |
| `cannot use the Calagopus panel` (exit 2) | Startup verification failed; the message names the cause (unreachable, refused key, redirect). Fix the URL/key, or set `CALAGOPUS_SKIP_STARTUP_CHECK=true` to start anyway. |
| A 401 that mentions a redirect | `CALAGOPUS_URL` redirects (usually `http://` upgrading to `https://`) and the Authorization header was dropped on the way; set `CALAGOPUS_URL` to the redirect target, including its scheme. |
| HTTP 401 | Key is wrong, expired, or disabled. Keys are shown once; recreate if unsure. `--check` prints the first characters so you can compare. |
| HTTP 403 naming a permission | The key is valid but lacks that server permission. Edit the key and grant it. |
| HTTP 404 `server not found` | Wrong UUID/name, or the key has no access to that server. |
| HTTP 409 `server is unavailable` | The server is suspended, installing, or transferring. |
| HTTP 429 | Panel rate limit; wait and retry. |
| `could not reach the Calagopus panel` | Wrong URL, or the machine cannot reach it. Behind a proxy, set `NO_PROXY` for your panel host. |
| Panic mentioning `http2 feature is not enabled` | Should not occur in a released build. Panels behind nginx/Caddy/Cloudflare negotiate `h2` over ALPN, so the binary is compiled with the `http2` reqwest feature; the panic only reappears if you build from source after removing it. |
| Self-signed certificate error | Set `CALAGOPUS_INSECURE_TLS=true`, or install the panel's CA in the Windows certificate store. |
| Downloads work but uploads fail with 413 | The node's `api.upload_limit` (default 100 MiB) rejected the file. Raise it, or use SFTP for very large files. |
| A tool call times out on a big transfer | Raise the client's per-call timeout (`toolCallTimeoutMs` in DSH; default 60 s). |
| `local path … is outside the allowed area` | Expected. Set `CALAGOPUS_LOCAL_ROOT` to the directory you want the agent to work in. |

## Building from source

Requires a Rust toolchain (1.88+) and, on Windows, the MSVC build tools.

```powershell
cargo build --release      # target/release/calagopus-mcp.exe
cargo test                 # 31 unit tests + 33 mock-panel integration tests
cargo clippy --all-targets
node scripts/smoke-test.mjs
```

Notes for anyone reproducing the build:

* **Keep the checkout path ASCII.** MSVC's `cl.exe` fails with `D8050 … c1.dll` when the
  output path contains non-ASCII characters, which breaks any dependency that compiles C.
* **TLS uses `native-tls` (SChannel) on purpose.** It avoids that C-compilation dependency
  entirely, and it uses the Windows certificate store, so corporately installed or
  self-signed panel CAs are honoured without configuration.
* **`scripts/crates-mirror.mjs`** is an optional local plain-HTTP mirror of crates.io. It is
  only needed in environments where SChannel itself is unavailable (a restricted token that
  makes cargo fail with `schannel: AcquireCredentialsHandle failed`), which makes cargo — a
  curl+SChannel client on Windows — unable to reach crates.io even though other programs can.
  Run it and point `.cargo/config.toml` at `sparse+http://127.0.0.1:8799/index/`.

## How this maps onto the panel API

Every endpoint was verified against the Calagopus panel source
(`backend/src/routes/api/client/servers/…`) and then exercised against a live panel behind
an HTTP/2 reverse proxy, including a full stop → start power cycle, a console command with
read-back, and a download → upload → re-download round trip verified by SHA-256.

| Purpose | Request |
| --- | --- |
| Auth | `Authorization: Bearer <key>` on `/api/client/…` |
| Account | `GET /api/client/account` |
| Servers | `GET /api/client/servers?search=&page=&per_page=` |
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

To re-read the contract at a later panel version:

```bash
git clone --filter=blob:none --no-checkout --depth 1 https://github.com/calagopus/panel.git panel-ref
cd panel-ref
git sparse-checkout set backend/src/routes frontend/src shared/src
git checkout main
```

## Repository layout

```
calagopus-mcp/
├── src/
│   ├── main.rs        stdio entry point, CLI modes, logging to stderr
│   ├── lib.rs         module wiring so integration tests can drive the real tools
│   ├── config.rs      environment parsing and URL normalization
│   ├── panel.rs       HTTP client for /api/client (auth, error mapping, transfers)
│   ├── model.rs       wire types for panel and Wings responses
│   ├── transfer.rs    download and resumable-upload engines
│   ├── tree.rs        recursive listing and ASCII rendering
│   ├── localfs.rs     local path sandbox
│   ├── remotepath.rs  remote POSIX path handling
│   ├── error.rs       actionable error types
│   └── tools.rs       the nine MCP tools and their rendering
├── tests/mock_panel.rs   integration tests against a mock panel + node daemon
├── scripts/
│   ├── smoke-test.mjs    drives the built exe over real MCP stdio
│   └── crates-mirror.mjs optional offline-build workaround
└── examples/             ready-to-copy MCP client configuration
```

## License

MIT. Calagopus itself is a separate project (MIT) — see
[calagopus.com](https://calagopus.com) and
[github.com/calagopus/panel](https://github.com/calagopus/panel).
