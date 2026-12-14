[简体中文](tools.zh.md)

# Tools

Ten tools, all named `calagopus_*`. Every one returns a readable text block **and** the same
data as structured content; the fields listed below are the structured ones.

`server` accepts a full UUID, an eight-character short id, or the exact server name
(case-insensitive), and may be omitted when `CALAGOPUS_DEFAULT_SERVER` is set.
`calagopus_list_servers` is how you discover the candidates.

| Tool | What it does |
| --- | --- |
| [`calagopus_panel_info`](#calagopus_panel_info) | Verifies the URL and API key, reports the account, how many servers the key can see, and where local files may live. Call it first when something fails. |
| [`calagopus_list_servers`](#calagopus_list_servers) | Lists accessible servers with name, UUID, short id, node, allocation and limits. |
| [`calagopus_server_status`](#calagopus_server_status) | Power state, live usage, uptime, limits, and which actions the key may perform. |
| [`calagopus_server_power`](#calagopus_server_power) | `start` / `stop` / `restart` / `kill`, waiting for the server to actually reach the expected state. |
| [`calagopus_server_command`](#calagopus_server_command) | Sends one console line, optionally reading the console back. |
| [`calagopus_server_logs`](#calagopus_server_logs) | Tail of the console log. |
| [`calagopus_server_snapshot_logs`](#calagopus_server_snapshot_logs) | Writes the console tail to a local file for searching with `rg`. |
| [`calagopus_server_files_tree`](#calagopus_server_files_tree) | Remote directory tree with sizes. |
| [`calagopus_server_download`](#calagopus_server_download) | Downloads a file or directory to local disk. |
| [`calagopus_server_upload`](#calagopus_server_upload) | Uploads a local file or directory to the server. |

## `calagopus_panel_info`

Checks the configured panel and reports what the key can reach. No parameters.

Returns `panel_url`, `api_key_hint`, `account`, `server_count`, `allowed_dirs`, `allow_all_dir`, `cwd`,
`read_only`, `default_server`.

`allowed_dirs` is an array of unique absolute directory paths. When `allow_all_dir` is `true`, local directory access is unrestricted and `allowed_dirs` is `[]`.

## `calagopus_list_servers`

Lists owned and shared servers by default. The `panel_info` count and name lookup use the default list. For servers found via `other=true`, pass the returned UUID to subsequent tools to avoid name collisions.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `other` | `false` | Set to `true` to query the separate admin list of other servers. Requires admin `servers.read`. Search and pagination apply only to the requested list. |
| `search` | – | Matched against server name, UUID, short id and owner. |
| `page` | `1` | Page number, 1-based. |
| `per_page` | `50` | Servers per page, maximum 100. |

Returns `servers`, `total`, `page`, `per_page`.

## `calagopus_server_status`

Reports one server's power state and live usage. Prefer this over reading logs to answer "is it
up".

| Parameter | Meaning |
| --- | --- |
| `server` | Server to act on. |

Returns `server`, `resources` (CPU, memory, disk, network, uptime), `state`, `permissions`, and
`missing_capabilities` — the actions this key cannot perform, each naming the permission it
needs.

## `calagopus_server_power`

Sends a power action and waits for the expected state.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `action` | – | `start`, `stop`, `restart` or `kill`. |
| `wait_seconds` | `180` | Seconds to wait, maximum 300. `0` returns as soon as the panel accepts the request. |

Returns `server`, `action`, `state_before`, `state_after`, `settled`, `waited_ms`, `note`.
`settled: false` means the expected state was not observed within the wait — not that the
request failed. `restart` is only reported as settled once the server has shown that it
cycled.

`stop` and `restart` are sent only while the server is `running`. Calagopus accepts them at
any stage, but a stop issued during startup can leave certain software stuck in `stopping`
forever, so this MCP refuses them in any other state with an error that says why.
`start` and `kill` are unrestricted; `kill` forces a server that is not running down. See
[What to expect](usage.md#what-to-expect).

## `calagopus_server_command`

Sends one console line to a server whose container is up (`starting` or `running`).

| Parameter | Default | Meaning |
| --- | --- | --- |
| `command` | – | The console line, 1–1024 characters, no trailing newline. |
| `read_back_lines` | `0` | Lines of console output to read back after sending, maximum 1000. Setting this is what makes a command's reply visible. |
| `read_back_delay_ms` | `700` | Milliseconds to wait before reading the console back. |

Returns `server`, `command`, and `console_tail` when a read-back was requested. An `offline`
server cannot accept a command; the panel answers a bare HTTP 500 that this MCP annotates
with the likely cause.

## `calagopus_server_logs`

Reads the tail of the console log. Works whether the server is running or stopped.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `lines` | `100` | Trailing lines to read, 1–1000. |
| `strip_ansi` | `true` | Remove terminal escape sequences (colours, cursor controls). `false` returns the console exactly as the server wrote it. |
| `max_chars` | `20000` | Character budget for the returned text; the *newest* characters are kept when the log is longer. `0` disables truncation. |

Returns `server`, `lines_requested`, `lines_returned`, `truncated`, `content`.

## `calagopus_server_snapshot_logs`

Writes the tail of the console log to a UTF-8 file in an allowed local directory and returns
the file's absolute path, so `rg`, `grep` or an editor can search it without putting the whole
log into the context window. Works whether the server is running or stopped, and requires
`control.read-console`.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `lines` | `1000` | Trailing lines to capture, 1–1000. |
| `strip_ansi` | `true` | Remove terminal escape sequences (colours, cursor controls). `false` stores the console exactly as the server wrote it. |
| `save_dir` | `logs` | Local directory to write into. Absolute paths are recommended; relative paths resolve against the process working directory (`cwd`). The resolved directory must be inside the allowed local directories. |

Returns `file_path` (absolute), `requested_lines`, `written_lines`, `short_of_request`,
`captured_at`, `bytes`, `overwritten`, `server`. `captured_at` is RFC 3339 with the local UTC
offset, e.g. `2026-12-13T00:46:34.123+08:00`.

The file is named `{server}-yyyy-mm-dd hh-mm-ss-sss.log`; a file of that name is overwritten.
Complete lines and stack traces are always kept. Terminal escape sequences are stripped by
default; pass `strip_ansi: false` to store the console exactly as the server wrote it, colours
and cursor controls included. `short_of_request: true` means the panel's console buffer held
fewer lines than were asked for, and `written_lines` is the count that was actually saved.

Like downloads and uploads, the resolved destination must be inside an allowed local directory
(`CALAGOPUS_ALLOW_DIR`, defaulting to `cwd` when empty, or `CALAGOPUS_AUTO_ALLOW_CWD=true` /
`CALAGOPUS_ALLOW_ALL_DIR=true`).

## `calagopus_server_files_tree`

Lists a remote directory as a browsable tree with sizes.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `path` | `/` | Directory to start from. |
| `depth` | `3` | Levels below `path` to descend, 1–10. |
| `max_entries` | `2000` | Maximum entries listed across the whole tree. |
| `include_files` | `true` | Set to `false` for a directory-only overview. |

Returns `root`, `summary`, `entry_count`, `truncated`, `notes`, `tree`.

## `calagopus_server_download`

Downloads a file or a directory (structure preserved) to local disk.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `remote_path` | – | Remote file or directory, e.g. `/plugins/config.yml` or `/world`. |
| `local_path` | `.` (`cwd`) | Destination. Absolute paths are recommended; relative paths resolve against the process working directory (`cwd`), and the resolved path must be inside the allowed local directories. For a single file, a path that exists as a directory, ends with a separator, or does not exist and has no extension is treated as the destination folder and the remote name is kept. |
| `overwrite` | `false` | Replace local files that already exist. |
| `dry_run` | `false` | Only report what would be transferred. |
| `max_files` | `5000` | Cap on files this call may transfer. |

Returns `dry_run`, `summary`, `files_done`, `files_skipped`, `files_failed`, `bytes`,
`outcomes` (one entry per file with its own status and error text), `notes`.

## `calagopus_server_upload`

Uploads a local file or directory, creating any missing remote directories.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `local_path` | – | Local file or directory to upload. Absolute paths are recommended; relative paths resolve against the process working directory (`cwd`), and the resolved path must be inside the allowed local directories. |
| `remote_path` | `/` | Remote destination directory. When uploading a directory its own name is appended, mirroring the local layout. |
| `overwrite` | `false` | Replace remote files that already exist. |
| `dry_run` | `false` | Only report what would be transferred. |
| `max_files` | `5000` | Cap on files this call may transfer. |

Returns the same fields as `calagopus_server_download`.
