[简体中文](usage.zh.md)

# Using calagopus-manage-mcp

This page is for anyone who just wants the tools working in their MCP client: install,
configure, verify, and what to expect. For how it works inside, see
[introduction.md](introduction.md); for the tool list, see [tools.md](tools.md).

## 1. Get the executable

`calagopus-manage-mcp` is a single self-contained binary — no Node, Python, or DLLs. Copy it
somewhere permanent, e.g. `C:\Tools\calagopus-manage-mcp\calagopus-manage-mcp.exe`, and point your MCP
client at the absolute path.

To build it yourself instead, see [Building from source](introduction.md#building-from-source).

## 2. Create an API key

In the panel: **Account → API Keys → Create**. Grant only what the agent should be able to
do, and copy the value immediately — it is shown exactly once.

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

## 3. Configure your MCP client

**DeepSeek Harness** — add to the profile patch (`~/.dsh/profiles/<profile>/cordis.patch.yml`):

```yaml
- insert:
    - id: mcp-calagopus
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: calagopus
        transport: stdio
        command: C:\Tools\calagopus-manage-mcp\calagopus-manage-mcp.exe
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
      "command": "C:\\Tools\\calagopus-manage-mcp\\calagopus-manage-mcp.exe",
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

[`examples/`](../examples) contains both files ready to copy.

> **Some clients clear the environment of the process they start.** Codex CLI is one:
> `CALAGOPUS_*` must be listed under the server's `env` table there, not exported in your
> shell. See [Where local paths come from](#where-local-paths-come-from).

## 4. Verify

```powershell
calagopus-manage-mcp.exe --check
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

Then ask the agent to run `calagopus_panel_info`, or run the smoke test:

```powershell
node scripts/smoke-test.mjs --exe dist\calagopus-manage-mcp.exe
node scripts/smoke-test.mjs --exe dist\calagopus-manage-mcp.exe --panel-url https://panel.example.com --api-key c7sp_...
```

The first form drives the binary over real MCP stdio against a built-in mock panel and
checks its behaviour including transfers. The second runs the read-only tools against your
real panel; add `--server Survival` to include status, logs, the file tree and dry-run
transfers. Nothing is written and no power action is sent in that mode.

## Command line

| Invocation | What it does |
| --- | --- |
| *(none)* | Run as an MCP server on stdio — what an MCP client does. |
| `--check` | Verify the panel URL and API key, then exit. |
| `--list-tools` | Print the tool names this build exposes, then exit. |
| `--help` | Show usage and every environment variable. |
| `--version` | Show the version. |

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `CALAGOPUS_URL` | **required** | Panel base URL. `https://`, a bare host, a trailing `/` and a trailing `/api` are all normalized. |
| `CALAGOPUS_API_KEY` | **required** | A key from Account → API Keys. |
| `CALAGOPUS_LOCAL_ROOT` | the process working directory | Directories this tool may read and write, separated by `;` (e.g. `D:\Minecraft;Z:\VibeProjects`). Relative local paths resolve against the first one, and a leading `~` is expanded (`~/Minecraft`). **Set this explicitly** — see below. |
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

### Where local paths come from

**Set `CALAGOPUS_LOCAL_ROOT` explicitly if you move this server between clients.**

The MCP specification defines stdio as "the client launches the MCP server as a subprocess"
and says nothing about the working directory, the environment, or how many instances a
client keeps. The default root here is therefore only as good as the directory your client
happened to launch the process in — and clients differ:

| Client | Working directory the server is started in |
| --- | --- |
| OpenCode | the workspace directory, one server process per workspace |
| Claude Code | the project directory on the CLI, but `$HOME` in the desktop app, `C:\WINDOWS\system32` has been observed on Windows, and a `uvx` cache path when launched through `uvx`. Its own docs tell servers to use `CLAUDE_PROJECT_DIR` precisely to *avoid* depending on the working directory, and its `cwd` config field is ignored on Windows |
| Codex CLI | `mcp_servers.<name>.cwd` if set, otherwise the caller's runtime directory. Note it starts the server with a **cleared environment**, so `CALAGOPUS_*` must be listed under `env`; `experimental_environment = "remote"` can also run this server on another machine |
| Gemini CLI | `mcpServers.<name>.cwd` if set |

Two consequences worth planning for:

* launched from your home directory, the sandbox silently covers everything you own —
  including `~/.ssh`;
* launched somewhere unexpected, project paths are refused and the tools look broken.

An explicit absolute path removes the guesswork. `;` separates several, and a leading `~`
is expanded.

## What to expect

* **Startup is verified.** Before it serves a session the server calls the panel's account
  endpoint, so an unreachable panel or a refused key aborts with exit code 2 and an
  explanation, instead of surfacing on the agent's first tool call. A panel URL that
  redirects — typically `http://` behind a proxy that upgrades to `https://` — is reported by
  name. `CALAGOPUS_SKIP_STARTUP_CHECK=true` opts out.
* **`server` accepts a name.** Full UUID, eight-character short id, or the exact server name
  (case-insensitive) all work. `calagopus_list_servers` shows the candidates, and an
  ambiguous name produces an error listing them.
* **Power actions wait.** `wait_seconds` defaults to 180 (3 minutes) and is capped at 300.
  The result's `settled` field says whether the expected state was observed; `settled: false`
  means the transition was still running, not that the request failed.
* **`stop` and `restart` are only sent while the server is `running` — on purpose.** Calagopus
  itself accepts both at any stage, but a stop sent while a server is still starting is handled
  differently by different software: Minecraft queues it and stops once booted, while Velocity
  discards the `exit` command and the panel then reports `stopping` forever. Because that
  outcome is confusing and easy to trigger by accident, this MCP reads the power state first and
  refuses `stop`/`restart` in any state other than `running`, returning an error that says so.
  Wait for the server to reach `running`, or use `kill` to force a server that is not running
  down. `start` and `kill` are not restricted this way.
* **Logs are bounded twice.** The panel caps at 1000 lines; `max_chars` (default 20000)
  keeps the *newest* characters when the tail is longer, so a chatty server cannot swallow
  the context window. Terminal colour codes are stripped from console text.
* **A console command needs a live container (not necessarily a booted game).** The panel
  accepts `/command` while the server is `starting` or `running`; only once it is `offline`
  does it refuse, answering a bare HTTP 500 that this MCP annotates with the likely cause.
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
* **`dry_run: true`** lists exactly what would move, without touching either side.
* **Deleted/renamed remote paths are refused.** Any `..` segment in a remote path is
  rejected rather than resolved.
* **`permissions: ["*"]`** — the panel reports a wildcard for a key that is not
  permission-restricted (typically an administrator's). It grants everything, so
  `calagopus_server_status` reports no missing capabilities for it.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| `CALAGOPUS_API_KEY is not set` (exit 2) | The `env` block did not reach the process. In DSH, the child environment is scrubbed of credential-shaped variables, so `CALAGOPUS_*` must be listed explicitly under `config.env`. Some other clients clear the environment entirely. |
| `cannot use the Calagopus panel` (exit 2) | Startup verification failed; the message names the cause (unreachable, refused key, redirect). Fix the URL/key, or set `CALAGOPUS_SKIP_STARTUP_CHECK=true` to start anyway. |
| A 401 that mentions a redirect | `CALAGOPUS_URL` redirects (usually `http://` upgrading to `https://`) and the Authorization header was dropped on the way; set `CALAGOPUS_URL` to the redirect target, including its scheme. |
| HTTP 401 | Key is wrong, expired, or disabled. Keys are shown once; recreate if unsure. `--check` prints the first characters so you can compare. |
| HTTP 403 naming a permission | The key is valid but lacks that server permission. Edit the key and grant it. |
| HTTP 404 `server not found` | Wrong UUID/name, or the key has no access to that server. |
| HTTP 409 `server is unavailable` | The server is suspended, installing, or transferring. |
| HTTP 429 | Panel rate limit; wait and retry. |
| `could not reach the Calagopus panel` | Wrong URL, or the machine cannot reach it. Behind a proxy, set `NO_PROXY` for your panel host. |
| Self-signed certificate error | Set `CALAGOPUS_INSECURE_TLS=true`, or install the panel's CA in the Windows certificate store. |
| Downloads work but uploads fail with 413 | The node's `api.upload_limit` (default 100 MiB) rejected the file. Raise it, or use SFTP for very large files. |
| A tool call times out on a big transfer | Raise the client's per-call timeout (`toolCallTimeoutMs` in DSH; default 60 s). |
| `local path … is outside the allowed area` | Expected. Set `CALAGOPUS_LOCAL_ROOT` to the directory you want the agent to work in. |
